//! Prove con libmpv vero e uscita audio muta.
use player::{Player, PlayerEvent};
use std::collections::HashMap;
use std::time::Duration;

/// Un WAV di silenzio lungo `secs`.
fn wav(path: &std::path::Path, secs: u32) {
    let data = vec![0u8; (8000 * 2 * secs) as usize];
    let mut b = Vec::new();
    b.extend(b"RIFF");
    b.extend((36 + data.len() as u32).to_le_bytes());
    b.extend(b"WAVEfmt ");
    b.extend(16u32.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(1u16.to_le_bytes());
    b.extend(8000u32.to_le_bytes());
    b.extend(16000u32.to_le_bytes());
    b.extend(2u16.to_le_bytes());
    b.extend(16u16.to_le_bytes());
    b.extend(b"data");
    b.extend((data.len() as u32).to_le_bytes());
    b.extend(data);
    std::fs::write(path, b).unwrap();
}

#[tokio::test]
async fn plays_from_a_point_then_from_the_top_and_reports_failures() {
    let dir = std::env::temp_dir().join(format!("ambra-player-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("a.wav");
    wav(&file, 30);
    let url = file.to_string_lossy().into_owned();
    let mut p = Player::with_options(&dir.to_string_lossy(), &[("ao", "null")]).unwrap();
    let mut events = p.take_events().unwrap();
    let none = HashMap::new();
    let mut next = async |want: fn(&PlayerEvent) -> bool| {
        tokio::time::timeout(Duration::from_secs(10), async {
            loop {
                let e = events.recv().await.unwrap();
                if want(&e) {
                    return e;
                }
            }
        })
        .await
        .expect("evento non arrivato")
    };

    // Ripresa a metà: si arriva alla fine in un attimo, non in 30 secondi.
    p.load(&url, &none, Some(29.0)).unwrap();
    p.play().unwrap();
    let at = next(|e| matches!(e, PlayerEvent::Position(_))).await;
    assert!(
        matches!(at, PlayerEvent::Position(s) if s >= 28.5),
        "{at:?}"
    );
    next(|e| *e == PlayerEvent::TrackEnded).await;

    // Il punto di partenza non resta attaccato al brano dopo.
    p.load(&url, &none, None).unwrap();
    let at = next(|e| matches!(e, PlayerEvent::Position(_))).await;
    assert!(matches!(at, PlayerEvent::Position(s) if s < 5.0), "{at:?}");

    p.load("/non/esiste.webm", &none, None).unwrap();
    next(|e| matches!(e, PlayerEvent::TrackFailed(_))).await;
    drop(p);
    let _ = std::fs::remove_dir_all(dir);
}
