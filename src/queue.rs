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

/// Brani di fila che non partono prima di fermarsi: oltre, il problema non è il brano.
pub const MAX_FAILURES: u32 = 5;

#[cfg(test)]
mod tests {
    use super::*;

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
