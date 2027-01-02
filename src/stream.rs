//! Dal brano al flusso audio: client diretto, HLS quando i file sono tronchi, RustyPipe, e infine
//! il brano gemello a cui YouTube rimanda un id non riproducibile.
//!
//! Da alcune reti googlevideo serve solo il primo MiB dei file audio e rifiuta il resto: un
//! controllo sul primo byte passa, e il brano si interrompe dopo pochi secondi. Qui si controlla
//! sempre la **coda** del file prima di consegnarlo al player.

use innertube::models::player::PlayerResponse;
use innertube::{
    find_format, hls_audio_rendition, pick_hls_variant, rustypipe_fallback, AudioQuality, Clients,
    InnerTube, Live, YouTubeClient,
};
use std::collections::HashMap;
use std::time::Duration;

const QUALITY: AudioQuality = AudioQuality::High;
const PROBE_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq)]
pub struct Stream {
    pub url: String,
    pub headers: HashMap<String, String>,
}

/// Perché non c'è un flusso: cambia se saltare il brano o aspettare la rete.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    /// YouTube ha risposto, e il brano non si può riprodurre.
    Unavailable,
    /// Nessuna risposta da YouTube: saltare al brano dopo non servirebbe.
    Offline,
}

/// Risolve `id`; se non si riproduce prova una volta il gemello indicato da YouTube.
pub async fn resolve(tube: &InnerTube, clients: &Clients, id: &str) -> Result<Stream, Failure> {
    let failure = match resolve_id(tube, clients, id).await {
        Ok(s) => return Ok(s),
        Err(f) => f,
    };
    if failure == Failure::Offline {
        return Err(failure);
    }
    let Some(client) = clients.get(innertube::METADATA_CLIENT) else {
        return Err(failure);
    };
    match innertube::without_healing(tube.watch_redirect(client, id)).await {
        Ok(Some(twin)) => {
            tracing::info!(id, twin, "brano non disponibile, provo il gemello");
            resolve_id(tube, clients, &twin).await
        }
        _ => Err(failure),
    }
}

async fn resolve_id(tube: &InnerTube, clients: &Clients, id: &str) -> Result<Stream, Failure> {
    let mut answered = false;
    if let Some((client, answer)) = ask_player(tube, clients, id).await {
        match answer {
            Ok(reply) => {
                answered = true;
                let status = &reply.playability_status;
                if !status.is_ok() {
                    tracing::warn!(
                        id,
                        status = %status.status,
                        reason = status.reason.as_deref().unwrap_or(""),
                        "YouTube rifiuta il brano"
                    );
                }
                if let Some(s) = from_reply(client, &reply).await {
                    return Ok(s);
                }
            }
            Err(innertube::Error::Http(e)) => {
                tracing::warn!(id, status = ?e.status(), "richiesta /player non riuscita");
                answered = e.status().is_some();
            }
            Err(e) => {
                tracing::warn!(id, error = %e, "risposta /player non valida");
                answered = true;
            }
        }
    }
    match rustypipe_fallback::resolve(id, true).await {
        Ok(s) => {
            let headers = HashMap::new();
            if tail_ok(&s.url, &headers, Some(s.size)).await {
                return Ok(Stream {
                    url: s.url,
                    headers,
                });
            }
            answered = true;
        }
        Err(e) => {
            tracing::warn!(id, error = %e, "ripiego non riuscito");
            answered |= e.answered();
        }
    }
    Err(if answered {
        Failure::Unavailable
    } else {
        Failure::Offline
    })
}

/// Il client per l'audio. Se YouTube lo rifiuta si chiede al suo sostituto: dall'11 dicembre 2026
/// VISIONOS 0.1 riceve spesso `400 Precondition check failed`, e VISIONOS 1.02 risponde
/// (Limusic #960). Prima si passava subito al motore di riserva, e molti brani risultavano non
/// disponibili.
async fn ask_player<'c>(
    tube: &InnerTube,
    clients: &'c Clients,
    id: &str,
) -> Option<(&'c YouTubeClient, Result<PlayerResponse, innertube::Error>)> {
    let client = clients.get(STREAM_CLIENT)?;
    let answer = innertube::without_healing(tube.player(client, id, None, None, None)).await;
    let Some(stand_in) = innertube::stand_in(STREAM_CLIENT)
        .filter(|_| innertube::player_refused(&answer))
        .and_then(|k| clients.get(k))
    else {
        return Some((client, answer));
    };
    tracing::info!(id, "VISIONOS rifiutato, provo VISIONOS 1.02");
    let again = innertube::without_healing(tube.player(stand_in, id, None, None, None)).await;
    Some((stand_in, again))
}

const STREAM_CLIENT: &str = "VISIONOS";

/// Il flusso offerto da una risposta `/player`, già verificato.
async fn from_reply(client: &YouTubeClient, reply: &PlayerResponse) -> Option<Stream> {
    let headers = HashMap::from([("User-Agent".to_owned(), client.user_agent.clone())]);
    match reply.live() {
        Live::Hls(master) => {
            // Diretta: la variante più leggera con audio pieno, o la playlist intera.
            let text = text(master, &headers).await?;
            let url = pick_hls_variant(&text, QUALITY)
                .unwrap_or(master)
                .to_owned();
            return Some(Stream { url, headers });
        }
        Live::NoManifest => return None,
        Live::No => {}
    }
    let data = reply.streaming_data.as_ref()?;
    if let Some(format) = find_format(data, QUALITY) {
        if let Some(url) = format.direct_url() {
            let size = format
                .content_length
                .as_deref()
                .and_then(|n| n.parse().ok());
            if tail_ok(url, &headers, size).await {
                return Some(Stream {
                    url: url.to_owned(),
                    headers,
                });
            }
        }
    }
    // File tronco o assente: lo stesso audio come HLS, se anche l'ultimo segmento risponde.
    let master = text(data.hls_manifest_url.as_deref()?, &headers).await?;
    let (_, url) = hls_audio_rendition(&master, QUALITY)?;
    let media = text(url, &headers).await?;
    if tail_ok(last_segment(&media)?, &headers, None).await {
        tracing::info!("file audio tronco: uso l'audio HLS");
        return Some(Stream {
            url: url.to_owned(),
            headers,
        });
    }
    None
}

/// L'ultimo segmento di una playlist HLS.
fn last_segment(media: &str) -> Option<&str> {
    media
        .lines()
        .rev()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
}

fn request(url: &str, headers: &HashMap<String, String>) -> reqwest::RequestBuilder {
    let mut req = crate::http::client().get(url).timeout(PROBE_TIMEOUT);
    for (k, v) in headers {
        req = req.header(k, v);
    }
    req
}

async fn text(url: &str, headers: &HashMap<String, String>) -> Option<String> {
    let r = request(url, headers).send().await.ok()?;
    r.error_for_status().ok()?.text().await.ok()
}

/// Il flusso arriva fino in fondo? Con la dimensione nota si chiedono gli ultimi byte; senza,
/// basta che la risposta sia buona (il corpo non si scarica).
async fn tail_ok(url: &str, headers: &HashMap<String, String>, size: Option<u64>) -> bool {
    let mut req = request(url, headers).header("Accept-Encoding", "identity");
    if let Some(n) = size.filter(|n| *n > 0) {
        req = req.header(
            "Range",
            format!("bytes={}-{}", n.saturating_sub(256), n - 1),
        );
    }
    match req.send().await {
        Ok(r) if r.status().is_success() => true,
        Ok(r) => {
            tracing::warn!(status = %r.status(), "flusso rifiutato");
            false
        }
        Err(e) => {
            tracing::warn!(error = %e.without_url(), "flusso non verificabile");
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const FILE: u64 = 4_000_000;
    const MIB: u64 = 1 << 20;

    /// Come googlevideo: `/cut` serve solo il primo MiB, `/whole` tutto; più una playlist HLS.
    async fn server() -> String {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        let root = base.clone();
        tokio::spawn(async move {
            while let Ok((mut s, _)) = listener.accept().await {
                let root = root.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 4096];
                    let n = s.read(&mut buf).await.unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_lowercase();
                    let end: Option<u64> = req
                        .split("range: bytes=")
                        .nth(1)
                        .and_then(|r| r.split("\r\n").next()?.split('-').nth(1)?.parse().ok());
                    let path = req.split(' ').nth(1).unwrap_or("").to_owned();
                    let (status, body) = match path.as_str() {
                        "/cut" if end.is_some_and(|e| e >= MIB) => ("403 Forbidden", String::new()),
                        "/cut" | "/whole" => ("206 Partial Content", "x".into()),
                        "/master" => (
                            "200 OK",
                            format!("#EXTM3U\n#EXT-X-MEDIA:URI=\"{root}/media.m3u8\",TYPE=AUDIO,GROUP-ID=\"234\"\n"),
                        ),
                        "/media.m3u8" => (
                            "200 OK",
                            format!("#EXTM3U\n#EXTINF:5,\n{root}/cut\n#EXTINF:5,\n{root}/seg\n#EXT-X-ENDLIST\n"),
                        ),
                        "/seg" => ("200 OK", "x".into()),
                        _ => ("404 Not Found", String::new()),
                    };
                    let _ = s
                        .write_all(
                            format!(
                                "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                                body.len()
                            )
                            .as_bytes(),
                        )
                        .await;
                });
            }
        });
        base
    }

    fn reply(file: &str, hls: Option<&str>) -> PlayerResponse {
        let mut v = serde_json::json!({
            "playabilityStatus": {"status": "OK"},
            "streamingData": {"adaptiveFormats": [{
                "itag": 251, "url": file, "mimeType": "audio/webm; codecs=\"opus\"",
                "bitrate": 130000, "contentLength": FILE.to_string(),
                "audioQuality": "AUDIO_QUALITY_MEDIUM"
            }]}
        });
        if let Some(h) = hls {
            v["streamingData"]["hlsManifestUrl"] = h.into();
        }
        serde_json::from_value(v).unwrap()
    }

    fn client() -> YouTubeClient {
        Clients::bundled().get("VISIONOS").unwrap().clone()
    }

    #[tokio::test]
    async fn a_whole_file_is_used_as_it_is() {
        let b = server().await;
        let file = format!("{b}/whole");
        let s = from_reply(&client(), &reply(&file, None)).await.unwrap();
        assert_eq!(s.url, file);
        assert!(s.headers["User-Agent"].contains("Mozilla"));
    }

    #[tokio::test]
    async fn a_cut_off_file_falls_back_to_hls() {
        let b = server().await;
        let cut = format!("{b}/cut");
        // Il controllo sul primo byte, quello di prima, si faceva ingannare.
        assert!(tail_ok(&cut, &HashMap::new(), Some(1)).await);
        assert!(!tail_ok(&cut, &HashMap::new(), Some(FILE)).await);
        assert_eq!(from_reply(&client(), &reply(&cut, None)).await, None);
        let s = from_reply(&client(), &reply(&cut, Some(&format!("{b}/master")))).await;
        assert_eq!(s.unwrap().url, format!("{b}/media.m3u8"));
    }

    #[tokio::test]
    async fn an_unreachable_stream_is_not_ok() {
        assert!(!tail_ok("http://127.0.0.1:9/x", &HashMap::new(), Some(10)).await);
    }

    #[test]
    fn a_refused_client_has_a_stand_in_with_its_own_user_agent() {
        let clients = Clients::bundled();
        let k = innertube::stand_in(STREAM_CLIENT).expect("VISIONOS ha un sostituto");
        let (a, b) = (clients.get(STREAM_CLIENT).unwrap(), clients.get(k).unwrap());
        assert_eq!(a.client_name, b.client_name);
        assert_ne!(a.client_version, b.client_version);
        // Il sostituto non ha a sua volta un sostituto: al massimo due richieste.
        assert_eq!(innertube::stand_in(k), None);
    }

    #[test]
    fn last_segment_skips_tags_and_blank_lines() {
        assert_eq!(
            last_segment("#EXTM3U\na\n b \n#EXT-X-ENDLIST\n\n"),
            Some("b")
        );
        assert_eq!(last_segment("#EXTM3U\n"), None);
    }
}
