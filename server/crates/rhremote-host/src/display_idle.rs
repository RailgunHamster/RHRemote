//! Reclaim this host's virtual monitor after Sunshine has had no streaming clients for five minutes.
use crate::{sudovda, supervisor, updates::windows as sunshine};
use std::{
    path::Path,
    sync::{Arc, Mutex, mpsc},
    thread,
    time::{Duration, Instant},
};

const IDLE_TIMEOUT: Duration = Duration::from_secs(5 * 60);
const POLL: Duration = Duration::from_secs(10);

#[derive(Default)]
struct IdleWindow {
    since: Option<Instant>,
    last_check: Option<Instant>,
}

impl IdleWindow {
    fn expired(&mut self, now: Instant, prepared: Instant, quiet: Option<Duration>) -> bool {
        let previous = self.last_check.replace(now);
        let Some(quiet) = quiet else {
            self.since = None;
            return false;
        };
        let since = self.since.get_or_insert(now);
        // A new prepare can reuse the same monitor. Sunshine's admission clock
        // also catches a short reconnect that starts and finishes between polls.
        if previous.is_none_or(|last| now.duration_since(last) > POLL * 2)
            || prepared > *since
            || quiet < now.duration_since(*since)
        {
            *since = now;
        }
        now.duration_since(*since) >= IDLE_TIMEOUT
    }
}

pub struct Monitor {
    stop: mpsc::Sender<()>,
    worker: Option<thread::JoinHandle<()>>,
}

impl Monitor {
    pub fn start(config: &Path, display_gate: Arc<Mutex<()>>) -> Result<Self, String> {
        let port = sunshine::port(config)?;
        let directory = sunshine::root()?;
        let (stop, receiver) = mpsc::channel();
        let worker = thread::Builder::new()
            .name("virtual-display-idle".into())
            .spawn(move || {
                let mut window = IdleWindow::default();
                while matches!(
                    receiver.recv_timeout(POLL),
                    Err(mpsc::RecvTimeoutError::Timeout)
                ) {
                    let Some(prepared) = sudovda::last_prepared() else {
                        window = IdleWindow::default();
                        continue;
                    };
                    let quiet = sunshine::stream_quiet_time(port).ok();
                    if !window.expired(Instant::now(), prepared, quiet) {
                        continue;
                    }
                    // Use the same lock as /display/prepare through the final check and unplug.
                    let Ok(_guard) = display_gate.try_lock() else {
                        continue;
                    };
                    if sudovda::last_prepared() != Some(prepared) {
                        continue;
                    }
                    match sunshine::with_idle_streams(
                        &directory,
                        port,
                        IDLE_TIMEOUT,
                        sudovda::remove_owned_display,
                    ) {
                        Ok(()) => supervisor::log(
                            "virtual_display_idle_removed",
                            "No Moonlight sessions for five minutes",
                        ),
                        Err(error) => supervisor::log("virtual_display_idle_deferred", error),
                    }
                }
            })
            .map_err(|error| error.to_string())?;
        Ok(Self {
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        let _ = self.stop.send(());
        if let Some(worker) = self.worker.take() {
            let _ = worker.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const QUIET: Option<Duration> = Some(Duration::from_secs(600));

    #[test]
    fn abandoned_prepare_expires_after_five_minutes() {
        let start = Instant::now();
        let mut window = IdleWindow::default();
        for tick in 0..30 {
            assert!(!window.expired(start + POLL * tick, start, QUIET));
        }
        assert!(window.expired(start + IDLE_TIMEOUT, start, QUIET));
    }

    #[test]
    fn busy_unknown_or_brief_reconnect_restarts_the_full_window() {
        let start = Instant::now();
        for interrupted in [None, Some(Duration::from_secs(1))] {
            let mut window = IdleWindow::default();
            for tick in 0..30 {
                assert!(!window.expired(start + POLL * tick, start, QUIET));
            }
            assert!(!window.expired(start + IDLE_TIMEOUT, start, interrupted));
            for tick in 31..60 {
                assert!(!window.expired(start + POLL * tick, start, QUIET));
            }
            window.expired(start + POLL * 60, start, QUIET);
            assert!(window.expired(start + POLL * 61, start, QUIET));
        }
    }

    #[test]
    fn reused_monitor_and_sleep_cannot_inherit_an_expired_timer() {
        let start = Instant::now();
        let mut window = IdleWindow::default();
        for tick in 0..=30 {
            window.expired(start + POLL * tick, start, QUIET);
        }
        let prepared = start + IDLE_TIMEOUT + Duration::from_secs(1);
        assert!(!window.expired(start + POLL * 31, prepared, QUIET));
        assert!(!window.expired(start + POLL * 100, prepared, QUIET));
    }
}
