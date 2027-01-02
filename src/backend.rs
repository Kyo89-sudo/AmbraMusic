use crate::comments::{self as cm, Comments};
use crate::discord::{self, DiscordHandle};
use crate::login::{self, Mode, Outcome};
use crate::pages::{self, Page};
pub use crate::pages::{Entry, Shelf};
use crate::queue::{self, Next};
use crate::session::{self, Store};
use crate::stream::{self, Failure, Stream};
use anyhow::{anyhow, Result};
use innertube::{Clients, Healing, InnerTube, Locale, Rating, Session, SongItem, YouTubeClient};
use player::{Player, PlayerEvent};
use std::{
    collections::{HashMap, HashSet},
    path::PathBuf,
    sync::mpsc::Sender,
    time::{Duration, Instant},
};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

/// Un rinnovo della sessione al massimo ogni 5 minuti: una sessione scaduta produce una raffica
/// di 401, e ognuno chiederebbe un nuovo rinnovo.
const HEAL_COOLDOWN: Duration = Duration::from_secs(5 * 60);
/// Trascinando il volume arrivano decine di valori: si scrive su disco solo l'ultimo.
const SAVE_DELAY: Duration = Duration::from_millis(600);
/// Quando restano meno brani di così, si carica la pagina successiva della playlist in ascolto.
const QUEUE_AHEAD: usize = 10;

#[derive(Clone, serde::Serialize, serde::Deserialize)]
#[serde(default)]
pub struct Settings {
    pub volume: i64,
    pub discord: bool,
    /// "dark" oppure "light".
    pub theme: String,
    /// La ✕ della finestra la riduce nell'area di notifica (predefinito come in Limusic).
    pub close_to_tray: bool,
    /// Playlist dell'account nel pannello di destra invece che nella barra laterale.
    pub playlists_right: bool,
    /// Apri la vista "In riproduzione" quando parte un brano.
    pub open_player: bool,
    /// A fine coda continua con brani simili (radio), come la riproduzione automatica di Limusic.
    pub autoplay: bool,
    /// Scheda "Commenti" nel pannello di destra.
    pub comments: bool,
    /// Barra laterale ridotta a icone.
    pub sidebar_folded: bool,
    /// Nome dell'account collegato, mostrato subito all'avvio mentre l'accesso salvato si
    /// verifica in rete. Solo il nome visualizzato: i cookie restano in `session.dat`.
    pub account_name: Option<String>,
    pub favorites: Vec<SongItem>,
}
impl Default for Settings {
    fn default() -> Self {
        Self {
            volume: 70,
            discord: true,
            theme: "dark".into(),
            close_to_tray: true,
            playlists_right: false,
            open_player: false,
            autoplay: true,
            comments: true,
            sidebar_folded: false,
            account_name: None,
            favorites: vec![],
        }
    }
}
impl Settings {
    pub fn dark(&self) -> bool {
        self.theme != "light"
    }
    /// Le preferenze salvate. Se il file è rovinato si recupera ogni voce ancora leggibile e
    /// l'originale resta accanto, invece di ripartire da zero perdendo i preferiti.
    pub fn load(data: &std::path::Path) -> Self {
        let path = data.join("settings.json");
        let Ok(bytes) = std::fs::read(&path) else {
            return Self::default();
        };
        if let Ok(s) = serde_json::from_slice(&bytes) {
            return s;
        }
        let _ = std::fs::write(data.join("settings.rovinato.json"), &bytes);
        let Ok(serde_json::Value::Object(saved)) = serde_json::from_slice(&bytes) else {
            return Self::default();
        };
        let mut good = serde_json::Map::new();
        for (key, value) in saved {
            let value = match value {
                // Dei preferiti si tengono tutti i brani leggibili.
                serde_json::Value::Array(items) if key == "favorites" => items
                    .into_iter()
                    .filter(|i| serde_json::from_value::<SongItem>(i.clone()).is_ok())
                    .collect(),
                v => v,
            };
            let one = serde_json::Map::from_iter([(key.clone(), value.clone())]);
            if serde_json::from_value::<Self>(one.into()).is_ok() {
                good.insert(key, value);
            }
        }
        serde_json::from_value(good.into()).unwrap_or_default()
    }
    /// Scrive in un file accanto e poi lo scambia: un'interruzione a metà non rovina quello buono.
    fn save(&self, data: &std::path::Path) -> std::io::Result<()> {
        let tmp = data.join("settings.json.tmp");
        std::fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&tmp, data.join("settings.json"))
    }
}

/// Da dove arriva un cookie da verificare: cambia solo i messaggi e cosa fare se fallisce.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Origin {
    /// Incollato a mano (Avanzate).
    Paste,
    /// Dalla finestra "Accedi con Google".
    Window,
    /// Letto da `session.dat` all'avvio.
    Restore,
    /// Rinnovato dalla finestra invisibile dopo un ripristino fallito.
    RestoreRetry,
}

pub enum Command {
    /// Toglie dalla coda i brani dopo quello in ascolto.
    ClearUpcoming,
    Go(i32),
    Search(String),
    /// Filtro della pagina Cerca: "all", "songs", "videos", "albums", "artists", "playlists".
    SearchFilter(String),
    /// Testo digitato nel campo di ricerca (suggerimenti, con attesa breve).
    Suggest(String),
    /// Scelta di un risultato rapido dei suggerimenti.
    SuggestPick(usize),
    /// Riga dell'elenco principale.
    Open(usize),
    /// Elemento `i` dello scaffale `s`.
    OpenShelf(usize, usize),
    /// Playlist della barra laterale.
    OpenLibrary(usize),
    /// Riproduci tutto (`true` = in ordine casuale) dalla testata.
    PlayAll(bool),
    More,
    /// Torna alla pagina precedente.
    Back,
    /// Riproduzione casuale dei brani successivi (come Limusic: l'ordine originale si ripristina).
    Shuffle(bool),
    /// 0 = disattivata, 1 = ripeti tutto, 2 = ripeti brano.
    Repeat(i32),
    Add(usize),
    AddShelf(usize, usize),
    Like(usize),
    LikeShelf(usize, usize),
    LikeCurrent,
    PlayQueue(usize),
    Remove(usize),
    Skip(i32),
    Toggle,
    Seek(f64),
    Volume(i64),
    Discord(bool),
    Theme(bool),
    /// Interruttori delle impostazioni: "close_to_tray", "playlists_right", "open_player", "autoplay".
    Setting(String, bool),
    ClearCache,
    /// Cookie header incollato.
    Login(String),
    /// `true` = "Cambia account" (svuota prima la sessione Google della finestra).
    GoogleLogin(bool),
    CancelLogin,
    Logout,
    Shutdown,
    PageReady(u64, Result<Page>),
    SuggestReady(u64, Result<(Vec<String>, Vec<Entry>)>),
    LibraryReady(u64, Result<Vec<Entry>>),
    /// Contesto della coda, generazione del brano, "parti appena arriva".
    RadioReady(u64, u64, bool, Result<Vec<SongItem>>),
    Resolved(u64, SongItem, Result<Stream, Failure>),
    /// Altri brani della playlist in coda: contesto, generazione, "parti appena arrivano", brani e token.
    QueueMore(u64, u64, bool, Result<(Vec<SongItem>, Option<String>)>),
    LoginReady(
        u64,
        InnerTube,
        Result<innertube::AccountInfo, innertube::Error>,
        Origin,
    ),
    WindowDone(u64, Outcome),
    RestoreRefreshed(u64, String, Outcome),
    Healed(u64, Outcome, Healing),
    RateReady(String, Rating, Result<()>),
    /// Commenti: scheda aperta / scheda del pannello scelta (0 coda, 1 playlist, 2 commenti).
    CommentsOpen,
    PanelTab(i32),
    CommentsSort(bool),
    CommentsMore,
    CommentLike(usize),
    CommentReplies(usize),
    /// Testo e riga a cui rispondere (-1 = commento nuovo).
    CommentSend(String, i32),
    /// Pagina di commenti (`true` = sostituisce l'elenco) e account con cui è stata letta.
    CommentsReady(u64, bool, Result<(innertube::CommentsPage, Option<String>)>),
    RepliesReady(u64, String, Result<innertube::CommentReplies>),
    VoteReady(u64, String, innertube::CommentAction, Result<()>),
    SentReady(
        u64,
        Option<String>,
        Result<Option<innertube::CommentThread>>,
    ),
    /// Foto degli autori scaricate.
    CommentAvatars(u64),
    /// Copertine della coda scaricate: si rimanda la coda alla GUI.
    QueueCovers,
}
pub enum Update {
    Page(Page),
    /// Freccia Indietro attiva o no, senza toccare la pagina.
    CanBack(bool),
    Queue(Vec<Entry>, i32),
    /// Intestazione della coda ("<titolo> Radio", nome della playlist…).
    QueueSource(String),
    /// Riepilogo della coda sotto la sua fonte: brani, durata, ora di fine.
    QueueLeft(String),
    /// Playlist dell'account; `false` = non ancora caricate.
    Library(Vec<Entry>, bool),
    Suggestions(Vec<String>, Vec<Entry>),
    Status(String, bool),
    Account(String, bool),
    /// Foto del profilo Google (rotonda nella GUI); `None` = iniziale/icona.
    Avatar(Option<PathBuf>),
    LoginPending(bool),
    SessionSaved(bool),
    Track(Entry),
    /// Apri la vista "In riproduzione" (impostazione "Mostra la copertina grande all'avvio di un brano").
    OpenPlayer,
    /// Copertina grande del brano `id` (per la vista "In riproduzione") e colore dominante.
    Art(String, Option<PathBuf>, [u8; 3]),
    Position(f64),
    Duration(f64),
    Playing(bool),
    Favorites(Vec<String>),
    Rating(String, bool),
    /// Stato del pulsante riproduzione casuale (si spegne quando cambia la coda).
    Shuffle(bool),
    Comments(CommentsUpdate),
    /// Commento o risposta pubblicati: la GUI svuota il campo e chiude la risposta in corso.
    CommentSent,
}

/// La scheda "Commenti" com'è ora.
pub struct CommentsUpdate {
    pub rows: Vec<cm::Row>,
    /// `comments-state` della GUI; -1 = nessun brano.
    pub view: i32,
    pub count: String,
    pub newest: bool,
    pub has_more: bool,
    pub can_write: bool,
    pub sending: bool,
    /// Elenco nuovo (altro brano o altro ordine): la GUI annulla la risposta in corso.
    pub reset: bool,
}

fn locale() -> Locale {
    Locale {
        gl: "IT".into(),
        hl: "it".into(),
    }
}
fn anonymous() -> InnerTube {
    InnerTube::new(
        Session {
            locale: locale(),
            ..Default::default()
        },
        None,
    )
    .unwrap()
}

pub fn start(
    settings: Settings,
    data: PathBuf,
    demo: bool,
    tx: Sender<Update>,
) -> (UnboundedSender<Command>, std::thread::JoinHandle<()>) {
    let (sender, receiver) = tokio::sync::mpsc::unbounded_channel();
    let to_backend = sender.clone();
    let worker = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            // Due bastavano per la rete, ma qui passa anche l'audio: un po' di margine.
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            crate::audioproxy::start();
            let _ = std::fs::create_dir_all(data.join("audio-cache"));
            let player = Player::new(data.join("audio-cache").to_string_lossy().as_ref()).ok();
            let discord = discord::spawn(settings.discord);
            let mut app = Engine::new(settings, data, demo, tx, to_backend, player, discord);
            if app.player.is_none() {
                app.status("Motore audio non disponibile. Controlla libmpv.", false);
            }
            if demo {
                app.show_demo();
            } else if let Some(cookie) = app.store.load() {
                // Accesso salvato: lo si verifica prima di caricare la Home, così la prima pagina
                // è già quella dell'account.
                app.begin_login(cookie, Origin::Restore);
            } else {
                app.browse(pages::VIEW_HOME);
            }
            app.run(receiver).await;
        });
    });
    (sender, worker)
}
struct Engine {
    tube: InnerTube,
    client: YouTubeClient,
    clients: Clients,
    player: Option<Player>,
    events: Option<UnboundedReceiver<PlayerEvent>>,
    discord: Option<DiscordHandle>,
    settings: Settings,
    store: Store,
    data: PathBuf,
    tx: Sender<Update>,
    cmd: UnboundedSender<Command>,
    rows: Vec<Entry>,
    rows_are_list: bool,
    shelves: Vec<Shelf>,
    /// Playlist dell'account (barra laterale).
    library: Vec<Entry>,
    /// Risultati rapidi dei suggerimenti attualmente mostrati.
    suggestions: Vec<Entry>,
    query: String,
    filter: String,
    /// Titolo della pagina aperta (intestazione della coda quando la si riproduce).
    title: String,
    /// Pagina mostrata e pagine precedenti (pulsante Indietro).
    shown: Option<Page>,
    history: Vec<Page>,
    /// Ordine della coda prima della riproduzione casuale.
    unshuffled: Option<Vec<SongItem>>,
    repeat: i32,
    queue: Vec<SongItem>,
    current: Option<usize>,
    generation: u64,
    page_gen: u64,
    auth_gen: u64,
    window_gen: u64,
    suggest_gen: u64,
    library_gen: u64,
    resolver: Option<tokio::task::JoinHandle<()>>,
    browser_task: Option<tokio::task::JoinHandle<()>>,
    login_task: Option<tokio::task::JoinHandle<()>>,
    window_task: Option<tokio::task::JoinHandle<()>>,
    heal_task: Option<tokio::task::JoinHandle<()>>,
    suggest_task: Option<tokio::task::JoinHandle<()>>,
    radio_task: Option<tokio::task::JoinHandle<()>>,
    last_heal: Option<Instant>,
    /// Ultimo cookie scritto su disco, per non riscriverlo a ogni risposta identica.
    saved_jar: Option<String>,
    continuation: Option<String>,
    demo: bool,
    comments: Comments,
    /// La scheda "Commenti" è quella aperta: si caricano solo allora.
    comments_active: bool,
    /// Una pagina (altri commenti, risposte) in arrivo: niente richieste doppie.
    comments_busy: bool,
    /// mpv ha in mano il brano attuale. Falso mentre si prepara, dopo la fine e dopo un errore:
    /// gli eventi che arrivano allora sono del brano precedente.
    loaded: bool,
    /// Ultima posizione nota: da qui riprende un brano interrotto.
    position: f64,
    /// Dove il brano attuale è stato ripreso dopo un errore; si azzera quando riprende davvero.
    retried: Option<f64>,
    /// Brani di fila che non sono partiti.
    failures: u32,
    /// Cambia a ogni coda nuova: le pagine in arrivo per quella vecchia si scartano.
    context: u64,
    /// Token del resto della playlist da cui viene la coda.
    queue_more: Option<String>,
    more_task: Option<tokio::task::JoinHandle<()>>,
    /// Aperte le Impostazioni (con la generazione di pagina di allora): Indietro torna alla
    /// pagina che c'era sotto.
    in_settings: Option<u64>,
    /// Quando scrivere le preferenze cambiate da poco.
    save_at: Option<tokio::time::Instant>,
}
impl Engine {
    fn new(
        settings: Settings,
        data: PathBuf,
        demo: bool,
        tx: Sender<Update>,
        cmd: UnboundedSender<Command>,
        mut player: Option<Player>,
        discord: Option<DiscordHandle>,
    ) -> Self {
        let tube = anonymous();
        let clients = Clients::bundled();
        let client = clients.get("WEB_REMIX").unwrap().clone();
        if let Some(p) = &player {
            let _ = p.set_volume(settings.volume);
        }
        let events = player.as_mut().and_then(Player::take_events);
        Self {
            tube,
            client,
            clients,
            player,
            events,
            discord,
            settings,
            store: Store::new(&data),
            data,
            tx,
            cmd,
            rows: vec![],
            rows_are_list: false,
            shelves: vec![],
            library: vec![],
            suggestions: vec![],
            query: String::new(),
            filter: "all".into(),
            title: String::new(),
            shown: None,
            history: vec![],
            unshuffled: None,
            repeat: 0,
            queue: vec![],
            current: None,
            generation: 0,
            page_gen: 0,
            auth_gen: 0,
            window_gen: 0,
            suggest_gen: 0,
            library_gen: 0,
            resolver: None,
            browser_task: None,
            login_task: None,
            window_task: None,
            heal_task: None,
            suggest_task: None,
            radio_task: None,
            last_heal: None,
            saved_jar: None,
            continuation: None,
            demo,
            comments: Comments::default(),
            comments_active: false,
            comments_busy: false,
            loaded: false,
            position: 0.0,
            retried: None,
            failures: 0,
            context: 0,
            queue_more: None,
            more_task: None,
            in_settings: None,
            save_at: None,
        }
    }
    fn send(&self, u: Update) {
        let _ = self.tx.send(u);
    }
    fn status(&self, s: impl Into<String>, busy: bool) {
        self.send(Update::Status(s.into(), busy));
    }
    fn persist(&mut self) {
        self.save_at = None;
        if self.settings.save(&self.data).is_err() {
            self.status("Impossibile salvare le preferenze locali.", false);
        }
    }
    fn metadata_client(&self) -> YouTubeClient {
        self.clients
            .get(innertube::METADATA_CLIENT)
            .cloned()
            .unwrap_or_else(|| self.client.clone())
    }
    fn entry(&self, song: SongItem) -> Entry {
        let local = self
            .settings
            .favorites
            .iter()
            .any(|s| s.video_id == song.video_id);
        let mut entry = Entry::song(song);
        if !self.tube.is_logged_in() {
            entry.liked = local;
        }
        entry
    }
    fn queue_update(&self) {
        self.send_queue(true);
    }
    /// Manda la coda alla GUI con le copertine già in cache. Le mancanti si scaricano in
    /// background (`fetch`) e poi la coda si rimanda una volta sola, senza riscaricare.
    fn send_queue(&self, fetch: bool) {
        let cache = self.data.join("covers");
        let mut missing = Vec::new();
        let list: Vec<Entry> = self
            .queue
            .iter()
            .cloned()
            .map(|s| {
                let mut e = self.entry(s);
                if let Some(url) = e.thumb.clone() {
                    let (big, small) = cover_files(&cache, &url);
                    if big.exists() && small.exists() {
                        e.cover = Some(big);
                        e.small = Some(small);
                    } else {
                        missing.push(url);
                    }
                }
                e
            })
            .collect();
        self.send(Update::Queue(list, self.current.map_or(-1, |i| i as i32)));
        self.send(Update::QueueLeft(queue::summary(
            &self.queue,
            self.current,
            self.position,
            self.loaded,
            crate::desktop::local_time(),
        )));
        if fetch && !missing.is_empty() && !self.demo {
            let data = self.data.clone();
            let tx = self.cmd.clone();
            tokio::spawn(async move {
                covers_for(missing, &data).await;
                let _ = tx.send(Command::QueueCovers);
            });
        }
    }
    fn show_demo(&mut self) {
        let names = [
            ("First light", "Sessione acustica", "3:42"),
            ("Orange skies", "Studio session", "4:08"),
            ("Slow morning", "Piano e atmosfere", "2:56"),
            ("After hours", "Electronic sessions", "3:24"),
            ("Quiet streets", "Acoustic collective", "4:12"),
        ];
        let rows: Vec<_> = names
            .into_iter()
            .map(|(title, artist, dur)| {
                Entry::song(SongItem {
                    video_id: "demo".into(),
                    title: title.into(),
                    artists: artist.into(),
                    duration: Some(dur.into()),
                    ..Default::default()
                })
            })
            .collect();
        self.rows = rows.clone();
        self.shelves = vec![Shelf {
            title: "Scelte rapide".into(),
            songs: false,
            items: rows.iter().take(4).cloned().collect(),
        }];
        self.queue = rows.iter().take(3).filter_map(|r| r.song.clone()).collect();
        // Anteprima con account (solo per le schermate): libreria e coda che suona da una playlist.
        if std::env::args().any(|a| a == "--account-preview") {
            self.current = Some(1);
            self.send(Update::QueueSource("Pomeriggio acustico".into()));
            let list = [
                "Pomeriggio acustico",
                "Mix notturno",
                "Brani che ti piacciono",
                "Focus 2026",
            ]
            .iter()
            .enumerate()
            .map(|(i, t)| Entry {
                id: format!("demo-pl-{i}"),
                kind: "playlist".into(),
                title: (*t).into(),
                subtitle: format!("{} brani", 12 + i * 9),
                ..Default::default()
            })
            .collect();
            self.send(Update::Library(list, true));
        }
        self.queue_update();
        let page = Page {
            view: pages::VIEW_HOME,
            title: "Buonasera".into(),
            subtitle: "Anteprima dell’interfaccia · dati dimostrativi".into(),
            shelves: self.shelves.clone(),
            rows,
            ..Default::default()
        };
        self.shown = Some(page.clone());
        self.send(Update::Page(page));
        self.status(
            "Modalità demo: ricerca, account e riproduzione online disattivati.",
            false,
        );
    }
    fn spawn_page<F>(&mut self, f: F)
    where
        F: std::future::Future<Output = Result<Page>> + Send + 'static,
    {
        self.page_gen += 1;
        let gen = self.page_gen;
        if let Some(t) = self.browser_task.take() {
            t.abort();
        }
        let tx = self.cmd.clone();
        let data = self.data.clone();
        self.status("Caricamento…", true);
        self.browser_task = Some(tokio::spawn(async move {
            let result = match f.await {
                Ok(mut p) => {
                    load_covers(&mut p, &data).await;
                    Ok(p)
                }
                Err(e) => Err(e),
            };
            let _ = tx.send(Command::PageReady(gen, result));
        }));
    }
    // Le richieste di pagina non usano `without_healing`: se YouTube rifiuta la sessione, il
    // trasporto aspetta il rinnovo (vedi `heal`) e riprova da solo una volta.
    fn browse(&mut self, view: i32) {
        self.in_settings = (view == pages::VIEW_SETTINGS).then_some(self.page_gen);
        if self.in_settings.is_some() {
            self.send(Update::CanBack(
                self.shown.is_some() || !self.history.is_empty(),
            ));
            return;
        }
        if self.demo {
            self.show_demo();
            return;
        }
        let tube = self.tube.clone();
        let client = self.client.clone();
        match view {
            pages::VIEW_LOCAL => {
                let rows = self
                    .settings
                    .favorites
                    .iter()
                    .cloned()
                    .map(Entry::song)
                    .collect();
                self.spawn_page(async move {
                    Ok(Page {
                        view: pages::VIEW_LOCAL,
                        title: "Preferiti locali".into(),
                        subtitle: "Salvati su questo computer".into(),
                        rows,
                        rows_are_list: true,
                        ..Default::default()
                    })
                });
            }
            pages::VIEW_SEARCH => {
                if self.query.is_empty() {
                    self.spawn_page(async move {
                        Ok(Page {
                            view: pages::VIEW_SEARCH,
                            title: "Cerca".into(),
                            subtitle: "Scrivi un titolo, un artista o un album.".into(),
                            filter: "all".into(),
                            ..Default::default()
                        })
                    });
                } else {
                    let (q, f) = (self.query.clone(), self.filter.clone());
                    self.spawn_page(async move { pages::search(&tube, &client, &q, &f).await });
                }
            }
            pages::VIEW_LIBRARY | pages::VIEW_LIKED if !self.tube.is_logged_in() => {
                // L'accesso salvato non verificato all'avvio (PC senza rete) si riprova da qui.
                let idle = self.login_task.as_ref().is_none_or(|t| t.is_finished());
                if let Some(cookie) = self.store.load().filter(|_| idle) {
                    self.begin_login(cookie, Origin::Restore);
                }
                // Una pagina sua, o resterebbe il contenuto di quella di prima sotto "Libreria".
                self.spawn_page(async move {
                    Ok(Page {
                        view,
                        title: if view == pages::VIEW_LIKED {
                            "I tuoi mi piace"
                        } else {
                            "Libreria"
                        }
                        .into(),
                        subtitle: "Accedi con il tuo account per vedere la libreria e i brani che ti piacciono.".into(),
                        ..Default::default()
                    })
                });
            }
            pages::VIEW_LIBRARY => {
                self.spawn_page(async move { pages::library(&tube, &client).await });
            }
            pages::VIEW_LIKED => {
                self.spawn_page(async move {
                    pages::playlist(&tube, &client, "VLLM", "I tuoi mi piace", pages::VIEW_LIKED)
                        .await
                });
            }
            _ => {
                self.spawn_page(async move { pages::home(&tube, &client).await });
            }
        }
    }
    fn search(&mut self, query: String) {
        let query = query.trim().to_owned();
        if query.is_empty() {
            return;
        }
        if self.demo {
            self.status("Riavvia senza --demo per usare la ricerca reale.", false);
            return;
        }
        self.cancel_suggestions();
        self.query = query;
        self.filter = "all".into();
        self.browse(pages::VIEW_SEARCH);
    }
    fn search_filter(&mut self, filter: String) {
        if self.query.is_empty() || self.demo {
            return;
        }
        self.filter = filter;
        self.browse(pages::VIEW_SEARCH);
    }
    fn more(&mut self) {
        // Il token resta finché non arriva la pagina: dopo un errore si può riprovare.
        let Some(token) = self.continuation.clone() else {
            return;
        };
        let tube = self.tube.clone();
        let client = self.client.clone();
        self.spawn_page(async move { pages::more(&tube, &client, &token).await });
    }
    /// Apre una scheda: album, playlist o artista diventano una pagina, un brano parte con la sua radio.
    fn open_entry(&mut self, e: Entry) {
        let Entry {
            id,
            kind,
            title,
            song,
            ..
        } = e;
        if let Some(song) = song {
            self.play_song(song);
            return;
        }
        if self.demo {
            return;
        }
        let tube = self.tube.clone();
        let client = self.client.clone();
        match kind.as_str() {
            "album" => {
                self.spawn_page(async move { pages::album(&tube, &client, &id, &title).await })
            }
            "artist" => {
                self.spawn_page(async move { pages::artist(&tube, &client, &id, &title).await })
            }
            "playlist" => self.spawn_page(async move {
                pages::playlist(&tube, &client, &id, &title, pages::VIEW_DETAIL).await
            }),
            _ => self.status("Questo elemento non si può aprire.", false),
        }
    }
    /// Riga dell'elenco principale: nelle playlist/album la coda diventa l'elenco (come in
    /// Limusic `playFrom`), altrove il brano parte con la sua radio (`play_song`).
    fn open_row(&mut self, i: usize) {
        let Some(e) = self.rows.get(i).cloned() else {
            return;
        };
        let Some(song) = e.song.clone() else {
            self.open_entry(e);
            return;
        };
        if !self.rows_are_list {
            self.play_song(song);
            return;
        }
        self.queue = self.rows.iter().filter_map(|e| e.song.clone()).collect();
        self.new_context();
        self.queue_more = self.continuation.clone();
        let index = self.rows[..i].iter().filter(|e| e.song.is_some()).count();
        self.send(Update::QueueSource(self.title.clone()));
        self.play(index);
    }
    fn open_shelf(&mut self, s: usize, i: usize) {
        let Some(shelf) = self.shelves.get(s).cloned() else {
            return;
        };
        let Some(e) = shelf.items.get(i).cloned() else {
            return;
        };
        self.open_entry(e);
    }
    fn play_all(&mut self, shuffle: bool) {
        let mut songs: Vec<SongItem> = self.rows.iter().filter_map(|e| e.song.clone()).collect();
        if songs.is_empty() {
            songs = self
                .shelves
                .iter()
                .filter(|s| s.songs)
                .flat_map(|s| s.items.iter().filter_map(|e| e.song.clone()))
                .collect();
        }
        if songs.is_empty() {
            return;
        }
        if shuffle {
            use rand::seq::SliceRandom;
            songs.shuffle(&mut rand::thread_rng());
        }
        let whole = !self.rows.is_empty() && self.rows_are_list;
        self.queue = songs;
        self.new_context();
        self.queue_more = self.continuation.clone().filter(|_| whole);
        self.send(Update::QueueSource(self.title.clone()));
        self.play(0);
    }
    /// Un brano singolo (ricerca, Home, suggerimenti): parte subito e la coda si riempie con la
    /// sua radio `RDAMVM<id>`, senza doppioni. Stessa logica di `AppState::play_song` in Limusic.
    fn play_song(&mut self, song: SongItem) {
        self.send(Update::QueueSource(if self.settings.autoplay {
            format!("{} Radio", song.title)
        } else {
            String::new()
        }));
        self.queue = vec![song];
        self.new_context();
        self.play(0);
        if self.settings.autoplay {
            self.fetch_radio(false);
        }
    }
    /// Radio del brano attuale da accodare. `then_play`: a fine coda, parti con il primo nuovo brano.
    fn fetch_radio(&mut self, then_play: bool) {
        let Some(seed) = self.current.and_then(|i| self.queue.get(i)).cloned() else {
            return;
        };
        if self.demo || seed.video_id == "demo" {
            return;
        }
        if let Some(t) = self.radio_task.take() {
            t.abort();
        }
        let (context, gen) = (self.context, self.generation);
        let tube = self.tube.clone();
        let client = self.metadata_client();
        let tx = self.cmd.clone();
        self.radio_task = Some(tokio::spawn(async move {
            let radio = format!("RDAMVM{}", seed.video_id);
            let r = tube
                .next(&client, Some(seed.video_id.as_str()), Some(radio.as_str()))
                .await
                .map(|n| n.items)
                .map_err(Into::into);
            let _ = tx.send(Command::RadioReady(context, gen, then_play, r));
        }));
    }
    fn radio_ready(&mut self, context: u64, gen: u64, then_play: bool, r: Result<Vec<SongItem>>) {
        if context != self.context {
            return; // nel frattempo la coda è un'altra
        }
        // Stessa coda ma brano scelto a mano mentre si aspettava: i brani si accodano e basta.
        let then_play = then_play && gen == self.generation;
        let Ok(items) = r else {
            if then_play {
                self.status("Fine della coda.", false);
            }
            return;
        };
        let mut seen: HashSet<String> = self.queue.iter().map(|s| s.video_id.clone()).collect();
        for item in items {
            if seen.insert(item.video_id.clone()) {
                if let Some(orig) = self.unshuffled.as_mut() {
                    orig.push(item.clone());
                }
                self.queue.push(item);
            } else if let Some(have) = self.queue.iter_mut().find(|s| s.video_id == item.video_id) {
                // Le schede di ricerca e Home non hanno l'album; la riga della radio sì.
                have.album = have.album.take().or(item.album);
            }
        }
        self.queue_update();
        if then_play {
            // Il primo dopo quello finito: anche un brano aggiunto a mano mentre si aspettava.
            match self.current.map(|i| i + 1) {
                Some(next) if next < self.queue.len() => self.start(next),
                _ => self.status("Fine della coda.", false),
            }
        }
    }
    /// La pagina successiva della playlist da cui viene la coda. `then_play`: la coda è finita,
    /// si prosegue appena arriva.
    fn load_queue(&mut self, then_play: bool) {
        let Some(token) = self.queue_more.clone() else {
            return;
        };
        if self.more_task.as_ref().is_some_and(|t| !t.is_finished()) && !then_play {
            return;
        }
        if let Some(t) = self.more_task.take() {
            t.abort();
        }
        let (context, gen) = (self.context, self.generation);
        let tube = self.tube.clone();
        let client = self.client.clone();
        let tx = self.cmd.clone();
        self.more_task = Some(tokio::spawn(async move {
            let r = tube
                .playlist_continuation(&client, &token)
                .await
                .map(|p| (p.items, p.continuation))
                .map_err(Into::into);
            let _ = tx.send(Command::QueueMore(context, gen, then_play, r));
        }));
    }
    fn queue_loaded(
        &mut self,
        context: u64,
        gen: u64,
        then_play: bool,
        r: Result<(Vec<SongItem>, Option<String>)>,
    ) {
        if context != self.context {
            return;
        }
        self.more_task = None;
        let then_play = then_play && gen == self.generation;
        let Ok((mut items, more)) = r else {
            // Il token resta: si riprova al brano successivo.
            if then_play {
                self.status("Non riesco a caricare il resto della playlist.", false);
            }
            return;
        };
        self.queue_more = more.filter(|_| !items.is_empty());
        if let Some(orig) = self.unshuffled.as_mut() {
            orig.extend(items.iter().cloned());
            use rand::seq::SliceRandom;
            items.shuffle(&mut rand::thread_rng());
        }
        self.queue.extend(items);
        self.queue_update();
        if then_play {
            self.advance();
        }
    }
    fn page_ready(&mut self, gen: u64, result: Result<Page>) {
        if gen != self.page_gen {
            return;
        }
        match result {
            Ok(mut p) => {
                self.continuation = p.continuation.clone();
                if p.append {
                    self.rows.append(&mut p.rows);
                    p.rows = self.rows.clone();
                    self.local_likes(&mut p);
                    // Resta sulla pagina attuale.
                    p.view = -1;
                    // Anche nella pagina mostrata, o tornandoci i brani caricati sparirebbero.
                    if let Some(shown) = self.shown.as_mut() {
                        shown.rows = p.rows.clone();
                        shown.continuation = p.continuation.clone();
                    }
                } else {
                    self.local_likes(&mut p);
                    self.rows = p.rows.clone();
                    self.rows_are_list = p.rows_are_list;
                    self.title = p
                        .hero
                        .as_ref()
                        .map(|h| h.title.clone())
                        .unwrap_or_else(|| p.title.clone());
                    self.shelves = p.shelves.clone();
                    // Cronologia per "Indietro": la pagina precedente va in pila.
                    // La stessa pagina ricaricata (Home due volte) non conta come un passo.
                    if let Some(prev) = self
                        .shown
                        .replace(p.clone())
                        .filter(|prev| !prev.same_place(&p))
                    {
                        self.history.push(prev);
                        if self.history.len() > 30 {
                            self.history.remove(0);
                        }
                    }
                }
                p.can_back = !self.history.is_empty();
                // Chiesta prima di aprire le Impostazioni: resta sotto, senza chiuderle.
                if self.in_settings.is_some_and(|at| gen <= at) {
                    self.send(Update::CanBack(true));
                } else {
                    self.in_settings = None;
                    self.send(Update::Page(p));
                }
                self.status("Pronto", false);
            }
            Err(e) => {
                let expired = e
                    .downcast_ref::<innertube::Error>()
                    .is_some_and(|e| matches!(e, innertube::Error::SessionExpired));
                self.status(
                    if expired {
                        "La sessione YouTube è scaduta: accedi di nuovo dalle Impostazioni."
                    } else {
                        "Caricamento non riuscito. Controlla la connessione o ricollega l’account."
                    },
                    false,
                )
            }
        }
    }
    /// Senza account i cuori vengono dai preferiti locali.
    fn local_likes(&self, p: &mut Page) {
        if self.tube.is_logged_in() {
            return;
        }
        let favs: HashSet<&str> = self
            .settings
            .favorites
            .iter()
            .map(|s| s.video_id.as_str())
            .collect();
        for e in p.entries_mut() {
            e.liked = favs.contains(e.id.as_str());
        }
    }
    // ----- Suggerimenti di ricerca (come SearchSuggest.svelte) -----
    fn cancel_suggestions(&mut self) {
        self.suggest_gen += 1;
        if let Some(t) = self.suggest_task.take() {
            t.abort();
        }
        self.suggestions.clear();
        self.send(Update::Suggestions(vec![], vec![]));
    }
    fn suggest(&mut self, text: String) {
        let text = text.trim().to_owned();
        if self.demo || text.chars().count() < 2 {
            self.cancel_suggestions();
            return;
        }
        self.suggest_gen += 1;
        let gen = self.suggest_gen;
        if let Some(t) = self.suggest_task.take() {
            t.abort();
        }
        let tube = self.tube.clone();
        let client = self.client.clone();
        let data = self.data.clone();
        let tx = self.cmd.clone();
        self.suggest_task = Some(tokio::spawn(async move {
            // Si aspetta che l'utente smetta di digitare un attimo.
            tokio::time::sleep(Duration::from_millis(220)).await;
            let r = match pages::suggestions(&tube, &client, &text).await {
                Ok((q, mut items)) => {
                    load_entry_covers(&mut items, &data).await;
                    Ok((q, items))
                }
                Err(e) => Err(e),
            };
            let _ = tx.send(Command::SuggestReady(gen, r));
        }));
    }
    fn suggest_ready(&mut self, gen: u64, r: Result<(Vec<String>, Vec<Entry>)>) {
        if gen != self.suggest_gen {
            return;
        }
        if let Ok((queries, items)) = r {
            self.suggestions = items.clone();
            self.send(Update::Suggestions(queries, items));
        }
    }
    fn suggest_pick(&mut self, i: usize) {
        let Some(e) = self.suggestions.get(i).cloned() else {
            return;
        };
        self.cancel_suggestions();
        self.open_entry(e);
    }
    // ----- Libreria nella barra laterale -----
    fn load_library(&mut self) {
        if self.demo || !self.tube.is_logged_in() {
            return;
        }
        self.library_gen += 1;
        let gen = self.library_gen;
        let tube = self.tube.clone();
        let client = self.client.clone();
        let data = self.data.clone();
        let tx = self.cmd.clone();
        tokio::spawn(async move {
            let r = match tube.library_playlists(&client).await {
                Ok(items) => {
                    let mut list: Vec<Entry> = items.into_iter().map(Entry::card).collect();
                    load_entry_covers(&mut list, &data).await;
                    Ok(list)
                }
                Err(e) => Err(e.into()),
            };
            let _ = tx.send(Command::LibraryReady(gen, r));
        });
    }
    fn library_ready(&mut self, gen: u64, r: Result<Vec<Entry>>) {
        if gen != self.library_gen || !self.tube.is_logged_in() {
            return;
        }
        match r {
            Ok(list) => {
                self.library = list.clone();
                self.send(Update::Library(list, true));
            }
            Err(_) => self.send(Update::Library(self.library.clone(), true)),
        }
    }
    fn clear_cache(&mut self) {
        let mut bytes = 0u64;
        for dir in ["covers", "art"] {
            let path = self.data.join(dir);
            if let Ok(entries) = std::fs::read_dir(&path) {
                for e in entries.flatten() {
                    bytes += e.metadata().map(|m| m.len()).unwrap_or(0);
                }
            }
            let _ = std::fs::remove_dir_all(&path);
        }
        self.status(
            format!(
                "Cache delle copertine svuotata ({:.1} MB liberati).",
                bytes as f64 / 1_048_576.0
            ),
            false,
        );
    }
    /// Parte il brano `i`, scelto dall'utente o arrivato il suo turno.
    fn play(&mut self, i: usize) {
        self.failures = 0;
        self.start(i);
    }
    fn start(&mut self, i: usize) {
        if self.demo {
            self.status(
                "Questa è un’anteprima grafica: i brani sono dimostrativi.",
                false,
            );
            return;
        }
        let Some(song) = self.queue.get(i).cloned() else {
            return;
        };
        if self.player.is_none() {
            self.status("libmpv non disponibile.", false);
            return;
        }
        self.current = Some(i);
        self.position = 0.0;
        self.retried = None;
        self.loaded = false;
        if let Some(p) = &self.player {
            let _ = p.stop();
        }
        if let Some(d) = &self.discord {
            // Cambio di brano, non una pausa: Discord tiene la scheda finché parte il nuovo.
            d.set_switching();
        }
        self.send(Update::Playing(false));
        self.send(Update::Position(0.0));
        self.send(Update::Duration(0.0));
        self.send(Update::Track(self.entry(song.clone())));
        self.comments_load();
        if self.settings.open_player {
            self.send(Update::OpenPlayer);
        }
        if let Some(url) = song.thumbnail.clone() {
            let tx = self.tx.clone();
            let data = self.data.clone();
            let id = song.video_id.clone();
            tokio::spawn(async move {
                let (path, tint) = match fetch_art(&url, &data).await {
                    Some((p, t)) => (Some(p), t),
                    None => (None, crate::art::tint(&[])),
                };
                let _ = tx.send(Update::Art(id, path, tint));
            });
        }
        self.queue_update();
        self.status("Preparazione del flusso audio…", true);
        self.prepare(song);
        if i + QUEUE_AHEAD >= self.queue.len() {
            self.load_queue(false);
        }
    }
    /// Chiede un flusso per il brano attuale; la risposta arriva in `resolved`.
    fn prepare(&mut self, song: SongItem) {
        self.generation += 1;
        if let Some(t) = self.resolver.take() {
            t.abort();
        }
        let gen = self.generation;
        let tube = self.tube.clone();
        let clients = self.clients.clone();
        let tx = self.cmd.clone();
        self.resolver = Some(tokio::spawn(async move {
            let result = tokio::time::timeout(
                Duration::from_secs(50),
                stream::resolve(&tube, &clients, &song.video_id),
            )
            .await
            .unwrap_or(Err(Failure::Offline));
            let _ = tx.send(Command::Resolved(gen, song, result));
        }));
    }
    /// Riprende il brano attuale da dove era arrivato, con un flusso nuovo.
    fn resume(&mut self) {
        let Some(song) = self.current.and_then(|i| self.queue.get(i)).cloned() else {
            return;
        };
        if self.demo || self.player.is_none() {
            return;
        }
        self.loaded = false;
        self.status("Riprendo il brano…", true);
        self.prepare(song);
    }
    /// Il brano attuale non si riproduce: avanti con il prossimo, senza correre all'infinito.
    fn skip_unplayable(&mut self) {
        self.loaded = false;
        self.failures += 1;
        let title = self
            .current
            .and_then(|i| self.queue.get(i))
            .map_or(String::new(), |s| s.title.clone());
        self.playback_stopped();
        if self.failures >= queue::MAX_FAILURES {
            self.status(
                "Troppi brani di fila non disponibili: mi fermo qui. Riprova tra poco.",
                false,
            );
            return;
        }
        if self.advance() {
            self.status(
                format!("“{title}” non è disponibile: passo al successivo…"),
                true,
            );
        } else {
            self.status(
                format!("“{title}” non è disponibile su YouTube Music."),
                false,
            );
        }
    }
    fn playback_stopped(&mut self) {
        self.loaded = false;
        self.send(Update::Playing(false));
        if let Some(d) = &self.discord {
            d.set_playing(false);
        }
    }
    /// Errore a metà brano: URL scaduto o rete caduta. Si riprova una volta dallo stesso punto.
    fn track_failed(&mut self) {
        if !self.loaded {
            return; // errore del brano precedente
        }
        tracing::warn!(position = self.position, again = self.retried.is_none(), "errore del lettore");
        if self.retried.is_some() {
            self.skip_unplayable();
        } else {
            self.retried = Some(self.position);
            self.resume();
        }
    }
    fn stop_playback(&mut self) {
        self.loaded = false;
        self.position = 0.0;
        self.generation += 1;
        if let Some(t) = self.resolver.take() {
            t.abort();
        }
        if let Some(t) = self.radio_task.take() {
            t.abort();
        }
        if let Some(p) = &self.player {
            let _ = p.stop();
        }
        if let Some(d) = &self.discord {
            d.set_playing(false);
        }
        self.current = None;
        self.send(Update::Playing(false));
        self.send(Update::Position(0.0));
        self.send(Update::Duration(0.0));
        self.send(Update::Track(Entry::song(SongItem::default())));
        self.comments_load();
    }
    fn remove(&mut self, i: usize) {
        if i >= self.queue.len() {
            return;
        }
        let removed = self.queue.remove(i);
        // Con la riproduzione casuale attiva l'ordine originale va tenuto allineato, o
        // spegnendola il brano tolto tornerebbe in coda.
        if let Some(orig) = self.unshuffled.as_mut() {
            if let Some(j) = orig.iter().position(|s| s.video_id == removed.video_id) {
                orig.remove(j);
            }
        }
        if self.current == Some(i) {
            self.stop_playback();
        } else if let Some(cur) = self.current {
            if i < cur {
                self.current = Some(cur - 1);
            }
        }
        self.queue_update();
    }
    /// Toglie i brani dopo quello in ascolto (e il resto della playlist da caricare).
    fn clear_upcoming(&mut self) {
        let Some(cur) = self.current else {
            return;
        };
        let kept: HashSet<String> = self.queue[..=cur.min(self.queue.len().saturating_sub(1))]
            .iter()
            .map(|s| s.video_id.clone())
            .collect();
        self.queue.truncate(cur + 1);
        if let Some(orig) = self.unshuffled.as_mut() {
            orig.retain(|s| kept.contains(&s.video_id));
        }
        self.queue_more = None;
        if let Some(t) = self.more_task.take() {
            t.abort();
        }
        self.queue_update();
        self.status("Tolti i brani a seguire.", false);
    }
    fn enqueue(&mut self, song: SongItem) {
        // Anche nell'ordine originale: spegnendo la casuale il brano aggiunto non deve sparire.
        if let Some(orig) = self.unshuffled.as_mut() {
            orig.push(song.clone());
        }
        self.queue.push(song);
        self.queue_update();
        self.status("Messo in coda.", false);
    }
    fn back(&mut self) {
        // Dalle Impostazioni si torna alla pagina che c'era sotto, non a quella prima.
        let under = self.shown.clone().filter(|_| self.in_settings.is_some());
        let Some(page) = under.or_else(|| self.history.pop()) else {
            return;
        };
        self.in_settings = None;
        self.page_gen += 1; // una pagina in caricamento non deve sovrascrivere quella ripresa
        if let Some(t) = self.browser_task.take() {
            t.abort();
        }
        let mut page = page;
        self.local_likes(&mut page);
        self.rows = page.rows.clone();
        self.rows_are_list = page.rows_are_list;
        self.shelves = page.shelves.clone();
        self.continuation = page.continuation.clone();
        self.query = page.query.clone();
        if !page.filter.is_empty() {
            self.filter = page.filter.clone();
        }
        self.title = page
            .hero
            .as_ref()
            .map(|h| h.title.clone())
            .unwrap_or_else(|| page.title.clone());
        page.can_back = !self.history.is_empty();
        page.view = if page.view < 0 {
            pages::VIEW_DETAIL
        } else {
            page.view
        };
        self.shown = Some(page.clone());
        self.send(Update::Page(page));
        self.status("Pronto", false);
    }
    /// Una nuova coda (brano, playlist, album): la riproduzione casuale della precedente non vale più.
    fn new_context(&mut self) {
        self.context += 1;
        self.queue_more = None;
        if let Some(t) = self.more_task.take() {
            t.abort();
        }
        if self.unshuffled.take().is_some() {
            self.send(Update::Shuffle(false));
        }
    }
    fn shuffle(&mut self, on: bool) {
        let start = self.current.map_or(0, |i| i + 1);
        if on {
            if self.unshuffled.is_none() {
                self.unshuffled = Some(self.queue.clone());
            }
            if start < self.queue.len() {
                use rand::seq::SliceRandom;
                self.queue[start..].shuffle(&mut rand::thread_rng());
            }
        } else if let Some(orig) = self.unshuffled.take() {
            // Torna all'ordine originale, mantenendo il brano in riproduzione.
            let playing = self
                .current
                .and_then(|i| self.queue.get(i))
                .map(|s| s.video_id.clone());
            self.current = playing
                .as_ref()
                .and_then(|id| orig.iter().position(|s| &s.video_id == id))
                .or(self.current.filter(|&i| i < orig.len()));
            self.queue = orig;
        }
        self.queue_update();
    }
    fn track_ended(&mut self) {
        if !self.loaded {
            return; // fine del brano precedente, mentre si prepara quello nuovo
        }
        self.loaded = false;
        self.position = 0.0;
        match self.current {
            Some(i) if self.repeat == 2 => self.start(i),
            _ => {
                self.advance();
            }
        }
    }
    /// Passa al brano dopo quello attuale, dalla coda, dal resto della playlist o dalla radio.
    /// `false` se non c'è altro.
    fn advance(&mut self) -> bool {
        let Some(i) = self.current else {
            return false;
        };
        match queue::after(
            i,
            self.queue.len(),
            self.repeat,
            self.queue_more.is_some(),
            self.settings.autoplay,
        ) {
            Next::Play(n) => self.start(n),
            Next::LoadMore => self.load_queue(true),
            Next::Radio => self.fetch_radio(true),
            Next::End => {
                self.status("Fine della coda.", false);
                return false;
            }
        }
        true
    }
    fn skip(&mut self, delta: i32) {
        self.failures = 0;
        match self.current {
            _ if self.queue.is_empty() => {}
            None => self.play(0),
            Some(_) if delta > 0 => {
                self.advance();
            }
            Some(i) => self.play(i.saturating_sub(1)),
        }
    }
    fn toggle(&mut self) {
        if self.current.is_none() {
            if !self.queue.is_empty() {
                self.play(0);
            }
            return;
        }
        if self.loaded {
            if let Some(p) = &self.player {
                if p.toggle().is_err() {
                    self.status(
                        "Riproduzione non disponibile. Seleziona nuovamente il brano.",
                        false,
                    );
                }
            }
        } else if self.resolver.as_ref().is_none_or(|t| t.is_finished()) {
            // Brano finito o interrotto: mpv non ha più nulla da mettere in pausa, si riparte.
            self.failures = 0;
            self.retried = None;
            self.resume();
        }
    }
    fn seek(&mut self, s: f64) {
        if !s.is_finite() || !self.loaded {
            return;
        }
        let s = s.max(0.0);
        if let Some(p) = &self.player {
            if p.seek(s).is_ok() {
                // Subito anche nella barra, che altrimenti torna un attimo indietro.
                self.position = s;
                self.send(Update::Position(s));
            }
        }
    }
    fn resolved(&mut self, gen: u64, song: SongItem, r: Result<Stream, Failure>) {
        if gen != self.generation {
            return;
        }
        let stream = match r {
            Ok(s) => s,
            Err(Failure::Unavailable) => return self.skip_unplayable(),
            Err(Failure::Offline) => {
                self.playback_stopped();
                self.status(
                    "YouTube Music non risponde. Controlla la connessione e premi Riproduci.",
                    false,
                );
                return;
            }
        };
        // Una playlist HLS va diretta a mpv: il proxy serve un file solo, a pezzi.
        let proxied = (!player::is_hls(&stream.url))
            .then(|| crate::audioproxy::register(&stream.url, &stream.headers))
            .flatten();
        let (url, headers) = match proxied {
            Some(url) => (url, HashMap::new()),
            None => (stream.url, stream.headers),
        };
        let start = Some(self.position).filter(|p| *p > 1.0);
        let Some(p) = &self.player else {
            return;
        };
        match p.load(&url, &headers, start).and_then(|_| p.play()) {
            Ok(_) => {
                self.loaded = true;
                if let Some(d) = &self.discord {
                    d.set_track(&song);
                }
                self.status("Riproduzione", false);
            }
            Err(_) => {
                self.playback_stopped();
                self.status("Impossibile avviare l’audio.", false);
            }
        }
    }
    fn player_event(&mut self, event: PlayerEvent) {
        match event {
            // Finché il brano nuovo non è caricato, posizione e durata sono di quello vecchio.
            PlayerEvent::Position(_) | PlayerEvent::Duration(_) if !self.loaded => {}
            PlayerEvent::Position(s) => {
                self.position = s;
                // mpv segnala lo 0 anche per un brano che poi non parte.
                if s > 0.5 {
                    self.failures = 0;
                }
                if self.retried.is_some_and(|at| s > at + 20.0) {
                    self.retried = None;
                }
                self.send(Update::Position(s));
                if let Some(d) = &self.discord {
                    d.set_position(s);
                }
            }
            PlayerEvent::Duration(s) => {
                self.send(Update::Duration(s));
                if let Some(d) = &self.discord {
                    d.set_duration(s);
                }
            }
            PlayerEvent::Playing(on) => {
                self.send(Update::Playing(on));
                self.send(Update::QueueLeft(queue::summary(
                    &self.queue,
                    self.current,
                    self.position,
                    on,
                    crate::desktop::local_time(),
                )));
                if let Some(d) = &self.discord {
                    d.set_playing(on);
                }
            }
            PlayerEvent::TrackEnded => self.track_ended(),
            PlayerEvent::TrackFailed(e) | PlayerEvent::Error(e) => {
                tracing::warn!(error = %e, "brano interrotto");
                self.track_failed();
            }
            PlayerEvent::AudioDeviceLost => {
                if self.loaded {
                    self.playback_stopped();
                    self.status(
                        "Dispositivo audio non disponibile. Ricollegalo e premi Riproduci.",
                        false,
                    );
                }
            }
        }
    }
    fn toggle_favorite(&mut self, song: SongItem) {
        if let Some(i) = self
            .settings
            .favorites
            .iter()
            .position(|s| s.video_id == song.video_id)
        {
            self.settings.favorites.remove(i);
        } else {
            self.settings.favorites.push(song);
        }
        self.persist();
        let mut shown = self.shown.take();
        if let Some(p) = shown.as_mut() {
            self.local_likes(p);
            self.rows = p.rows.clone();
            self.shelves = p.shelves.clone();
        }
        self.shown = shown;
        self.send(Update::Favorites(
            self.settings
                .favorites
                .iter()
                .map(|s| s.video_id.clone())
                .collect(),
        ));
        self.status("Preferiti locali aggiornati.", false);
    }
    fn rate(&mut self, song: SongItem) {
        if self.demo {
            self.status("Preferiti disattivati nella demo.", false);
            return;
        }
        if !self.tube.is_logged_in() {
            self.toggle_favorite(song);
            return;
        }
        let rating = if song.rating == Some(Rating::Like) {
            Rating::Indifferent
        } else {
            Rating::Like
        };
        let tube = self.tube.clone();
        let client = self.client.clone();
        let tx = self.cmd.clone();
        tokio::spawn(async move {
            let r = tube
                .rate(&client, &song.video_id, rating)
                .await
                .map_err(Into::into);
            let _ = tx.send(Command::RateReady(song.video_id, rating, r));
        });
    }
    fn rate_ready(&mut self, id: String, rating: Rating, r: Result<()>) {
        match r {
            Ok(_) => {
                // Anche nelle pagine della cronologia, o con Indietro tornerebbe il cuore vecchio.
                let pages = self.shown.iter_mut().chain(self.history.iter_mut());
                for e in self
                    .rows
                    .iter_mut()
                    .chain(self.shelves.iter_mut().flat_map(|s| s.items.iter_mut()))
                    .chain(pages.flat_map(Page::entries_mut))
                {
                    if e.id == id {
                        e.liked = rating == Rating::Like;
                        if let Some(s) = &mut e.song {
                            s.rating = Some(rating);
                        }
                    }
                }
                for s in self
                    .queue
                    .iter_mut()
                    .chain(self.unshuffled.iter_mut().flatten())
                {
                    if s.video_id == id {
                        s.rating = Some(rating);
                    }
                }
                self.send(Update::Rating(id, rating == Rating::Like));
                self.status("Valutazione aggiornata su YouTube Music.", false);
            }
            Err(_) => self.status(
                "YouTube Music non ha confermato la modifica. Riapri la pagina prima di riprovare.",
                false,
            ),
        }
    }
    fn setting(&mut self, key: &str, on: bool) {
        match key {
            "close_to_tray" => self.settings.close_to_tray = on,
            "playlists_right" => self.settings.playlists_right = on,
            "open_player" => self.settings.open_player = on,
            "autoplay" => {
                self.settings.autoplay = on;
                self.send_queue(false);
            }
            "sidebar_folded" => self.settings.sidebar_folded = on,
            "comments" => {
                self.settings.comments = on;
                if !on {
                    self.comments_active = false;
                    self.comments.clear();
                }
            }
            _ => return,
        }
        self.persist();
    }

    // ----- Account -----

    /// Verifica un cookie (incollato, dalla finestra Google o salvato) e, se valido, lo adotta.
    fn begin_login(&mut self, cookie: String, origin: Origin) {
        if self.demo {
            self.status("Account disattivati nella demo.", false);
            return;
        }
        self.auth_gen += 1;
        let gen = self.auth_gen;
        if let Some(t) = self.login_task.take() {
            t.abort();
        }
        let cookie = session::normalize(&cookie);
        if innertube::cookie_sapisid(&cookie).is_none() {
            self.send(Update::LoginPending(false));
            self.status(
                "Cookie non valido: manca SAPISID o __Secure-3PAPISID.",
                false,
            );
            return;
        }
        let mut s = Session {
            locale: locale(),
            ..Default::default()
        };
        s.cookie = Some(cookie);
        let tube = InnerTube::new(s, None).unwrap();
        let client = self.client.clone();
        let tx = self.cmd.clone();
        self.status(
            match origin {
                Origin::Restore | Origin::RestoreRetry => "Ripristino dell’accesso salvato…",
                _ => "Verifica dell’account…",
            },
            true,
        );
        self.login_task = Some(tokio::spawn(async move {
            // La verifica vuole la risposta vera di YouTube, non un rinnovo.
            let r = innertube::without_healing(tube.account_menu(&client)).await;
            let _ = tx.send(Command::LoginReady(gen, tube, r, origin));
        }));
    }
    fn login_ready(
        &mut self,
        gen: u64,
        tube: InnerTube,
        r: Result<innertube::AccountInfo, innertube::Error>,
        origin: Origin,
    ) {
        if gen != self.auth_gen {
            return;
        }
        let offline = matches!(&r, Err(e) if temporary(e));
        match r {
            Ok(account) if account.name.is_some() => {
                tube.set_data_sync_id(account.data_sync_id);
                tube.set_visitor_data(account.visitor_data);
                self.tube = tube;
                self.saved_jar = None;
                // Le pagine di prima sono di un altro account, o di nessuno.
                self.forget_pages();
                let saved = self.save_session();
                let name = account.name.unwrap_or_default();
                if saved && self.settings.account_name.as_deref() != Some(name.as_str()) {
                    self.settings.account_name = Some(name.clone());
                    self.persist();
                }
                self.send(Update::Account(name, true));
                // I token dei commenti appartengono all'account con cui sono stati letti.
                self.comments.clear();
                self.comments_load();
                if let Some(url) = account.thumbnail.clone() {
                    let tx = self.tx.clone();
                    let data = self.data.clone();
                    tokio::spawn(async move {
                        let _ = tx.send(Update::Avatar(fetch_avatar(&url, &data).await));
                    });
                }
                self.login_over();
                self.status(
                    match (origin, saved) {
                        (Origin::Restore | Origin::RestoreRetry, _) => {
                            "Bentornato: accesso ripristinato."
                        }
                        (_, true) => "Account collegato e salvato su questo PC.",
                        (_, false) => {
                            "Account collegato, ma non è stato possibile salvarlo su disco."
                        }
                    },
                    false,
                );
                self.browse(0);
                self.load_library();
            }
            _ => {
                self.login_over();
                match origin {
                    Origin::Restore | Origin::RestoreRetry if offline => {
                        // La sessione resta salvata, ma senza verifica non si mostra collegati.
                        self.send(Update::Account("Accedi".into(), false));
                        self.status(
                            "YouTube Music non risponde: l’accesso salvato si riprova aprendo la Libreria.",
                            false,
                        );
                        self.browse(0);
                    }
                    Origin::Restore if login::SUPPORTED => {
                        // I cookie salvati sono scaduti: si prova a rinnovarli dal profilo della
                        // finestra Google, che ricorda ancora l’accesso.
                        self.restore_refresh(tube.cookie().unwrap_or_default());
                    }
                    Origin::Restore | Origin::RestoreRetry => {
                        self.expired_saved_session();
                        self.browse(0);
                    }
                    _ if offline => self.status(
                        "YouTube Music non risponde: impossibile verificare l’account ora.",
                        false,
                    ),
                    _ => self.status(
                        "Accesso non riuscito: YouTube Music non ha riconosciuto la sessione.",
                        false,
                    ),
                }
            }
        }
    }
    /// La verifica è finita; se però è aperta la finestra di Google, quella è ancora in corso.
    fn login_over(&self) {
        if self.window_task.is_none() {
            self.send(Update::LoginPending(false));
        }
    }
    /// Dimentica le pagine aperte: con Indietro non devono riapparire quelle di un altro account.
    fn forget_pages(&mut self) {
        self.history.clear();
        self.shown = None;
        self.continuation = None;
        self.cancel_suggestions();
    }
    fn restore_refresh(&mut self, stored: String) {
        self.auth_gen += 1;
        let gen = self.auth_gen;
        let data = self.data.clone();
        let tx = self.cmd.clone();
        self.status("Rinnovo dell’accesso salvato…", true);
        self.login_task = Some(tokio::spawn(async move {
            let out = login::run_helper(Mode::Refresh, &data).await;
            let _ = tx.send(Command::RestoreRefreshed(gen, stored, out));
        }));
    }
    fn restore_refreshed(&mut self, gen: u64, stored: String, out: Outcome) {
        if gen != self.auth_gen {
            return;
        }
        match out {
            Outcome::Cookie(c) if session::same_account(&c, &stored) => {
                self.begin_login(c, Origin::RestoreRetry)
            }
            _ => {
                self.expired_saved_session();
                self.browse(0);
            }
        }
    }
    fn forget_account_name(&mut self) {
        if self.settings.account_name.take().is_some() {
            self.persist();
        }
    }
    fn expired_saved_session(&mut self) {
        self.store.clear();
        self.saved_jar = None;
        self.forget_account_name();
        self.send(Update::Account("Accedi".into(), false));
        self.send(Update::SessionSaved(false));
        self.status(
            "L’accesso salvato è scaduto: accedi di nuovo da Account e opzioni.",
            false,
        );
    }
    fn google_login(&mut self, add_account: bool) {
        if self.demo {
            self.status("Account disattivati nella demo.", false);
            return;
        }
        if !login::SUPPORTED {
            self.status(
                "Il login integrato è disponibile solo su Windows: usa il Cookie header.",
                false,
            );
            return;
        }
        if let Some(t) = self.window_task.take() {
            t.abort();
        }
        self.window_gen += 1;
        let gen = self.window_gen;
        let data = self.data.clone();
        let tx = self.cmd.clone();
        let mode = if add_account {
            Mode::AddAccount
        } else {
            Mode::SignIn
        };
        self.send(Update::LoginPending(true));
        self.status("Completa l’accesso nella finestra di Google…", true);
        self.window_task = Some(tokio::spawn(async move {
            let out = login::run_helper(mode, &data).await;
            let _ = tx.send(Command::WindowDone(gen, out));
        }));
    }
    fn window_done(&mut self, gen: u64, out: Outcome) {
        if gen != self.window_gen {
            return;
        }
        self.window_task = None;
        match out {
            Outcome::Cookie(c) => self.begin_login(c, Origin::Window),
            Outcome::Cancelled => {
                self.send(Update::LoginPending(false));
                self.status("Accesso annullato.", false);
            }
            Outcome::Failed(e) => {
                self.send(Update::LoginPending(false));
                self.status(e, false);
            }
        }
    }
    fn cancel_login(&mut self) {
        self.window_gen += 1;
        // `kill_on_drop`: interrompere il task chiude anche la finestra di Google.
        if let Some(t) = self.window_task.take() {
            t.abort();
        } else if let Some(t) = self.login_task.take() {
            // Finestra già chiusa, account in verifica: va fermata anche quella, o l'accesso
            // annullato si completerebbe lo stesso.
            self.auth_gen += 1;
            t.abort();
        }
        self.send(Update::LoginPending(false));
        self.status("Accesso annullato.", false);
    }
    /// Scrive su disco il cookie attuale (cifrato su Windows). `true` se è salvato.
    fn save_session(&mut self) -> bool {
        let Some(cookie) = self.tube.cookie() else {
            return false;
        };
        if self
            .saved_jar
            .as_deref()
            .is_some_and(|s| session::same_jar(s, &cookie))
        {
            return true;
        }
        let ok = self.store.save(&cookie).is_ok();
        if ok {
            self.saved_jar = Some(cookie);
        }
        self.send(Update::SessionSaved(ok));
        ok
    }
    /// YouTube ha rifiutato la sessione: si rinnovano i cookie dal profilo della finestra Google,
    /// in background. Le richieste in attesa ripartono quando il `Healing` viene rilasciato.
    fn heal(&mut self) {
        let can_heal = !self.demo && self.tube.is_logged_in() && login::SUPPORTED;
        if can_heal && self.heal_task.as_ref().is_some_and(|t| !t.is_finished()) {
            return; // un rinnovo è già in corso: le richieste aspettano quello
        }
        if !can_heal || self.last_heal.is_some_and(|t| t.elapsed() < HEAL_COOLDOWN) {
            // Nessun rinnovo possibile: si chiude subito un "rinnovo vuoto", così chi aspetta
            // riprova una volta e riceve l’errore senza restare fermo per 90 secondi.
            drop(self.tube.begin_heal());
            return;
        }
        self.last_heal = Some(Instant::now());
        let guard = self.tube.begin_heal();
        let gen = self.auth_gen;
        let data = self.data.clone();
        let tx = self.cmd.clone();
        self.heal_task = Some(tokio::spawn(async move {
            let out = login::run_helper(Mode::Refresh, &data).await;
            let _ = tx.send(Command::Healed(gen, out, guard));
        }));
    }
    fn healed(&mut self, gen: u64, out: Outcome, guard: Healing) {
        if gen == self.auth_gen && self.tube.is_logged_in() {
            let current = self.tube.cookie().unwrap_or_default();
            match out {
                Outcome::Cookie(c) if session::same_account(&c, &current) => {
                    if !session::same_jar(&c, &current) {
                        self.tube.set_cookie(Some(c));
                    }
                    self.save_session();
                    self.status("Sessione YouTube rinnovata.", false);
                }
                Outcome::Cookie(_) => self.status(
                    "La finestra di accesso è collegata a un altro account: accedi di nuovo da Account e opzioni.",
                    false,
                ),
                _ => self.status(
                    "La sessione YouTube è scaduta: accedi di nuovo da Account e opzioni.",
                    false,
                ),
            }
        }
        // Rilasciato dopo aver impostato il nuovo cookie: le richieste in attesa ripartono con quello.
        drop(guard);
    }
    fn logout(&mut self) {
        self.stop_playback();
        self.queue.clear();
        self.new_context();
        self.send(Update::QueueSource(String::new()));
        self.queue_update();
        self.forget_pages();
        self.library_gen += 1;
        self.in_settings = None;
        self.auth_gen += 1;
        self.page_gen += 1;
        self.window_gen += 1;
        for t in [
            self.login_task.take(),
            self.browser_task.take(),
            self.window_task.take(),
            self.heal_task.take(),
        ]
        .into_iter()
        .flatten()
        {
            t.abort();
        }
        self.tube = anonymous();
        self.store.clear();
        self.saved_jar = None;
        self.forget_account_name();
        self.send(Update::SessionSaved(false));
        self.send(Update::LoginPending(false));
        self.send(Update::Account("Accedi".into(), false));
        self.comments.clear();
        self.comments_load();
        self.send(Update::Avatar(None));
        let _ = std::fs::remove_file(self.data.join("avatar.png"));
        self.rows.clear();
        self.shelves.clear();
        self.library.clear();
        self.send(Update::Library(vec![], false));
        self.send(Update::Page(Page {
            view: pages::VIEW_HOME,
            title: "Account disconnesso".into(),
            subtitle: "Puoi continuare a cercare e ascoltare senza account.".into(),
            ..Default::default()
        }));
        self.status(
            "Disconnesso: l’accesso è stato rimosso da questo PC.",
            false,
        );
    }

    async fn run(&mut self, mut receiver: UnboundedReceiver<Command>) {
        loop {
            // Segnali del trasporto dell’account attuale (cambiano a ogni login/logout).
            let rejected = self.tube.session_rejected();
            let rotated = self.tube.cookie_changed();
            tokio::select! {
                msg = receiver.recv() => {
                    let Some(msg) = msg else { break };
                    match msg {
                        Command::Shutdown => break,
                        Command::Go(view) => self.browse(view),
                        Command::Search(q) => self.search(q),
                        Command::SearchFilter(f) => self.search_filter(f),
                        Command::Suggest(t) => self.suggest(t),
                        Command::SuggestPick(i) => self.suggest_pick(i),
                        Command::SuggestReady(gen, r) => self.suggest_ready(gen, r),
                        Command::Open(i) => self.open_row(i),
                        Command::OpenShelf(s, i) => self.open_shelf(s, i),
                        Command::OpenLibrary(i) => {
                            if let Some(e) = self.library.get(i).cloned() {
                                self.open_entry(e);
                            }
                        }
                        Command::LibraryReady(gen, r) => self.library_ready(gen, r),
                        Command::PlayAll(shuffle) => self.play_all(shuffle),
                        Command::More => self.more(),
                        Command::Back => self.back(),
                        Command::Shuffle(on) => self.shuffle(on),
                        Command::Repeat(mode) => self.repeat = mode.clamp(0, 2),
                        Command::PageReady(gen, result) => self.page_ready(gen, result),
                        Command::Add(i) => match self.rows.get(i).cloned() {
                            Some(Entry { song: Some(s), .. }) => self.enqueue(s),
                            Some(e) => self.open_entry(e),
                            None => {}
                        },
                        Command::AddShelf(s, i) => {
                            let e = self.shelves.get(s).and_then(|sh| sh.items.get(i)).cloned();
                            match e {
                                Some(Entry { song: Some(song), .. }) => self.enqueue(song),
                                Some(e) => self.open_entry(e),
                                None => {}
                            }
                        }
                        Command::RadioReady(context, gen, then_play, r) => self.radio_ready(context, gen, then_play, r),
                        Command::PlayQueue(i) => self.play(i),
                        Command::Remove(i) => self.remove(i),
                        Command::ClearUpcoming => self.clear_upcoming(),
                        Command::Skip(delta) => self.skip(delta),
                        Command::Toggle => self.toggle(),
                        Command::Seek(s) => self.seek(s),
                        Command::QueueMore(context, gen, then_play, r) => self.queue_loaded(context, gen, then_play, r),
                        Command::Volume(v) => {
                            self.settings.volume = v.clamp(0, 100);
                            if let Some(p) = &self.player {
                                let _ = p.set_volume(self.settings.volume);
                            }
                            self.save_at = Some(tokio::time::Instant::now() + SAVE_DELAY);
                        }
                        Command::Discord(on) => {
                            self.settings.discord = on;
                            if let Some(d) = &self.discord {
                                d.set_enabled(on);
                            }
                            self.persist();
                        }
                        Command::Theme(dark) => {
                            self.settings.theme = if dark { "dark" } else { "light" }.into();
                            self.persist();
                        }
                        Command::Setting(key, on) => self.setting(&key, on),
                        Command::ClearCache => self.clear_cache(),
                        Command::Like(i) => {
                            if let Some(song) = self.rows.get(i).and_then(|r| r.song.clone()) {
                                self.rate(song);
                            }
                        }
                        Command::LikeShelf(s, i) => {
                            let song = self.shelves.get(s).and_then(|sh| sh.items.get(i)).and_then(|e| e.song.clone());
                            if let Some(song) = song {
                                self.rate(song);
                            }
                        }
                        Command::LikeCurrent => {
                            if let Some(song) = self.current.and_then(|i| self.queue.get(i)).cloned() {
                                self.rate(song);
                            }
                        }
                        Command::RateReady(id, rating, r) => self.rate_ready(id, rating, r),
                        Command::QueueCovers => self.send_queue(false),
                        Command::CommentsOpen => {
                            self.comments_active = true;
                            self.comments_load();
                        }
                        Command::PanelTab(t) => {
                            self.comments_active = t == 2;
                            self.comments_load();
                        }
                        Command::CommentsSort(newest) => self.comments_sort(newest),
                        Command::CommentsMore => self.comments_more(),
                        Command::CommentLike(i) => self.comment_like(i),
                        Command::CommentReplies(i) => self.comment_replies(i),
                        Command::CommentSend(text, to) => self.comment_send(text, to),
                        Command::CommentsReady(gen, replace, r) => self.comments_ready(gen, replace, r),
                        Command::RepliesReady(gen, id, r) => self.replies_ready(gen, id, r),
                        Command::VoteReady(gen, id, action, r) => self.vote_ready(gen, id, action, r),
                        Command::SentReady(gen, to, r) => self.sent_ready(gen, to, r),
                        Command::CommentAvatars(gen) => {
                            if gen == self.comments.gen {
                                self.comments_ui(false);
                            }
                        }
                        Command::Login(cookie) => self.begin_login(cookie, Origin::Paste),
                        Command::GoogleLogin(add) => self.google_login(add),
                        Command::CancelLogin => self.cancel_login(),
                        Command::LoginReady(gen, tube, r, origin) => self.login_ready(gen, tube, r, origin),
                        Command::WindowDone(gen, out) => self.window_done(gen, out),
                        Command::RestoreRefreshed(gen, stored, out) => self.restore_refreshed(gen, stored, out),
                        Command::Healed(gen, out, guard) => self.healed(gen, out, guard),
                        Command::Logout => self.logout(),
                        Command::Resolved(gen, song, r) => self.resolved(gen, song, r),
                    }
                },
                _ = rejected.notified() => self.heal(),
                _ = rotated.notified() => {
                    // Google ha ruotato i cookie `*SIDTS` in una risposta: senza riscriverli su
                    // disco, al prossimo avvio la sessione salvata sarebbe già scaduta.
                    if self.tube.is_logged_in() {
                        self.save_session();
                    }
                },
                event = async { match self.events.as_mut() { Some(rx) => rx.recv().await, None => std::future::pending().await } } => {
                    match event {
                        Some(e) => self.player_event(e),
                        None => self.events = None,
                    }
                }
                _ = async { match self.save_at { Some(at) => tokio::time::sleep_until(at).await, None => std::future::pending().await } } => self.persist(),
            }
        }
        for t in [
            self.resolver.take(),
            self.browser_task.take(),
            self.login_task.take(),
            self.window_task.take(),
            self.heal_task.take(),
            self.suggest_task.take(),
            self.radio_task.take(),
            self.more_task.take(),
        ]
        .into_iter()
        .flatten()
        {
            t.abort();
        }
        if let Some(p) = &self.player {
            let _ = p.stop();
        }
        if let Some(d) = &self.discord {
            d.set_enabled(false);
        }
        self.persist();
    }
}

/// L'errore riguarda la rete o YouTube in questo momento, non l'accesso: una sessione salvata non
/// va buttata per un errore 503.
fn temporary(e: &innertube::Error) -> bool {
    matches!(e, innertube::Error::Http(e)
        if e.status().is_none_or(|s| s.is_server_error() || s.as_u16() == 429))
}
// ----- Commenti del brano in ascolto (stato in `comments.rs`) -----
impl Engine {
    fn current_video(&self) -> Option<String> {
        self.current
            .and_then(|i| self.queue.get(i))
            .map(|s| s.video_id.clone())
            .filter(|id| !id.is_empty())
    }

    /// Manda la scheda alla GUI, con le foto degli autori già in cache.
    fn comments_ui(&self, reset: bool) {
        let cache = self.data.join("covers");
        let c = &self.comments;
        let rows = c.rows(|url| {
            let (_, small) = cover_files(&cache, url);
            small.exists().then_some(small)
        });
        self.send(Update::Comments(CommentsUpdate {
            rows,
            view: c.view.map_or(-1, cm::View::code),
            count: c.count.clone(),
            newest: c.newest,
            has_more: c.continuation.is_some(),
            can_write: c.create.is_some() && self.account_matches(),
            sending: c.sending,
            reset,
        }));
    }

    /// I token letti con l'account valgono solo se quell'account è ancora quello collegato.
    fn account_matches(&self) -> bool {
        self.comments.as_account
            && self.tube.is_logged_in()
            && self.comments.identity.is_some()
            && self.tube.comments_identity() == self.comments.identity
    }

    /// Come rimandare i token della pagina: `None` se l'account è cambiato (si ricarica).
    fn comments_origin(&mut self) -> Option<bool> {
        if !self.comments.as_account {
            return Some(false);
        }
        if self.account_matches() {
            return Some(true);
        }
        self.comments.clear();
        self.comments_load();
        None
    }

    /// Carica i commenti del brano in ascolto, se la scheda è aperta e non sono già quelli.
    fn comments_load(&mut self) {
        if !self.settings.comments || !self.comments_active {
            return;
        }
        let Some(id) = self.current_video() else {
            if self.comments.video_id.is_some() || self.comments.view.is_some() {
                self.comments.clear();
            }
            self.comments_ui(true);
            return;
        };
        if self.comments.is_for(&id) && self.comments.view != Some(cm::View::Failed) {
            self.comments_ui(false);
            return;
        }
        let gen = self.comments.start(&id);
        self.comments_busy = false;
        if self.demo {
            self.comments.view = Some(cm::View::Empty);
            self.comments_ui(true);
            return;
        }
        self.comments_ui(true);
        let tube = self.tube.clone();
        let client = self.client.clone();
        let tx = self.cmd.clone();
        tokio::spawn(async move {
            let before = tube.comments_identity();
            let r = match tube.comments(&client, &id).await {
                Ok(page) if page.read_as_account => {
                    // Account cambiato durante la lettura: la pagina non è di nessuno.
                    if before.is_some() && before == tube.comments_identity() {
                        Ok((page, before))
                    } else {
                        Err(anyhow!("L'account è cambiato durante il caricamento."))
                    }
                }
                Ok(page) => Ok((page, None)),
                Err(e) => Err(e.into()),
            };
            let _ = tx.send(Command::CommentsReady(gen, true, r));
        });
    }

    fn comments_ready(
        &mut self,
        gen: u64,
        replace: bool,
        r: Result<(innertube::CommentsPage, Option<String>)>,
    ) {
        if gen != self.comments.gen {
            return;
        }
        self.comments_busy = false;
        match r {
            Ok((page, identity)) => {
                if replace {
                    self.comments.as_account = page.read_as_account;
                    self.comments.identity = identity;
                }
                self.comments.apply_page(page, replace);
                self.comments_avatars();
            }
            Err(e) => {
                tracing::debug!(error = %e, "commenti non caricati");
                if replace {
                    self.comments.view = Some(cm::View::Failed);
                } else {
                    self.status("Non riesco a caricare altri commenti.", false);
                }
            }
        }
        self.comments_ui(replace);
    }

    /// Scarica in background le foto degli autori che mancano, poi aggiorna la scheda.
    fn comments_avatars(&self) {
        let cache = self.data.join("covers");
        let missing: Vec<String> = self
            .comments
            .avatar_urls()
            .into_iter()
            .filter(|u| !cover_files(&cache, u).1.exists())
            .collect();
        if missing.is_empty() {
            return;
        }
        let data = self.data.clone();
        let tx = self.cmd.clone();
        let gen = self.comments.gen;
        tokio::spawn(async move {
            covers_for(missing, &data).await;
            let _ = tx.send(Command::CommentAvatars(gen));
        });
    }

    fn comments_more(&mut self) {
        if self.comments_busy {
            return;
        }
        let Some(token) = self.comments.continuation.clone() else {
            return;
        };
        let Some(as_account) = self.comments_origin() else {
            return;
        };
        self.comments_busy = true;
        self.comments_page(token, as_account, false);
    }

    fn comments_sort(&mut self, newest: bool) {
        if newest == self.comments.newest || self.comments_busy {
            return;
        }
        let Some(token) = self.comments.sort_token(newest) else {
            return;
        };
        let Some(as_account) = self.comments_origin() else {
            return;
        };
        self.comments_busy = true;
        self.comments.newest = newest;
        self.comments.items.clear();
        self.comments.continuation = None;
        self.comments.view = Some(cm::View::Loading);
        self.comments_ui(true);
        self.comments_page(token, as_account, true);
    }

    fn comments_page(&self, token: String, as_account: bool, replace: bool) {
        let tube = self.tube.clone();
        let client = self.client.clone();
        let tx = self.cmd.clone();
        let gen = self.comments.gen;
        let identity = self.comments.identity.clone();
        tokio::spawn(async move {
            let r = tube
                .comments_continuation(&client, &token, as_account)
                .await
                .map(|p| (p, identity))
                .map_err(Into::into);
            let _ = tx.send(Command::CommentsReady(gen, replace, r));
        });
    }

    fn comment_replies(&mut self, i: usize) {
        if self.comments_busy {
            return;
        }
        let Some(t) = self.comments.thread_of(i) else {
            return;
        };
        let item = &self.comments.items[t];
        let Some(token) = item.replies_token.clone() else {
            return;
        };
        let id = item.comment.id.clone();
        let Some(as_account) = self.comments_origin() else {
            return;
        };
        self.comments_busy = true;
        let tube = self.tube.clone();
        let client = self.client.clone();
        let tx = self.cmd.clone();
        let gen = self.comments.gen;
        tokio::spawn(async move {
            let r = tube
                .comment_replies(&client, &token, as_account)
                .await
                .map_err(Into::into);
            let _ = tx.send(Command::RepliesReady(gen, id, r));
        });
    }

    fn replies_ready(&mut self, gen: u64, id: String, r: Result<innertube::CommentReplies>) {
        if gen != self.comments.gen {
            return;
        }
        self.comments_busy = false;
        match r {
            Ok(page) => {
                self.comments.apply_replies(&id, page);
                self.comments_avatars();
            }
            Err(e) => {
                tracing::debug!(error = %e, "risposte non caricate");
                self.status("Non riesco a caricare le risposte.", false);
            }
        }
        self.comments_ui(false);
    }

    fn comment_like(&mut self, i: usize) {
        if !self.tube.is_logged_in() {
            self.status("Accedi per mettere mi piace ai commenti.", false);
            return;
        }
        if self.comments_origin() != Some(true) {
            return;
        }
        let Some((id, action, token)) = self.comments.vote_for(i) else {
            return;
        };
        self.comments.voting.push(id.clone());
        let tube = self.tube.clone();
        let client = self.client.clone();
        let tx = self.cmd.clone();
        let gen = self.comments.gen;
        tokio::spawn(async move {
            let r = tube
                .comment_action(&client, &token, action.name())
                .await
                .map_err(Into::into);
            let _ = tx.send(Command::VoteReady(gen, id, action, r));
        });
    }

    fn vote_ready(
        &mut self,
        gen: u64,
        id: String,
        action: innertube::CommentAction,
        r: Result<()>,
    ) {
        if gen != self.comments.gen {
            return;
        }
        if let Err(e) = &r {
            tracing::debug!(error = %e, "mi piace al commento non riuscito");
            self.status("Mi piace non riuscito: riprova.", false);
        }
        self.comments.voted(&id, action, r.is_ok());
        self.comments_ui(false);
    }

    fn comment_send(&mut self, text: String, to: i32) {
        if self.comments.sending {
            return;
        }
        let Some(text) = cm::clean_text(&text) else {
            return;
        };
        if !self.tube.is_logged_in() {
            self.status("Accedi per scrivere un commento.", false);
            return;
        }
        if self.comments_origin() != Some(true) {
            self.status("L'account è cambiato: ricarico i commenti.", false);
            return;
        }
        let (command, target) = if to >= 0 {
            let Some(t) = self.comments.thread_of(to as usize) else {
                return;
            };
            let c = &self.comments.items[t].comment;
            match c.commands.reply.clone() {
                Some(cmd) => (cmd, Some(c.id.clone())),
                None => {
                    self.status("A questo commento non si può rispondere.", false);
                    return;
                }
            }
        } else {
            match self.comments.create.clone() {
                Some(cmd) => (cmd, None),
                None => {
                    self.status("Questo brano non accetta commenti dal tuo account.", false);
                    return;
                }
            }
        };
        self.comments.sending = true;
        self.comments_ui(false);
        let tube = self.tube.clone();
        let client = self.client.clone();
        let tx = self.cmd.clone();
        let gen = self.comments.gen;
        tokio::spawn(async move {
            let r = tube
                .comment_write(&client, &command, Some(text.as_str()), false)
                .await
                .map(|answer| innertube::parse_written_comment(&answer))
                .map_err(Into::into);
            let _ = tx.send(Command::SentReady(gen, target, r));
        });
    }

    fn sent_ready(
        &mut self,
        gen: u64,
        target: Option<String>,
        r: Result<Option<innertube::CommentThread>>,
    ) {
        if gen != self.comments.gen {
            // L'elenco è cambiato nel frattempo (altro brano, account, ordine), ma il commento
            // è comunque partito: il campo va svuotato, o un secondo invio lo duplicherebbe.
            if r.is_ok() {
                self.send(Update::CommentSent);
                self.status("Commento pubblicato.", false);
            }
            return;
        }
        self.comments.sending = false;
        if r.is_ok() {
            self.send(Update::CommentSent);
        }
        match r {
            Ok(Some(thread)) => {
                match &target {
                    Some(id) => self.comments.add_reply(id, thread.comment),
                    None => self.comments.add_thread(thread),
                }
                self.status(
                    if target.is_some() {
                        "Risposta pubblicata."
                    } else {
                        "Commento pubblicato."
                    },
                    false,
                );
                self.comments_avatars();
            }
            Ok(None) => {
                // Pubblicato, ma la risposta di YouTube non lo conteneva: si ricarica l'elenco.
                self.status("Pubblicato.", false);
                self.comments.clear();
                self.comments_load();
                return;
            }
            Err(e) => {
                tracing::debug!(error = %e, "commento non pubblicato");
                let lost = matches!(
                    e.downcast_ref::<innertube::Error>(),
                    Some(innertube::Error::WriteUncertain)
                );
                self.status(
                    if lost {
                        // Partito, ma la risposta si è persa: riprovare alla cieca lo duplica.
                        "Connessione caduta durante l’invio: controlla i commenti più recenti prima di riprovare."
                    } else {
                        "Commento non pubblicato: riprova tra poco."
                    },
                    false,
                );
            }
        }
        self.comments_ui(false);
    }
}

/// File in cache (240 px e 96 px) della copertina di un URL.
fn cover_files(cache: &std::path::Path, url: &str) -> (PathBuf, PathBuf) {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    let key = h.finish();
    (
        cache.join(format!("v2-{key:x}.png")), // v2: miniature chieste in grande
        cache.join(format!("v2-{key:x}-s.png")),
    )
}

/// Scarica le miniature (solo dagli host immagini di YouTube, mai con i cookie dell'account) e
/// ne salva due versioni: 240 px per schede e testate, 96 px per righe, coda e barra laterale.
/// Rimpicciolire di 5 volte un'immagine in tempo reale produce aliasing; così no.
async fn covers_for(
    urls: Vec<String>,
    data: &std::path::Path,
) -> HashMap<String, (PathBuf, PathBuf)> {
    use futures_util::{stream, StreamExt};
    let cache = data.join("covers");
    let _ = std::fs::create_dir_all(&cache);
    let mut urls = urls;
    urls.sort();
    urls.dedup();
    let results: HashMap<String, (PathBuf, PathBuf)> = stream::iter(urls)
        .map(|url| {
            let cache = cache.clone();
            async move {
                let (big, small) = cover_files(&cache, &url);
                if big.exists() && small.exists() {
                    return Some((url, (big, small)));
                }
                // Un file illeggibile (scrittura interrotta) si riscarica.
                let saved = big.clone();
                let cached = blocking(move || image::open(&saved).ok()).await.flatten();
                let mut fresh = None;
                if cached.is_none() {
                    // Prima la versione grande chiesta al server, poi l'URL originale.
                    for candidate in crate::art::list_candidates(&url, 320) {
                        if let Some(img) = download_image(&candidate).await {
                            fresh = Some(img);
                            break;
                        }
                    }
                }
                let (b, s) = (big.clone(), small.clone());
                blocking(move || shrink_cover(cached, fresh, &b, &s))
                    .await
                    .flatten()?;
                Some((url, (big, small)))
            }
        })
        .buffer_unordered(8)
        .filter_map(|v| async { v })
        .collect()
        .await;
    // Cache limitata per numero di file (due per copertina).
    if let Ok(entries) = std::fs::read_dir(&cache) {
        let mut paths: Vec<_> = entries
            .flatten()
            .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
            .collect();
        if paths.len() > 1600 {
            paths.sort_by_key(|e| e.0);
            let n = paths.len() - 1600;
            // Mai quelle appena chieste: una pagina piena di copertine vecchie le perderebbe subito.
            let wanted: HashSet<&PathBuf> = results.values().flat_map(|(b, s)| [b, s]).collect();
            let old = paths.into_iter().map(|e| e.1);
            for path in old.filter(|p| !wanted.contains(p)).take(n) {
                let _ = std::fs::remove_file(path);
            }
        }
    }
    results
}

/// Lavoro pesante (immagini, disco) fuori dai thread di tokio. Quei thread portano anche l'audio
/// al player tramite il proxy: occupati a ridimensionare copertine, lasciavano mpv senza dati e
/// l'audio andava a scatti.
async fn blocking<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> Option<T> {
    tokio::task::spawn_blocking(f).await.ok()
}

/// Le due copertine di una miniatura: 240 px (quella già salvata, o la nuova ritagliata al centro,
/// perché le miniature video sono 16:9) e 96 px. Da chiamare con [`blocking`].
fn shrink_cover(
    cached: Option<image::DynamicImage>,
    fresh: Option<image::DynamicImage>,
    big: &std::path::Path,
    small: &std::path::Path,
) -> Option<()> {
    let img = match cached {
        Some(img) => img,
        None => {
            let img = fresh?;
            let side = img.width().min(img.height()).clamp(1, 240);
            let img = img.resize_to_fill(side, side, image::imageops::FilterType::Lanczos3);
            save_image(&img, big, image::ImageFormat::Png)?;
            img
        }
    };
    let tiny = img.resize_to_fill(96, 96, image::imageops::FilterType::Lanczos3);
    save_image(&tiny, small, image::ImageFormat::Png)
}

/// Salva un'immagine senza che un altro la possa leggere a metà: file provvisorio, poi scambio.
fn save_image(
    img: &image::DynamicImage,
    path: &std::path::Path,
    format: image::ImageFormat,
) -> Option<()> {
    let tmp = path.with_extension(format!("{:x}.tmp", rand::random::<u64>()));
    let saved = img
        .save_with_format(&tmp, format)
        .is_ok()
        .then(|| std::fs::rename(&tmp, path).ok())
        .flatten();
    if saved.is_none() {
        let _ = std::fs::remove_file(&tmp);
    }
    saved
}

/// Scarica e decodifica un'immagine dagli host di YouTube (mai con i cookie dell'account).
async fn download_image(url: &str) -> Option<image::DynamicImage> {
    use futures_util::StreamExt;
    const LIMIT: usize = 4 * 1024 * 1024;
    let host = reqwest::Url::parse(url).ok()?.host_str()?.to_owned();
    if !["ytimg.com", "googleusercontent.com", "ggpht.com"]
        .iter()
        .any(|d| host == *d || host.ends_with(&format!(".{d}")))
    {
        return None;
    }
    let response = crate::http::client()
        .get(url)
        .timeout(Duration::from_secs(6))
        .send()
        .await
        .ok()?
        .error_for_status()
        .ok()?;
    if response.content_length().is_some_and(|n| n > LIMIT as u64) {
        return None;
    }
    let mut bytes = Vec::new();
    let mut chunks = response.bytes_stream();
    while let Some(chunk) = chunks.next().await {
        let chunk = chunk.ok()?;
        if bytes.len() + chunk.len() > LIMIT {
            return None;
        }
        bytes.extend_from_slice(&chunk);
    }
    let img = blocking(move || image::load_from_memory(&bytes).ok())
        .await
        .flatten()?;
    // i.ytimg risponde a una dimensione mancante con un grigio 120x90.
    (!crate::art::is_missing_placeholder(img.width(), img.height())).then_some(img)
}

/// Foto del profilo: scaricata da yt3/lh3 (96 px), salvata in `avatar.png` nella cartella dati.
async fn fetch_avatar(url: &str, data: &std::path::Path) -> Option<PathBuf> {
    let mut img = None;
    for candidate in crate::art::list_candidates(url, 96) {
        if let Some(i) = download_image(&candidate).await {
            img = Some(i);
            break;
        }
    }
    let img = img?;
    let path = data.join("avatar.png");
    let target = path.clone();
    blocking(move || {
        let img = img.resize_to_fill(96, 96, image::imageops::FilterType::Lanczos3);
        save_image(&img, &target, image::ImageFormat::Png)
    })
    .await
    .flatten()?;
    Some(path)
}

async fn load_covers(p: &mut Page, data: &std::path::Path) {
    let mut urls: Vec<String> = p
        .rows
        .iter()
        .take(500)
        .chain(p.shelves.iter().flat_map(|s| s.items.iter()))
        .filter_map(|e| e.thumb.clone())
        .collect();
    if let Some(h) = p.hero.as_ref().and_then(|h| h.thumb.clone()) {
        urls.push(h);
    }
    let found = covers_for(urls, data).await;
    for e in p
        .rows
        .iter_mut()
        .chain(p.shelves.iter_mut().flat_map(|s| s.items.iter_mut()))
    {
        if let Some((big, small)) = e.thumb.as_ref().and_then(|u| found.get(u)) {
            e.cover = Some(big.clone());
            e.small = Some(small.clone());
        }
    }
    if let Some(h) = p.hero.as_mut() {
        h.cover = h
            .thumb
            .as_ref()
            .and_then(|u| found.get(u))
            .map(|(b, _)| b.clone());
    }
}

async fn load_entry_covers(list: &mut [Entry], data: &std::path::Path) {
    let found = covers_for(list.iter().filter_map(|e| e.thumb.clone()).collect(), data).await;
    for e in list.iter_mut() {
        if let Some((big, small)) = e.thumb.as_ref().and_then(|u| found.get(u)) {
            e.cover = Some(big.clone());
            e.small = Some(small.clone());
        }
    }
}

/// Scarica e mette in cache la copertina grande (720 px, quadrata) e ne calcola il colore.
/// Solo dagli host delle immagini di YouTube, senza cookie dell'account.
async fn fetch_art(url: &str, data: &std::path::Path) -> Option<(PathBuf, [u8; 3])> {
    use futures_util::StreamExt;
    use std::hash::{Hash, Hasher};
    const LIMIT: usize = 8 * 1024 * 1024;
    let dir = data.join("art");
    let _ = std::fs::create_dir_all(&dir);
    let mut h = std::collections::hash_map::DefaultHasher::new();
    url.hash(&mut h);
    let path = dir.join(format!("{:x}.jpg", h.finish()));
    let colour = |img: &image::DynamicImage| {
        let small = img
            .resize_exact(24, 24, image::imageops::FilterType::Triangle)
            .to_rgb8();
        let px: Vec<[u8; 3]> = small.pixels().map(|p| p.0).collect();
        crate::art::tint(&px)
    };
    if path.exists() {
        if let Ok(img) = image::open(&path) {
            return Some((path, colour(&img)));
        }
    }
    for candidate in crate::art::candidates(url, 720) {
        let Some(host) = reqwest::Url::parse(&candidate)
            .ok()
            .and_then(|u| u.host_str().map(str::to_owned))
        else {
            continue;
        };
        if !["ytimg.com", "googleusercontent.com", "ggpht.com"]
            .iter()
            .any(|d| host == *d || host.ends_with(&format!(".{d}")))
        {
            continue;
        }
        let Ok(response) = crate::http::client()
            .get(&candidate)
            .timeout(Duration::from_secs(10))
            .send()
            .await
        else {
            continue;
        };
        let Ok(response) = response.error_for_status() else {
            continue;
        };
        let mut bytes = Vec::new();
        let mut chunks = response.bytes_stream();
        let mut too_big = false;
        while let Some(chunk) = chunks.next().await {
            let Ok(chunk) = chunk else {
                too_big = true;
                break;
            };
            if bytes.len() + chunk.len() > LIMIT {
                too_big = true;
                break;
            }
            bytes.extend_from_slice(&chunk);
        }
        if too_big {
            continue;
        }
        let target = path.clone();
        let tint = blocking(move || {
            let img = image::load_from_memory(&bytes).ok()?;
            if crate::art::is_missing_placeholder(img.width(), img.height()) {
                return None;
            }
            // Le miniature video sono 16:9: si ritaglia il centro, come `object-cover` in Limusic.
            let side = img.width().min(img.height()).clamp(1, 720);
            let square = img.resize_to_fill(side, side, image::imageops::FilterType::Lanczos3);
            let tint = colour(&square);
            let square = image::DynamicImage::ImageRgb8(square.to_rgb8());
            save_image(&square, &target, image::ImageFormat::Jpeg).map(|_| tint)
        })
        .await
        .flatten();
        let Some(tint) = tint else {
            continue;
        };
        // Cache limitata: le copertine grandi più vecchie se ne vanno oltre le 120.
        if let Ok(entries) = std::fs::read_dir(&dir) {
            let mut files: Vec<_> = entries
                .flatten()
                .filter_map(|e| Some((e.metadata().ok()?.modified().ok()?, e.path())))
                .collect();
            if files.len() > 120 {
                files.sort_by_key(|e| e.0);
                let n = files.len() - 120;
                for (_, old) in files.into_iter().take(n) {
                    let _ = std::fs::remove_file(old);
                }
            }
        }
        return Some((path, tint));
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::Receiver;

    struct Bench {
        app: Engine,
        ui: Receiver<Update>,
        _cmd: UnboundedReceiver<Command>,
        dir: PathBuf,
    }
    impl Drop for Bench {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.dir);
        }
    }
    impl Bench {
        /// L'app senza GUI, con libmpv vero ma muto. La rete non serve: le risposte si danno a mano.
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("ambra-test-{:x}", rand::random::<u64>()));
            std::fs::create_dir_all(&dir).unwrap();
            let (tx, ui) = std::sync::mpsc::channel();
            let (cmd, rx) = tokio::sync::mpsc::unbounded_channel();
            let player = Player::with_options(&dir.to_string_lossy(), &[("ao", "null")]).unwrap();
            let app = Engine::new(
                Settings::default(),
                dir.clone(),
                false,
                tx,
                cmd,
                Some(player),
                None,
            );
            Self {
                app,
                ui,
                _cmd: rx,
                dir,
            }
        }
        fn fails(&mut self, why: Failure) {
            let gen = self.app.generation;
            self.app.resolved(gen, song("x"), Err(why));
        }
        fn statuses(&self) -> Vec<String> {
            self.ui
                .try_iter()
                .filter_map(|u| match u {
                    Update::Status(s, _) => Some(s),
                    _ => None,
                })
                .collect()
        }
        fn page(&mut self, p: Page) {
            self.app.page_gen += 1;
            self.app.page_ready(self.app.page_gen, Ok(p));
        }
    }
    fn song(id: &str) -> SongItem {
        SongItem {
            video_id: id.into(),
            title: id.into(),
            ..Default::default()
        }
    }
    fn list(title: &str, ids: &[&str], token: Option<&str>) -> Page {
        Page {
            view: pages::VIEW_DETAIL,
            title: title.into(),
            rows: ids.iter().map(|i| Entry::song(song(i))).collect(),
            rows_are_list: true,
            continuation: token.map(Into::into),
            ..Default::default()
        }
    }
    fn ids(q: &[SongItem]) -> Vec<&str> {
        q.iter().map(|s| s.video_id.as_str()).collect()
    }

    #[tokio::test]
    async fn an_unplayable_track_is_skipped() {
        let mut b = Bench::new();
        b.page(list("P", &["a", "b", "c"], None));
        b.app.open_row(0);
        b.fails(Failure::Unavailable);
        assert_eq!(b.app.current, Some(1));
        // Senza rete invece si resta lì, e Riproduci riprova lo stesso brano.
        b.fails(Failure::Offline);
        assert_eq!(b.app.current, Some(1));
        assert!(b.statuses().last().unwrap().contains("connessione"));
        // Il compito finto non è finito da solo: lo si chiude come farebbe la risposta vera.
        b.app.resolver.take().unwrap().abort();
        let gen = b.app.generation;
        b.app.toggle();
        assert_eq!(b.app.current, Some(1));
        assert!(b.app.generation > gen);
    }

    #[tokio::test]
    async fn skipping_gives_up_after_a_few_failures() {
        let mut b = Bench::new();
        let all: Vec<String> = (0..20).map(|i| i.to_string()).collect();
        let refs: Vec<&str> = all.iter().map(String::as_str).collect();
        b.page(list("P", &refs, None));
        b.app.open_row(0);
        for _ in 0..queue::MAX_FAILURES {
            b.fails(Failure::Unavailable);
        }
        assert_eq!(b.app.current, Some(queue::MAX_FAILURES as usize - 1));
        assert!(b.statuses().last().unwrap().contains("mi fermo"));
    }

    #[tokio::test]
    async fn events_of_the_previous_track_are_ignored() {
        let mut b = Bench::new();
        b.page(list("P", &["a", "b", "c"], None));
        b.app.open_row(1);
        // Il brano b si sta ancora preparando: la fine di quello prima non deve saltarlo.
        b.app.player_event(PlayerEvent::TrackEnded);
        b.app.player_event(PlayerEvent::TrackFailed("x".into()));
        b.app.player_event(PlayerEvent::Position(99.0));
        assert_eq!(b.app.current, Some(1));
        assert_eq!(b.app.position, 0.0);
    }

    #[tokio::test]
    async fn an_interrupted_track_resumes_once_where_it_was() {
        let mut b = Bench::new();
        b.page(list("P", &["a", "b"], None));
        b.app.open_row(0);
        b.app.loaded = true;
        b.app.player_event(PlayerEvent::Position(42.0));
        b.app.player_event(PlayerEvent::TrackFailed("rete".into()));
        assert_eq!((b.app.current, b.app.position), (Some(0), 42.0));
        b.app.loaded = true;
        b.app.player_event(PlayerEvent::TrackFailed("rete".into()));
        assert_eq!(b.app.current, Some(1), "alla seconda si passa oltre");
        assert_eq!(b.app.position, 0.0);
    }

    #[tokio::test]
    async fn a_long_playlist_keeps_filling_the_queue() {
        let mut b = Bench::new();
        b.page(list("P", &["a", "b"], Some("T1")));
        b.app.open_row(1);
        let (ctx, gen) = (b.app.context, b.app.generation);
        // Finita la coda si aspetta la pagina, poi si prosegue con il suo primo brano.
        b.app.loaded = true;
        b.app.player_event(PlayerEvent::TrackEnded);
        assert_eq!(b.app.current, Some(1));
        b.app
            .queue_loaded(ctx, gen, true, Ok((vec![song("c"), song("d")], None)));
        assert_eq!(ids(&b.app.queue), ["a", "b", "c", "d"]);
        assert_eq!(b.app.current, Some(2));
        assert_eq!(b.app.queue_more, None);
        // Una pagina della coda precedente non entra in quella nuova.
        b.app.play_song(song("z"));
        b.app
            .queue_loaded(ctx, gen, false, Ok((vec![song("e")], None)));
        assert_eq!(ids(&b.app.queue), ["z"]);
    }

    #[tokio::test]
    async fn the_radio_fills_the_queue_even_if_the_first_track_was_resumed() {
        let mut b = Bench::new();
        b.app.play_song(song("a"));
        let (ctx, gen) = (b.app.context, b.app.generation);
        b.app.loaded = true;
        b.app.track_failed();
        b.app
            .radio_ready(ctx, gen, false, Ok(vec![song("a"), song("b")]));
        assert_eq!(ids(&b.app.queue), ["a", "b"]);
    }

    #[tokio::test]
    async fn repeat_all_wins_over_the_radio_on_next() {
        let mut b = Bench::new();
        b.page(list("P", &["a", "b"], None));
        b.app.open_row(1);
        b.app.repeat = 1;
        b.app.skip(1);
        assert_eq!(b.app.current, Some(0));
    }

    #[tokio::test]
    async fn a_failed_load_more_can_be_retried() {
        let mut b = Bench::new();
        b.page(list("P", &["a"], Some("T1")));
        b.app.more();
        let gen = b.app.page_gen;
        b.app.page_ready(gen, Err(anyhow!("rete")));
        assert_eq!(b.app.continuation.as_deref(), Some("T1"));
        // E i brani caricati restano tornando indietro.
        b.page(Page {
            append: true,
            ..list("", &["b"], Some("T2"))
        });
        b.page(list("Altra", &["x"], None));
        b.app.back();
        assert_eq!(b.app.rows.len(), 2);
        assert_eq!(b.app.continuation.as_deref(), Some("T2"));
    }

    #[tokio::test]
    async fn back_from_settings_returns_to_the_page_underneath() {
        let mut b = Bench::new();
        b.page(list("Uno", &["a"], None));
        b.page(list("Due", &["b"], None));
        b.app.browse(pages::VIEW_SETTINGS);
        b.app.back();
        assert_eq!(b.app.title, "Due");
        b.app.back();
        assert_eq!(b.app.title, "Uno");
    }

    #[tokio::test]
    async fn a_page_asked_before_settings_does_not_close_them() {
        let mut b = Bench::new();
        b.page(list("Uno", &["a"], None));
        b.app.page_gen += 1;
        b.app.browse(pages::VIEW_SETTINGS);
        let _ = b.ui.try_iter().count();
        b.app
            .page_ready(b.app.page_gen, Ok(list("Due", &["b"], None)));
        assert!(!b.ui.try_iter().any(|u| matches!(u, Update::Page(_))));
        b.app.back();
        assert_eq!(b.app.title, "Due");
    }

    #[tokio::test]
    async fn logging_out_forgets_the_account_pages() {
        let mut b = Bench::new();
        b.page(list("Privata", &["a"], Some("T")));
        b.page(list("Privata 2", &["b"], None));
        b.app.logout();
        b.app.back();
        assert!(b.app.shown.is_none() && b.app.rows.is_empty());
        assert_eq!(b.app.continuation, None);
    }

    #[tokio::test]
    async fn reloading_the_same_page_is_not_a_step_back() {
        let mut b = Bench::new();
        b.page(list("Uno", &["a"], None));
        b.page(list("Uno", &["a"], None));
        assert!(b.app.history.is_empty());
    }

    #[tokio::test]
    async fn local_hearts_follow_the_favourites_everywhere() {
        let mut b = Bench::new();
        b.page(list("Uno", &["a"], None));
        b.app.toggle_favorite(song("a"));
        assert!(b.app.rows[0].liked);
        b.page(list("Due", &["b"], None));
        b.app.toggle_favorite(song("a"));
        b.app.back();
        assert!(!b.app.rows[0].liked);
    }

    #[test]
    fn damaged_settings_keep_what_is_readable() {
        let dir = std::env::temp_dir().join(format!("ambra-set-{:x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut s = Settings {
            volume: 33,
            favorites: vec![song("a"), song("b")],
            ..Default::default()
        };
        s.save(&dir).unwrap();
        s.volume = 34;
        s.save(&dir).unwrap();
        assert_eq!(Settings::load(&dir).volume, 34);
        // Una voce del tipo sbagliato e un preferito illeggibile non portano via il resto.
        let path = dir.join("settings.json");
        let mut v: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        v["theme"] = 7.into();
        v["favorites"].as_array_mut().unwrap().push(5.into());
        std::fs::write(&path, v.to_string()).unwrap();
        let got = Settings::load(&dir);
        assert_eq!((got.volume, got.theme.as_str()), (34, "dark"));
        assert_eq!(ids(&got.favorites), ["a", "b"]);
        assert!(dir.join("settings.rovinato.json").exists());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[tokio::test]
    async fn a_damaged_cover_is_not_left_behind() {
        let dir = std::env::temp_dir().join(format!("ambra-img-{:x}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        let img = image::DynamicImage::new_rgb8(4, 4);
        let path = dir.join("c.png");
        save_image(&img, &path, image::ImageFormat::Png).unwrap();
        assert!(image::open(&path).is_ok());
        assert_eq!(std::fs::read_dir(&dir).unwrap().count(), 1);
        let _ = std::fs::remove_dir_all(dir);
    }
}

#[cfg(test)]
mod starvation {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// Server che risponde ai Range come googlevideo, con un file di 3 MB.
    async fn upstream() -> String {
        let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let a = l.local_addr().unwrap();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = l.accept().await {
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                    let total: u64 = 3_000_000;
                    let (a, b) = req
                        .split("range: bytes=")
                        .nth(1)
                        .and_then(|r| {
                            let r = r.split("\r\n").next()?;
                            let mut p = r.split('-');
                            Some((
                                p.next()?.parse::<u64>().ok()?,
                                p.next()?.parse::<u64>().ok().unwrap_or(total - 1),
                            ))
                        })
                        .unwrap_or((0, total - 1));
                    let len = b - a + 1;
                    let head = format!("HTTP/1.1 206 Partial Content\r\nContent-Length: {len}\r\nContent-Range: bytes {a}-{b}/{total}\r\nContent-Type: audio/webm\r\nConnection: close\r\n\r\n");
                    let _ = s.write_all(head.as_bytes()).await;
                    let chunk = vec![0u8; 16384];
                    let mut left = len;
                    while left > 0 {
                        let k = left.min(16384) as usize;
                        if s.write_all(&chunk[..k]).await.is_err() {
                            return;
                        }
                        left -= k as u64;
                        // ~1 MB/s: come una rete lenta, lettura continua.
                        tokio::time::sleep(Duration::from_millis(16)).await;
                    }
                });
            }
        });
        format!("http://{a}/videoplayback")
    }

    /// Misura, non controllo: dipende dalla CPU. `cargo test --release starvation -- --ignored
    /// --nocapture`, e con `SENZA_COPERTINE=1` il riferimento.
    #[test]
    #[ignore]
    fn proxy_gap_while_covers_are_processed() {
        // Due thread, come prima della correzione: il caso peggiore.
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        rt.block_on(async {
            crate::audioproxy::start();
            let up = upstream().await;
            let url = crate::audioproxy::register(&up, &HashMap::new()).unwrap();
            // Il lavoro delle copertine di una pagina, come lo fa covers_for: 24 immagini, 8 alla volta.
            let dir = std::env::temp_dir().join(format!("ambra-cov-{:x}", rand::random::<u64>()));
            std::fs::create_dir_all(&dir).unwrap();
            let work = dir.clone();
            tokio::spawn(async move {
                use futures_util::{stream, StreamExt};
                tokio::time::sleep(Duration::from_millis(300)).await;
                let n = if std::env::var_os("SENZA_COPERTINE").is_some() {
                    0
                } else {
                    24
                };
                stream::iter(0..n)
                    .map(|i| {
                        let (b, s) = (
                            work.join(format!("{i}.png")),
                            work.join(format!("{i}-s.png")),
                        );
                        async move {
                            let img = image::DynamicImage::new_rgb8(1280, 720);
                            blocking(move || shrink_cover(None, Some(img), &b, &s)).await
                        }
                    })
                    .buffer_unordered(8)
                    .collect::<Vec<_>>()
                    .await;
            });
            let mut r = crate::http::client().get(&url).send().await.unwrap();
            let mut last = std::time::Instant::now();
            let mut worst = Duration::ZERO;
            let mut got = 0;
            loop {
                let Ok(Some(c)) = r.chunk().await else { break };
                got += c.len();
                worst = worst.max(last.elapsed());
                last = std::time::Instant::now();
                if got > 2_500_000 {
                    break;
                }
            }
            println!(
                "PAUSA MASSIMA DEL FLUSSO: {} ms, {got} byte",
                worst.as_millis()
            );
            let _ = std::fs::remove_dir_all(dir);
        });
    }
}
