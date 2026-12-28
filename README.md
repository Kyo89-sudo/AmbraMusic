<p align="center">
  <img src="assets/icon-256.png" width="112" alt="Logo AmbraMusic">
</p>
<h1 align="center">AmbraMusic</h1>
<p align="center"><strong>YouTube Music sul desktop Windows, in Rust e Slint.</strong></p>
<p align="center">
  <a href="https://github.com/Kyo89-sudo/AmbraMusic/releases/latest"><img src="https://img.shields.io/badge/versione-0.6.0-f59e0b?style=flat-square" alt="Versione 0.6.0"></a>
  <img src="https://img.shields.io/badge/piattaforma-Windows_x64-2563eb?style=flat-square" alt="Windows x64">
  <img src="https://img.shields.io/badge/stato-beta-64748b?style=flat-square" alt="Beta">
  <a href="LICENSE"><img src="https://img.shields.io/badge/licenza-GPL--3.0--or--later-16a34a?style=flat-square" alt="Licenza GPL-3.0-or-later"></a>
</p>
<p align="center">
  <a href="https://github.com/Kyo89-sudo/AmbraMusic/releases/latest">Scarica</a> ·
  <a href="#funzioni">Funzioni</a> ·
  <a href="docs/USO.md">Guida</a> ·
  <a href="CHANGELOG.md">Changelog</a> ·
  <a href="docs/BUILD.md">Compilare</a> ·
  <a href="https://github.com/Kyo89-sudo/AmbraMusic/issues">Segnala un problema</a>
</p>

AmbraMusic è un client desktop indipendente per **YouTube Music**, fatto per Windows. È un programma nativo, senza browser incorporato per l'interfaccia: con lui cerchi, ascolti e organizzi la tua coda, con il tuo account o senza. L'audio passa direttamente da libmpv.

Nasce da [Limusic](https://github.com/SimoHypers/limusic) di SimoHypers, da cui prende il motore che parla con YouTube e l'impostazione di molte funzioni. Interfaccia, player e coda sono scritti per AmbraMusic.

<p align="center">
  <img src="docs/images/ambramusic-0.6.0-dark.png" width="1100" alt="AmbraMusic 0.6.0 nel tema scuro: barra laterale con la libreria, coda con il brano in ascolto e scheda del player">
</p>
<p align="center"><sub>AmbraMusic 0.6.0 nel tema scuro, con dati dimostrativi</sub></p>

<details>
<summary>Altre schermate: tema chiaro e Impostazioni</summary>

![AmbraMusic 0.6.0 nel tema chiaro](docs/images/ambramusic-0.6.0-light.png)

![Impostazioni di AmbraMusic 0.6.0, scheda Aspetto](docs/images/ambramusic-0.6.0-settings.png)
</details>

## Novità della 0.6

- **Interfaccia nuova** per barra laterale, player, coda e Impostazioni, sul modello di Limusic 2.0, con colori più caldi intorno all'ambra dell'icona.
- **La tua libreria** nella barra laterale: cerca una playlist per nome, mettile in ordine alfabetico e riconosci subito quella che sta suonando. La barra si riduce a icone quando serve spazio.
- **Coda più chiara:** da dove suona, quanto dura e a che ora finisce, con le sezioni «Già ascoltati», «In riproduzione» e «A seguire».
- **Accesso Google che resta attivo:** su Windows la sessione non si perde più dopo qualche ora.
- **Audio senza scatti** anche aprendo pagine piene di copertine (dalla 0.5.11).

Tutte le modifiche sono nel [changelog](CHANGELOG.md).

## Funzioni

| | |
| :--- | :--- |
| **Ricerca e scoperta** | Ricerca con suggerimenti e filtri; Home, album, artisti e playlist di YouTube Music. |
| **Ascolto** | Casuale, ripeti, continua con brani simili; le playlist lunghe si caricano mentre ascolti; i brani non disponibili si saltano da soli. |
| **Coda** | Durata e ora di fine, sezioni per ciò che hai ascoltato e ciò che viene dopo, rimozione di un brano o di tutti quelli a seguire. |
| **Libreria** | Con l'account: playlist e brani che ti piacciono. Senza account: preferiti locali. |
| **In riproduzione** | Copertina grande con sfondo preso dai suoi colori. |
| **Commenti** | Commenti del brano accanto alla coda, con risposte e ordinamento. Si possono spegnere. |
| **Aspetto** | Tema chiaro e scuro, barra laterale ridotta, playlist a sinistra o a destra. |
| **Sistema** | Area di notifica, istanza unica, stato su Discord. |

La [guida](docs/USO.md) spiega ogni funzione nel dettaglio.

## Installazione

1. Dalla [pagina delle versioni](https://github.com/Kyo89-sudo/AmbraMusic/releases/latest) scarica `AmbraMusic-Setup-…-x64.exe`, oppure lo zip portabile se non vuoi installare nulla.
2. Se AmbraMusic è aperto, chiudilo con **Esci** dall'icona nell'area di notifica.
3. Avvia l'installer. Funziona sul tuo utente, senza permessi di amministratore, e aggiorna una versione precedente mantenendo impostazioni e accesso.

Serve Windows 10 o 11 a 64 bit. Per l'accesso Google serve anche WebView2 Runtime, già presente in Windows 11.

> [!NOTE]
> L'installer non è firmato con un certificato, quindi la prima volta Windows può bloccarlo.
> - Con **«Windows ha protetto il PC»** scegli *Ulteriori informazioni → Esegui comunque*.
> - Se il file risulta bloccato, apri *Proprietà* e spunta **Sblocca**.
>
> Altri casi nella [guida all'installazione](docs/INSTALLAZIONE.md).

Per compilare dai sorgenti c'è la guida [BUILD.md](docs/BUILD.md). Per provare l'interfaccia senza account c'è la modalità demo (`AmbraMusic --demo`).

## Account e riservatezza

L'accesso si fa da **Impostazioni → Account**, nella pagina ufficiale di Google aperta in una finestra a parte. Password e codici li inserisci solo lì. AmbraMusic riceve unicamente la sessione di YouTube Music, che su Windows viene salvata cifrata e legata al tuo utente.

Cookie e file di sessione equivalgono a una password: non metterli in segnalazioni, log o commit. Altri dettagli nella [guida](docs/USO.md#account-e-sessione).

## Stato del progetto

AmbraMusic è in **beta**. Funziona ogni giorno, ma dipende da come risponde YouTube Music, che cambia spesso: per questo il motore viene riallineato a Limusic a ogni sua versione. Ogni rilascio passa i test automatici e la compilazione Windows su GitHub. Cosa è stato provato, e cosa no, è scritto in [VERIFICA.md](VERIFICA.md).

Non ci sono ancora:
- testi dei brani;
- video;
- modifica delle playlist;
- tasti multimediali di sistema;
- aggiornamenti automatici;
- scelta del canale per gli account con più canali YouTube.

## Segnalazioni

[Apri una issue](https://github.com/Kyo89-sudo/AmbraMusic/issues) indicando:
- la versione di AmbraMusic e di Windows;
- cosa hai fatto e cosa ti aspettavi;
- se è un problema grafico, uno screenshot senza dati personali.

## Crediti e licenza

| Componente | Ruolo |
| :--- | :--- |
| [Limusic](https://github.com/SimoHypers/limusic) | Progetto di origine e motore YouTube (`vendor/innertube`) |
| [Rust](https://www.rust-lang.org/) e [Slint](https://slint.dev/) | Logica e interfaccia |
| [libmpv](https://mpv.io/) | Riproduzione audio |
| [WebView2](https://developer.microsoft.com/microsoft-edge/webview2/) | Finestra di accesso Google |
| [Lucide](https://lucide.dev/) | Icone ([licenza](assets/fonts/LUCIDE-LICENSE.txt)) |

AmbraMusic è sviluppato da **Kyo89-sudo** a partire dal lavoro di **SimoHypers e contributori**. Provenienza del codice e versioni di riferimento sono in [THIRD-PARTY.md](THIRD-PARTY.md).

Il codice è distribuito con licenza **GPL-3.0-or-later** ([testo](LICENSE)). Le copertine musicali appartengono ai rispettivi titolari. AmbraMusic è un progetto indipendente, senza affiliazione con Google, YouTube o Discord.
