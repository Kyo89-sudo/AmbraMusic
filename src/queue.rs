//! Regole della coda, senza rete né player: cosa viene dopo un brano.

/// Cosa fare alla fine di un brano o premendo Successivo.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Next {
    Play(usize),
    /// La playlist ha altre pagine non ancora in coda: si caricano e si prosegue.
    LoadMore,
    /// Coda finita: continua la radio dell'ultimo brano.
    Radio,
    End,
}

/// Il passo dopo il brano `current`. `repeat`: 0 no, 1 tutta la coda, 2 (ripeti il brano) vale solo
/// alla fine naturale del brano e lo gestisce chi chiama.
pub fn after(current: usize, len: usize, repeat: i32, more: bool, autoplay: bool) -> Next {
    if current + 1 < len {
        Next::Play(current + 1)
    } else if more {
        Next::LoadMore
    } else if repeat == 1 && len > 0 {
        Next::Play(0)
    } else if autoplay {
        Next::Radio
    } else {
        Next::End
    }
}

/// "12 brani · 41 min · fino alle 18:05": i brani dall'attuale in poi e quanto durano. L'ora di
/// fine solo mentre si ascolta, perché in pausa si sposta. `now` = (ora, minuti) del PC.
pub fn summary(
    queue: &[innertube::models::metadata::SongItem],
    current: Option<usize>,
    position: f64,
    playing: bool,
    now: (u16, u16),
) -> String {
    let from = current.unwrap_or(0).min(queue.len());
    let rest = &queue[from..];
    if rest.is_empty() {
        return String::new();
    }
    let mut secs: u64 = rest
        .iter()
        .filter_map(|s| s.duration.as_deref().and_then(seconds))
        .sum();
    if current.is_some() {
        secs = secs.saturating_sub(position.max(0.0) as u64);
    }
    let n = rest.len();
    let mut out = if n == 1 {
        "1 brano".to_owned()
    } else {
        format!("{n} brani")
    };
    if secs >= 60 {
        let m = secs / 60;
        out += &if m >= 60 {
            format!(" · {} h {} min", m / 60, m % 60)
        } else {
            format!(" · {m} min")
        };
        if playing && m < 24 * 60 {
            let end = (now.0 as u64 * 60 + now.1 as u64 + (secs + 30) / 60) % (24 * 60);
            out += &format!(" · fino alle {}:{:02}", end / 60, end % 60);
        }
    }
    out
}

/// "3:42" o "1:02:03" in secondi.
fn seconds(t: &str) -> Option<u64> {
    t.split(':').try_fold(0u64, |acc, p| {
        Some(acc * 60 + p.trim().parse::<u64>().ok()?)
    })
}

/// Brani di fila che non partono prima di fermarsi: oltre, il problema non è il brano.
pub const MAX_FAILURES: u32 = 5;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_summary_counts_from_the_current_track() {
        use innertube::models::metadata::SongItem;
        let s = |d: &str| SongItem {
            duration: Some(d.into()),
            ..Default::default()
        };
        let q = [s("3:00"), s("4:00"), s("1:02:00")];
        assert_eq!(
            summary(&q, Some(1), 60.0, false, (17, 0)),
            "2 brani · 1 h 5 min"
        );
        assert_eq!(
            summary(&q, Some(1), 60.0, true, (23, 30)),
            "2 brani · 1 h 5 min · fino alle 0:35"
        );
        assert_eq!(
            summary(&q[..1], Some(0), 0.0, true, (9, 5)),
            "1 brano · 3 min · fino alle 9:08"
        );
        assert_eq!(summary(&[], None, 0.0, true, (9, 5)), "");
        assert_eq!(seconds("1:02:03"), Some(3723));
        assert_eq!(seconds("x"), None);
    }

    #[test]
    fn what_comes_next() {
        assert_eq!(after(0, 3, 0, true, true), Next::Play(1));
        assert_eq!(after(2, 3, 0, false, true), Next::Radio);
        assert_eq!(after(2, 3, 0, false, false), Next::End);
        // "Ripeti tutto" vince sulla radio, anche premendo Successivo.
        assert_eq!(after(2, 3, 1, false, true), Next::Play(0));
        // Prima il resto della playlist, poi si ricomincia.
        assert_eq!(after(2, 3, 1, true, true), Next::LoadMore);
        assert_eq!(after(0, 0, 1, false, false), Next::End);
    }
}
