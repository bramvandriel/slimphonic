//! The host extensions a plugin asked for that this host doesn't offer,
//! logged once per instance and id.

use super::*;
use crate::plugin_callback_guard::OnceSet;

/// How many distinct unoffered ids one instance logs; a plugin asking
/// for more is not logged further.
const UNOFFERED_SLOTS: usize = 32;
/// How many of those may go through the shared log queue (asks made off
/// the main thread), so one plugin can't crowd out others' warnings.
const MAX_QUEUED_UNOFFERED: u32 = 4;

/// The ids a plugin asked for that this host doesn't offer. `get_extension`
/// is `[thread-safe]` and plugins call it from `process()`, so recording an
/// ask neither allocates nor locks (`OnceSet`).
pub(super) struct UnofferedAsks {
    seen: OnceSet<UNOFFERED_SLOTS>,
    queued: std::sync::atomic::AtomicU32,
}

impl UnofferedAsks {
    pub(super) fn new() -> Self {
        Self {
            seen: OnceSet::new(),
            queued: std::sync::atomic::AtomicU32::new(0),
        }
    }

    /// Records `id`; `true` the first time it is asked for (and the table
    /// had room).
    fn first_ask(&self, id: &[u8]) -> bool {
        self.seen.first(id)
    }
}

#[cfg(test)]
thread_local! {
    /// Lines `note_unoffered` noted on this thread (printed or not), for the tests.
    pub(super) static UNOFFERED_LINES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Logs, once per instance and id, that the plugin asked for a host
/// extension this host doesn't offer. On the main thread the line is
/// printed directly (with `SLIMPHONIC_PLUGIN_DEBUG=1` only); elsewhere (possibly the audio thread) it is copied
/// into the lock-free log queue at debug severity (stderr only), from a
/// stack buffer.
pub(super) unsafe fn note_unoffered(host: *const ClapHost, id: &[u8]) {
    if host.is_null() || (*host).host_data.is_null() {
        return;
    }
    let data = ClapHostData::of(host);
    if !data.unoffered.first_ask(id) {
        return;
    }
    if std::thread::current().id() == data.guard.main {
        // Noise for a user (plugins probe for many optional interfaces), as the queued
        // DEBUG lines below are.
        if crate::plugin_log::plugin_debug() {
            stderr_line(format_args!(
                "[clap] {} asked for host extension {}, not offered",
                data.guard.name.as_str(),
                String::from_utf8_lossy(id)
            ));
        }
        #[cfg(test)]
        UNOFFERED_LINES.with(|n| n.set(n.get() + 1));
        return;
    }
    if data.unoffered.queued.fetch_add(1, Ordering::Relaxed) >= MAX_QUEUED_UNOFFERED {
        return;
    }
    const PREFIX: &[u8] = b"asked for host extension ";
    const SUFFIX: &[u8] = b", not offered";
    let mut msg = [0u8; 320];
    let id = &id[..id.len().min(msg.len() - PREFIX.len() - SUFFIX.len())];
    let mut len = 0;
    for part in [PREFIX, id, SUFFIX] {
        msg[len..len + part.len()].copy_from_slice(part);
        len += part.len();
    }
    data.guard
        .log
        .push(CLAP_LOG_DEBUG, &data.guard.name, &msg[..len]);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host_for(data: *const ClapHostData) -> ClapHost {
        ClapHost {
            clap_version: CLAP_VERSION,
            host_data: data as *mut c_void,
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: clap_host_get_extension,
            request_restart: host_request_restart,
            request_process: clap_host_noop,
            request_callback: host_request_callback,
        }
    }

    fn lines() -> usize {
        UNOFFERED_LINES.with(|n| n.get())
    }

    /// A plugin asking for the same missing extension again (every frame,
    /// say) is logged once; another id gets its own line, an offered one
    /// none, and a null id is answered null.
    #[test]
    fn each_unoffered_id_is_logged_once_per_instance() {
        let data = ClapHostData::new(std::ptr::null_mut());
        let host = host_for(&data);
        let before = lines();
        unsafe {
            for _ in 0..2 {
                assert!(clap_host_get_extension(&host, c"clap.nope/1".as_ptr()).is_null());
            }
            assert_eq!(lines(), before + 1, "two asks, one line");
            assert!(!clap_host_get_extension(&host, c"clap.log".as_ptr()).is_null());
            assert_eq!(lines(), before + 1, "an offered id logs nothing");
            clap_host_get_extension(&host, c"clap.nope/2".as_ptr());
            assert_eq!(lines(), before + 2);
            assert!(clap_host_get_extension(&host, std::ptr::null()).is_null());
        }
        // A second instance logs its own asks.
        let other = ClapHostData::new(std::ptr::null_mut());
        unsafe { clap_host_get_extension(&host_for(&other), c"clap.nope/1".as_ptr()) };
        assert_eq!(lines(), before + 3);
    }

    /// Off the main thread (where `process()` may ask) an unoffered id is
    /// recorded and queued without allocating or freeing; asked twice it
    /// is queued once, and the queue carries at most
    /// `MAX_QUEUED_UNOFFERED` such lines per instance.
    #[test]
    fn an_ask_off_the_main_thread_is_queued_once_without_allocating() {
        let queue: &'static crate::plugin_log::LogQueue =
            Box::leak(Box::new(crate::plugin_log::LogQueue::new()));
        let mut data = ClapHostData::new(std::ptr::null_mut());
        data.guard.log = queue;
        data.guard.name = crate::plugin_log::LogName::new("Fake Synth");
        struct DataPtr(*const ClapHostData);
        unsafe impl Send for DataPtr {}
        let ptr = DataPtr(&data);
        let (allocations, frees) = crate::audio_role::run_as_audio_role(move || {
            let ptr = ptr;
            let host = host_for(ptr.0);
            let ids = [
                c"clap.nope/a",
                c"clap.nope/a",
                c"clap.nope/b",
                c"clap.nope/c",
                c"clap.nope/d",
                c"clap.nope/e",
            ];
            let allocs = alloc_counter::thread_alloc_count();
            let frees = alloc_counter::thread_free_count();
            for id in ids {
                unsafe { clap_host_get_extension(&host, id.as_ptr()) };
            }
            (
                alloc_counter::thread_alloc_count() - allocs,
                alloc_counter::thread_free_count() - frees,
            )
        });
        assert_eq!((allocations, frees), (0, 0), "no allocation or free");
        let mut texts = Vec::new();
        while let Some(message) = queue.pop() {
            assert_eq!(message.severity, CLAP_LOG_DEBUG, "stderr only");
            assert_eq!(message.plugin, "Fake Synth");
            texts.push(message.text);
        }
        assert_eq!(
            texts,
            ["a", "b", "c", "d"]
                .map(|x| format!("asked for host extension clap.nope/{x}, not offered")),
            "each id once, capped at {MAX_QUEUED_UNOFFERED}"
        );
    }

    /// End to end: a plugin asking twice during `init` gets one line.
    #[test]
    fn a_loaded_plugin_asking_twice_logs_one_line() {
        use super::super::fake_plugin::{FakeFactory, FakeState};
        let state = Arc::new(FakeState::default());
        *state.asks_in_init.lock_ignore_poison() = vec![c"clap.nope/x", c"clap.nope/x"];
        let before = lines();
        let core = FakeFactory::new(state).load("Fake").expect("loads");
        assert_eq!(lines(), before + 1);
        drop(core);
    }
}
