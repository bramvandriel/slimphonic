//! "Increase DAW priority": the pool workers RealtimeKit refused, asked
//! again after a Stop, and, when that is not enough, the one-click raise of
//! RealtimeKit's per-user thread limit through `pkexec`.

use crate::SlimphonicApp;
use std::sync::mpsc;

/// RealtimeKit counts every real-time-supervised thread of a user against
/// `--threads-per-user-max` (25 by default), which a desktop session with a
/// browser, a few plugins and this app's workers can exhaust: the workers
/// are then refused real-time and the mixer is held to the ones that got it.
///
/// Runs as root. The override keeps the packaged unit's own ExecStart line
/// (read back with `systemctl cat`, so another distribution's paths and flags
/// survive), drops any limit flags an earlier raise wrote, and appends the
/// raised ones; the empty `ExecStart=` clears the unit's line, as a systemd
/// drop-in must. The restart makes the new limits count at once.
pub(crate) const RAISE_SCRIPT: &str = r#"set -e
dir=/etc/systemd/system/rtkit-daemon.service.d
base=$(systemctl cat rtkit-daemon.service | sed -n 's/^ExecStart=//p' | grep -v '^$' | tail -n 1)
[ -n "$base" ] || exit 1
base=$(printf '%s' "$base" | sed -E 's/ --(threads|processes)-per-user-max([= ][0-9]+)?//g')
mkdir -p "$dir"
printf '[Service]\nExecStart=\nExecStart=%s --threads-per-user-max=128 --processes-per-user-max=128\n' "$base" > "$dir/50-slimphonic.conf"
systemctl daemon-reload
systemctl restart rtkit-daemon.service
"#;

/// How a raise ended.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum RaiseResult {
    Done,
    /// The password dialog was dismissed or refused: nothing changed.
    Cancelled,
    Failed,
}

/// `pkexec` exits 126 when the user dismisses the dialog and 127 when
/// authorization is refused or no agent is there.
pub(crate) fn classify_exit(code: Option<i32>) -> RaiseResult {
    match code {
        Some(0) => RaiseResult::Done,
        Some(126 | 127) => RaiseResult::Cancelled,
        _ => RaiseResult::Failed,
    }
}

/// A raise running on its own thread; the GUI polls it each frame.
pub(crate) struct RaiseJob {
    rx: mpsc::Receiver<RaiseResult>,
}

impl RaiseJob {
    /// `run` is the whole outside world: the app passes `pkexec`, tests
    /// pass a closure.
    pub(crate) fn start(
        run: impl FnOnce() -> Result<Option<i32>, String> + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let result = match run() {
                Ok(code) => classify_exit(code),
                Err(_) => RaiseResult::Failed,
            };
            let _ = tx.send(result);
        });
        Self { rx }
    }

    /// `None` while it still runs.
    pub(crate) fn poll(&self) -> Option<RaiseResult> {
        match self.rx.try_recv() {
            Ok(result) => Some(result),
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => Some(RaiseResult::Failed),
        }
    }
}

/// Whether the CPU popup offers the button: Threads on Auto, a Stop already
/// asked again and some wanted worker is still not real-time, and no raise
/// is running.
pub(crate) fn raise_button_shown(
    auto: bool,
    retried: bool,
    real_time: usize,
    wanted: usize,
    running: bool,
) -> bool {
    auto && retried && !running && real_time < wanted
}

impl SlimphonicApp {
    /// At a Stop: the workers RealtimeKit refused ask once more.
    pub(crate) fn retry_refused_workers_after_stop(&mut self) {
        if self.threads != crate::settings::Threads::Auto {
            return;
        }
        if let Some(pool) = crate::clap_host::global_thread_pool_if_built() {
            if pool.retry_refused_realtime(self.playing) {
                self.perf.rt_retry_tried = true;
            }
        }
    }

    /// The button is up when `raise_button_shown` says so.
    pub(crate) fn raise_button_wanted(&self) -> bool {
        let Some(pool) = crate::clap_host::global_thread_pool_if_built() else {
            return false;
        };
        raise_button_shown(
            self.threads == crate::settings::Threads::Auto,
            self.perf.rt_retry_tried,
            pool.real_time_workers(),
            pool.wanted_realtime(),
            self.rt_raise.is_some(),
        )
    }

    /// The button's click: `pkexec` on its own thread.
    pub(crate) fn start_priority_raise(&mut self) {
        self.start_priority_raise_with(|| {
            crate::web_catalog::tools::run_pkexec_script(RAISE_SCRIPT).map_err(|e| e.to_string())
        });
    }

    pub(crate) fn start_priority_raise_with(
        &mut self,
        run: impl FnOnce() -> Result<Option<i32>, String> + Send + 'static,
    ) {
        if self.rt_raise.is_none() {
            self.rt_raise = Some(RaiseJob::start(run));
        }
    }

    /// Once a frame: takes the finished raise's result.
    pub(crate) fn poll_priority_raise(&mut self) {
        let Some(result) = self.rt_raise.as_ref().and_then(RaiseJob::poll) else {
            return;
        };
        self.rt_raise = None;
        match result {
            RaiseResult::Done => {
                // rtkit restarted with other limits: read them again and
                // let every worker ask.
                crate::platform::rt::reset_rtkit_limits();
                self.perf.rt_retry_tried = false;
                if let Some(pool) = crate::clap_host::global_thread_pool_if_built() {
                    pool.rejoin_workers();
                }
            }
            RaiseResult::Cancelled => {}
            RaiseResult::Failed => {
                self.status_message = Some("Could not increase the DAW priority".to_string());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use eframe::egui;
    use std::time::{Duration, Instant};

    fn app() -> SlimphonicApp {
        SlimphonicApp::new(egui::Context::default(), None, None)
    }

    fn finish(app: &mut SlimphonicApp) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while app.rt_raise.is_some() {
            assert!(Instant::now() < deadline, "the raise never finished");
            app.poll_priority_raise();
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    #[test]
    fn the_override_script_keeps_rtkits_other_flags_and_raises_the_thread_limits() {
        // The unit's own line is read back, not written from memory.
        assert!(RAISE_SCRIPT.contains("systemctl cat rtkit-daemon.service"));
        assert!(RAISE_SCRIPT.contains("ExecStart=%s --threads-per-user-max=128"));
        assert!(RAISE_SCRIPT.contains("--processes-per-user-max=128"));
        // An empty ExecStart= first, or systemd would run both lines.
        assert!(RAISE_SCRIPT.contains("[Service]\\nExecStart=\\nExecStart=%s"));
        assert!(RAISE_SCRIPT.contains("/etc/systemd/system/rtkit-daemon.service.d"));
        assert!(RAISE_SCRIPT.contains("50-slimphonic.conf"));
        // Only the two limits are stripped from the old line; every other flag stays.
        let strip = RAISE_SCRIPT
            .lines()
            .find(|l| l.starts_with("base=$(printf"))
            .unwrap();
        assert!(strip.contains("(threads|processes)-per-user-max"));
        assert!(!strip.contains("max-realtime-priority"));
        let reload = RAISE_SCRIPT.find("systemctl daemon-reload").unwrap();
        let restart = RAISE_SCRIPT.find("systemctl restart rtkit-daemon").unwrap();
        assert!(reload < restart);
    }

    #[test]
    fn the_button_shows_only_when_fewer_workers_are_real_time_than_wanted() {
        assert!(raise_button_shown(true, true, 1, 6, false));
        assert!(!raise_button_shown(true, true, 6, 6, false), "all got it");
        assert!(!raise_button_shown(true, true, 0, 0, false), "none wanted");
        assert!(!raise_button_shown(false, true, 1, 6, false), "Threads Off");
        assert!(
            !raise_button_shown(true, false, 1, 6, false),
            "no retry yet"
        );
        assert!(
            !raise_button_shown(true, true, 1, 6, true),
            "already raising"
        );
    }

    #[test]
    fn a_cancelled_password_dialog_changes_nothing() {
        crate::settings::with_temp_config_home(|| {
            for code in [126, 127] {
                let mut app = app();
                app.perf.rt_retry_tried = true;
                app.start_priority_raise_with(move || Ok(Some(code)));
                finish(&mut app);
                assert!(app.status_message.is_none());
                // The Done branch (limits reread, workers rejoined) is the
                // one that clears this; the pool's generation is global, and
                // any test opening an engine bumps it, so it cannot witness
                // the absence of a rejoin here.
                assert!(app.perf.rt_retry_tried, "the button stays");
            }
        });
    }

    #[test]
    fn a_failed_raise_says_so_in_the_status_bar() {
        crate::settings::with_temp_config_home(|| {
            let mut app = app();
            app.status_message = None;
            app.start_priority_raise_with(|| Ok(Some(1)));
            finish(&mut app);
            assert_eq!(
                app.status_message.as_deref(),
                Some("Could not increase the DAW priority")
            );
        });
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_successful_raise_rereads_the_limits_and_rejoins_the_workers() {
        crate::settings::with_temp_config_home(|| {
            crate::clap_host::global_thread_pool();
            let mut app = app();
            app.perf.rt_retry_tried = true;
            let generation = crate::clap_host::global_thread_pool_context_generation();
            let resets =
                || crate::platform::rt::RTKIT_RESETS.load(std::sync::atomic::Ordering::Relaxed);
            let before = resets();
            app.start_priority_raise_with(|| Ok(Some(0)));
            finish(&mut app);
            assert!(resets() > before, "the cached limits were dropped");
            assert!(
                crate::clap_host::global_thread_pool_context_generation() > generation,
                "a new context generation went out"
            );
            assert!(!app.perf.rt_retry_tried, "the button is gone");
        });
    }

    #[test]
    fn the_pkexec_call_runs_off_the_gui_thread() {
        let (release_tx, release_rx) = mpsc::channel::<()>();
        let (id_tx, id_rx) = mpsc::channel();
        let job = RaiseJob::start(move || {
            id_tx.send(std::thread::current().id()).unwrap();
            // Blocks like a password dialog would.
            let _ = release_rx.recv();
            Ok(Some(0))
        });
        let runner = id_rx.recv_timeout(Duration::from_secs(10)).unwrap();
        assert_ne!(runner, std::thread::current().id());
        assert_eq!(job.poll(), None, "start returned while it still runs");
        release_tx.send(()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            if job.poll() == Some(RaiseResult::Done) {
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::sleep(Duration::from_millis(1));
        }
    }
}
