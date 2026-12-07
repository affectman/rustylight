use anyhow::{Result, anyhow, ensure};
use std::sync::Mutex;

/// Runs once with the session's error, or `None` after a normal end.
type Finished = Box<dyn FnOnce(Option<String>) + Send>;
type Waiter = (i64, Finished);
pub(crate) type SessionResult = Mutex<Option<Waiter>>;

/// Open the player without waiting for it: the launcher stays usable while a stream runs, also
/// in picture-in-picture. `finished` runs when the player reports back.
pub(crate) fn start_session(
    session: &SessionResult,
    start: impl FnOnce(i64) -> Result<()>,
    finished: impl FnOnce(Option<String>) + Send + 'static,
) -> Result<()> {
    let id = loop {
        let mut bytes = [0; 8];
        getrandom::fill(&mut bytes).map_err(|_| anyhow!("Сеанс недоступен"))?;
        let id = i64::from_ne_bytes(bytes);
        if id != 0 {
            break id;
        }
    };
    {
        let mut slot = session.lock().map_err(|_| anyhow!("Сеанс недоступен"))?;
        ensure!(slot.is_none(), "Плеер уже открыт");
        *slot = Some((id, Box::new(finished)));
    }
    if let Err(error) = start(id) {
        // The player never opened: nothing to report later.
        if let Ok(mut slot) = session.lock()
            && slot.as_ref().is_some_and(|(waiting, _)| *waiting == id)
        {
            slot.take();
        }
        return Err(error);
    }
    Ok(())
}

pub(crate) fn finish_session(session: &SessionResult, id: i64, error: Option<String>) -> bool {
    let waiter = {
        let Ok(mut slot) = session.lock() else {
            return false;
        };
        if !slot.as_ref().is_some_and(|(waiting, _)| *waiting == id) {
            return false;
        }
        slot.take()
    };
    // Outside the lock: the callback may start the next session.
    waiter.is_some_and(|(_, finished)| {
        finished(error);
        true
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::{Arc, mpsc};

    fn recorder() -> (
        impl FnOnce(Option<String>) + Send + 'static,
        mpsc::Receiver<Option<String>>,
    ) {
        let (tx, rx) = mpsc::channel();
        (move |error| tx.send(error).unwrap(), rx)
    }

    #[test]
    fn the_player_reports_its_error_later_without_blocking_the_start() {
        let session = SessionResult::default();
        assert!(!finish_session(&session, 0, None));
        let opened = Arc::new(Mutex::new(0));
        let (finished, results) = recorder();
        let seen = opened.clone();
        start_session(
            &session,
            move |id| {
                *seen.lock().unwrap() = id;
                Ok(())
            },
            finished,
        )
        .unwrap();
        let id = *opened.lock().unwrap();
        assert!(
            results.try_recv().is_err(),
            "start returns before the session ends"
        );
        assert!(!finish_session(&session, id.wrapping_add(1), None));
        assert!(finish_session(&session, id, Some("Decoder failed".into())));
        assert_eq!(
            results.try_recv().unwrap().as_deref(),
            Some("Decoder failed")
        );
        assert!(!finish_session(&session, id, None), "reported once");
    }

    #[test]
    fn only_one_player_runs_at_a_time() {
        let session = SessionResult::default();
        let (first, _) = recorder();
        start_session(&session, |_| Ok(()), first).unwrap();
        let (second, _) = recorder();
        let busy = start_session(&session, |_| Ok(()), second).unwrap_err();
        assert_eq!(busy.to_string(), "Плеер уже открыт");
    }

    #[test]
    fn a_player_that_cannot_open_frees_the_slot_without_a_report() {
        let session = SessionResult::default();
        let (finished, results) = recorder();
        let failed = start_session(&session, |_| Err(anyhow!("Could not open")), finished);
        assert_eq!(failed.unwrap_err().to_string(), "Could not open");
        assert!(results.try_recv().is_err());
        let (next, _) = recorder();
        start_session(&session, |_| Ok(()), next).unwrap();
    }
}
