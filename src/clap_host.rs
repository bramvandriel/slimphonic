//! Hosts CLAP plugins (https://cleveraudio.org). The ABI structs live in
//! `crates/clap_abi`, transcribed from the upstream headers (v1.2.10):
//! a wrong field order there is a memory-safety bug, not a logic bug.
//!
//! Two shapes: `ClapEffect` (audio in/out + params, an effect-chain
//! slot) and `ClapInstrument` (note input, params, optional `clap.state`
//! for sample loading) — every bundled instrument is a real CLAP plugin.
//! Both can embed a native `clap.gui` (`ClapGui`, via `embedded_gui.rs`).
//! `request_callback` is honoured: the GUI's per-frame pass calls the
//! plugin's `on_main_thread` (`SlimphonicApp::service_plugin_callbacks`).

#[cfg(test)]
use crate::lock::LockIgnorePoison;
use std::ffi::{c_char, c_void, CStr, CString};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::Arc;

use crate::atomic_value::AtomicF32;
use crate::audio;
use crate::effects::{Effect, EffectControl};
use crate::param_mirror::{InFlight, ParamEvent, ParamMirror};
use crate::plugin_library::{open_library_eager, LeakedLibrary};

// Raw FFI layout: `crates/clap_abi`, shared byte-for-byte with the
// bundled Rust plugins.
use clap_abi::*;

mod effect;
mod events;
mod gui;
mod host_ext;
mod instrument;
mod library;
mod main_thread;
mod mini_curve;
mod note_events;
#[cfg(test)]
pub(crate) use main_thread::ALL_RESCANS_LOGGED;
mod params;
mod plugin_core;
// Until `ClapMainThread::load_preset_file` asks it.
#[allow(dead_code)]
mod preset_discovery;
mod restart;
mod scan;
mod sleep;

pub use effect::*;
use events::*;
use gui::*;
pub(crate) use host_ext::*;
pub use instrument::*;
#[allow(unused_imports)]
pub use library::is_loaded;
use library::*;
pub use main_thread::*;
use mini_curve::MiniCurve;
pub(crate) use mini_curve::{axis_hints, DYNAMIC_RENDER_INTERVAL};
use params::*;
pub use plugin_core::*;
use preset_discovery::PresetDiscovery;
pub use scan::*;
use sleep::AudioSleep;

#[cfg(test)]
mod adjusted_edit_tests;
#[cfg(test)]
mod concurrency_tests;
#[cfg(test)]
mod contract_tests;
#[cfg(test)]
mod effect_notes_tests;
#[cfg(test)]
mod ext_id_tests;
#[cfg(test)]
mod external_window_tests;
#[cfg(test)]
pub(crate) mod fake_plugin;
#[cfg(test)]
mod gui_scale_fallback_tests;
#[cfg(all(test, target_os = "linux"))]
mod ildaeil_tests;
#[cfg(test)]
mod lifecycle_tests;
#[cfg(test)]
mod live_host_ext_tests;
#[cfg(test)]
mod note_expression_tests;
#[cfg(test)]
mod param_cookie_tests;
#[cfg(test)]
mod port_channel_tests;
#[cfg(all(test, target_os = "linux"))]
mod posix_fd_tests;
#[cfg(test)]
mod preset_discovery_tests;
#[cfg(test)]
mod song_swing_tests;
#[cfg(test)]
mod state_dirty_tests;
#[cfg(test)]
mod stop_tests;
#[cfg(test)]
pub(crate) mod test_probe_tests;
#[cfg(test)]
mod thread_check_tests;
#[cfg(all(test, target_os = "linux"))]
mod vital_tests;

unsafe fn c_str_to_string(ptr: *const c_char) -> String {
    if ptr.is_null() {
        return String::new();
    }
    CStr::from_ptr(ptr).to_string_lossy().into_owned()
}

fn c_char_array_to_string(arr: &[c_char]) -> String {
    let bytes: Vec<u8> = arr
        .iter()
        .take_while(|&&c| c != 0)
        .map(|&c| c as u8)
        .collect();
    String::from_utf8_lossy(&bytes).into_owned()
}

/// One extension pointer on an instantiated plugin, `None` if absent.
unsafe fn query_ext<T>(
    plugin: &ClapPlugin,
    plugin_ptr: *const ClapPlugin,
    ext_id: &[u8],
) -> Option<*const T> {
    let ptr = (plugin.get_extension)(plugin_ptr, ext_id.as_ptr() as *const c_char) as *const T;
    if ptr.is_null() {
        None
    } else {
        Some(ptr)
    }
}

/// The first of `ids` the plugin answers: a stable id, then the draft ids
/// its header calls compatible (plugins built against an older SDK expose
/// only the draft).
unsafe fn query_ext_any<T>(
    plugin: &ClapPlugin,
    plugin_ptr: *const ClapPlugin,
    ids: &[&[u8]],
) -> Option<*const T> {
    ids.iter().find_map(|id| query_ext(plugin, plugin_ptr, id))
}

#[cfg(test)]
mod bundled_plugin_tests;
#[cfg(test)]
mod bundled_sleep_tests;
#[cfg(test)]
mod host_call_tests;

#[cfg(test)]
mod plugin_param_drift_tests {
    use super::*;

    fn eq_effect() -> Option<(Box<dyn Effect>, Vec<EffectControl>)> {
        let info = scan_plugins()
            .into_iter()
            .find(|p| p.name == "Slim Parametric EQ")?;
        Some(instantiate(&info, 48_000, 512).expect("hosting the bundled EQ"))
    }

    fn as_clap(effect: &mut Box<dyn Effect>) -> &mut ClapEffect {
        effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a CLAP effect")
    }

    #[test]
    fn a_plugin_side_change_is_adopted_once_and_survives_the_next_block() {
        let Some((mut effect, controls)) = eq_effect() else {
            eprintln!("skipping: Slim Parametric EQ not found");
            return;
        };
        let clap = as_clap(&mut effect);
        let before = controls[1].value.get();
        let target = if before > 1000.0 { 440.0 } else { 2000.0 };
        assert_eq!(
            clap.main_thread_mut()
                .unwrap()
                .adopt_plugin_param_value(1, 0.1, &controls[1]),
            None,
            "nothing changed yet"
        );

        clap.inject_param_value_for_test(1, target);
        let live = clap
            .main_thread_mut()
            .unwrap()
            .live_param_value(1)
            .expect("get_value");
        assert!(
            (live - target).abs() < 1.0,
            "plugin should hold {target}, reads {live}"
        );
        let adopted = clap
            .main_thread_mut()
            .unwrap()
            .adopt_plugin_param_value(1, 0.1, &controls[1])
            .expect("the change should be adopted");
        assert!((adopted - target).abs() < 1.0);
        assert!(
            (controls[1].value.get() - target).abs() < 1.0,
            "the shared control follows"
        );
        assert!(
            controls[1].is_automation_overridden(),
            "latched, like a knob edit"
        );
        assert_eq!(
            clap.main_thread_mut()
                .unwrap()
                .adopt_plugin_param_value(1, 0.1, &controls[1]),
            None,
            "adopted only once"
        );

        let mut block = vec![0.0f32; 512 * 2];
        effect.process(&mut block, 2, 48_000);
        let clap = as_clap(&mut effect);
        let after = clap.main_thread_mut().unwrap().live_param_value(1).unwrap();
        assert!(
            (after - target).abs() < 1.0,
            "the next block must not send the old value back, plugin now reads {after}"
        );
    }

    #[test]
    fn a_pending_host_write_blocks_adoption() {
        let Some((mut effect, controls)) = eq_effect() else {
            return;
        };
        let clap = as_clap(&mut effect);
        clap.inject_param_value_for_test(1, 2000.0);
        controls[1].value.set(3000.0);
        assert_eq!(
            clap.main_thread_mut()
                .unwrap()
                .adopt_plugin_param_value(1, 0.1, &controls[1]),
            None
        );
        assert_eq!(controls[1].value.get(), 3000.0);
        assert!(
            !controls[1].is_automation_overridden(),
            "a declined adoption takes its latch back"
        );
    }

    /// The steps of one block interleaved with a main-thread poll: the
    /// audio half queues a host write, the poll reads the plugin before it
    /// has processed that event (so it still reports its old value), then
    /// the block finishes. The read in that gap must not adopt the old
    /// value or latch the override; nothing on the audio side allocates.
    #[test]
    fn a_read_while_a_host_write_is_in_flight_does_not_adopt() {
        let control = EffectControl::new(
            "Gain".to_string(),
            Arc::new(AtomicF32::new(0.3)),
            0.0,
            1.0,
            0.0,
        );
        let params = ParamMirror::new(vec![control.value.clone()]);
        let mut events = EventList::with_capacity(4);
        let mut in_flight = params.in_flight();
        control.value.set(0.9); // a knob drag or an automation write

        let counts = || {
            (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count(),
            )
        };
        let before = counts();
        assert!(push_param_changes(
            &mut events,
            &[7],
            &[],
            &params,
            0,
            &mut in_flight
        ));
        let after_push = counts();
        assert_eq!(after_push, before, "queueing neither allocates nor frees");

        assert_eq!(
            adopt_plugin_param_value(|| Some(0.3), &control, &params, 0, 1e-6),
            None,
            "the plugin's pre-event value is not a change of its own"
        );
        assert_eq!(control.value.get(), 0.9);
        assert!(!control.is_automation_overridden());

        let before = counts();
        params.commit(&mut in_flight);
        assert_eq!(counts(), before, "committing neither allocates nor frees");
        assert_eq!(params.delivered(0), Some(0.9));
        assert_eq!(
            adopt_plugin_param_value(|| Some(0.9), &control, &params, 0, 1e-6),
            None,
            "processed: the plugin agrees with the host"
        );
        events.clear();
        assert!(
            !push_param_changes(&mut events, &[7], &[], &params, 0, &mut in_flight),
            "delivered once"
        );
    }

    /// The GUI reads the plugin's value, then the audio thread runs a whole
    /// block before the GUI reads `delivered`: an automation write is sent,
    /// processed and committed in between. The stale read is the plugin's
    /// old value, not a change of its own.
    #[test]
    fn a_block_committed_while_the_live_value_is_read_does_not_adopt() {
        let control = EffectControl::new(
            "Gain".to_string(),
            Arc::new(AtomicF32::new(0.3)),
            0.0,
            1.0,
            0.0,
        );
        let params = ParamMirror::new(vec![control.value.clone()]);
        let mut events = EventList::with_capacity(4);
        let mut in_flight = params.in_flight();
        let read_live_across_a_block = || {
            let live = 0.3; // the plugin's value before the block
            control.value.set(0.9); // automation
            assert!(push_param_changes(
                &mut events,
                &[7],
                &[],
                &params,
                0,
                &mut in_flight
            ));
            params.commit(&mut in_flight);
            Some(live)
        };
        assert_eq!(
            adopt_plugin_param_value(read_live_across_a_block, &control, &params, 0, 1e-6),
            None
        );
        assert_eq!(control.value.get(), 0.9, "automation's write stands");
        assert!(!control.is_automation_overridden());
    }

    /// A real plugin's own change still gets through after the commit.
    #[test]
    fn a_plugin_side_change_after_a_committed_block_is_adopted() {
        let control = EffectControl::new(
            "Gain".to_string(),
            Arc::new(AtomicF32::new(0.9)),
            0.0,
            1.0,
            0.0,
        );
        let params = ParamMirror::new(vec![control.value.clone()]);
        assert_eq!(
            adopt_plugin_param_value(|| Some(0.5), &control, &params, 0, 1e-6),
            Some(0.5)
        );
        assert_eq!(params.delivered(0), Some(0.5));
        assert!(control.is_automation_overridden());
    }

    #[test]
    fn a_param_event_the_plugin_pushes_queues_that_param() {
        let readouts = Arc::new(crate::plugin_readouts::PluginReadouts::default());
        let context = OutputContext::new(&readouts, None);
        let list = context.events();
        let mut event = ClapEventParamValue {
            header: ClapEventHeader {
                size: std::mem::size_of::<ClapEventParamValue>() as u32,
                time: 0,
                space_id: CLAP_CORE_EVENT_SPACE_ID,
                event_type: CLAP_EVENT_PARAM_VALUE,
                flags: 0,
            },
            param_id: 42,
            cookie: std::ptr::null_mut(),
            note_id: -1,
            port_index: -1,
            channel: -1,
            key: -1,
            value: 0.5,
        };
        assert!(unsafe { out_events_try_push(&list, &event.header) });
        assert_eq!(readouts.take_changed_param(), Some(42));
        assert!(!readouts.take_params_dirty(), "one param, not a full pass");

        event.header.event_type = CLAP_EVENT_NOTE_END;
        assert!(unsafe { out_events_try_push(&list, &event.header) });
        assert_eq!(
            readouts.take_changed_param(),
            None,
            "only parameter events count"
        );
        assert!(!readouts.take_params_dirty());

        let null_ctx = ClapOutputEvents {
            ctx: std::ptr::null_mut(),
            try_push: out_events_try_push,
        };
        event.header.event_type = CLAP_EVENT_PARAM_VALUE;
        assert!(unsafe { out_events_try_push(&null_ctx, &event.header) });
    }
}

#[cfg(test)]
mod request_callback_tests {
    use super::*;
    use std::sync::atomic::AtomicUsize;
    use std::sync::Mutex;

    /// What the fake plugin's `on_main_thread` saw.
    #[derive(Default)]
    struct Calls {
        count: AtomicUsize,
        threads: Mutex<Vec<std::thread::ThreadId>>,
    }

    unsafe extern "C" fn fake_on_main_thread(plugin: *const ClapPlugin) {
        let calls = &*((*plugin).plugin_data as *const Calls);
        calls.count.fetch_add(1, Ordering::Relaxed);
        calls
            .threads
            .lock_ignore_poison()
            .push(std::thread::current().id());
    }
    unsafe extern "C" fn fake_bool(_: *const ClapPlugin) -> bool {
        true
    }
    unsafe extern "C" fn fake_void(_: *const ClapPlugin) {}
    unsafe extern "C" fn fake_activate(_: *const ClapPlugin, _: f64, _: u32, _: u32) -> bool {
        true
    }
    unsafe extern "C" fn fake_process(_: *const ClapPlugin, _: *const ClapProcess) -> i32 {
        CLAP_PROCESS_CONTINUE
    }
    unsafe extern "C" fn fake_extension(_: *const ClapPlugin, _: *const c_char) -> *const c_void {
        std::ptr::null()
    }

    /// `request_callback`, `latency_changed` and `request_restart` come from
    /// `process()`, i.e. the audio thread: each only stores a flag, with no
    /// allocation or free. They take no lock by construction: `ClapHostData`
    /// holds no `egui::Context` (whose `request_repaint` locks and
    /// allocates), and the callbacks touch only atomics.
    #[test]
    fn audio_thread_host_callbacks_only_set_flags() {
        let host_data = ClapHostData::new(std::ptr::null_mut());
        let host = ClapHost {
            clap_version: CLAP_VERSION,
            host_data: &host_data as *const ClapHostData as *mut c_void,
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: clap_host_get_extension,
            request_restart: host_request_restart,
            request_process: clap_host_noop,
            request_callback: host_request_callback,
        };
        let latency = unsafe {
            &*(clap_host_get_extension(&host, c"clap.latency".as_ptr()) as *const ClapHostLatency)
        };
        let counts = || {
            (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count(),
            )
        };
        let before = counts();
        unsafe {
            (host.request_callback)(&host);
            (latency.changed)(&host);
        }
        assert_eq!(counts(), before, "no allocation or free");
        assert_eq!(
            host_data.readouts.attention_pending(),
            crate::plugin_readouts::ATTENTION_CALLBACK | crate::plugin_readouts::ATTENTION_LATENCY
        );
        assert_eq!(
            host_data.readouts.take_attention(),
            crate::plugin_readouts::ATTENTION_CALLBACK,
            "the latency bit is left for the latency refresh"
        );
        assert!(host_data
            .readouts
            .take_attention_bit(crate::plugin_readouts::ATTENTION_LATENCY));

        let before = counts();
        unsafe { (host.request_restart)(&host) };
        assert_eq!(counts(), before, "no allocation or free");
        assert!(
            host_data.readouts.attention_pending() & crate::plugin_readouts::ATTENTION_LATENCY != 0,
            "a restart request marks the latency for re-query"
        );
    }

    /// `clap.log` from the audio thread copies the message into the queue
    /// with no allocation or free (and no lock: the queue has none); the
    /// GUI's drain then sees it, tagged with the plugin's name.
    #[test]
    fn log_from_the_audio_thread_reaches_the_drain_without_allocating() {
        let queue: &'static crate::plugin_log::LogQueue =
            Box::leak(Box::new(crate::plugin_log::LogQueue::new()));
        let mut host_data = ClapHostData::new(std::ptr::null_mut());
        host_data.guard.log = queue;
        host_data.guard.name = crate::plugin_log::LogName::new("Fake Synth");
        struct DataPtr(*const ClapHostData);
        unsafe impl Send for DataPtr {}
        let ptr = DataPtr(&host_data);
        let allocations = crate::audio_role::run_as_audio_role(move || {
            let ptr = ptr;
            let host = ClapHost {
                clap_version: CLAP_VERSION,
                host_data: ptr.0 as *mut c_void,
                name: std::ptr::null(),
                vendor: std::ptr::null(),
                url: std::ptr::null(),
                version: std::ptr::null(),
                get_extension: clap_host_get_extension,
                request_restart: host_request_restart,
                request_process: clap_host_noop,
                request_callback: host_request_callback,
            };
            let log = unsafe {
                &*(clap_host_get_extension(&host, c"clap.log".as_ptr()) as *const ClapHostLog)
            };
            let long = CString::new("x".repeat(1000)).unwrap();
            let counts = || {
                (
                    alloc_counter::thread_alloc_count(),
                    alloc_counter::thread_free_count(),
                )
            };
            let before = counts();
            unsafe {
                (log.log)(&host, CLAP_LOG_ERROR, c"filter blew up".as_ptr());
                (log.log)(&host, CLAP_LOG_DEBUG, long.as_ptr());
                (log.log)(&host, CLAP_LOG_ERROR, std::ptr::null());
            }
            let after = counts();
            (before, after)
        });
        assert_eq!(allocations.0, allocations.1, "no allocation or free");

        let first = queue.pop().expect("the error arrived");
        assert_eq!(first.severity, CLAP_LOG_ERROR);
        assert_eq!(first.plugin, "Fake Synth");
        assert_eq!(first.text, "filter blew up");
        assert_eq!(
            crate::plugin_log::status_notice(&first),
            Some((
                crate::app_state::Severity::Error,
                "Fake Synth: filter blew up".to_string()
            ))
        );
        let second = queue.pop().expect("the long message arrived");
        assert!(second.text.ends_with('…') && second.text.len() < 1000);
        assert!(queue.pop().is_none(), "a null message is ignored");
    }

    /// A plugin that asks for a callback (from another thread, as a real one
    /// may from `process`) gets `on_main_thread` exactly once per request,
    /// on the thread that services it.
    #[test]
    fn each_request_gets_exactly_one_on_main_thread_call() {
        let calls = Calls::default();
        let plugin = ClapPlugin {
            desc: std::ptr::null(),
            plugin_data: &calls as *const Calls as *mut c_void,
            init: fake_bool,
            destroy: fake_void,
            activate: fake_activate,
            deactivate: fake_void,
            start_processing: fake_bool,
            stop_processing: fake_void,
            reset: fake_void,
            process: fake_process,
            get_extension: fake_extension,
            on_main_thread: fake_on_main_thread,
        };
        let host_data = ClapHostData::new(std::ptr::null_mut());
        let host = ClapHost {
            clap_version: CLAP_VERSION,
            host_data: &host_data as *const ClapHostData as *mut c_void,
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: clap_host_get_extension,
            request_restart: host_request_restart,
            request_process: clap_host_noop,
            request_callback: host_request_callback,
        };
        struct HostPtr(*const ClapHost);
        unsafe impl Send for HostPtr {}
        let request_from_another_thread = |host: HostPtr| {
            std::thread::spawn(move || {
                let host = host;
                unsafe { ((*host.0).request_callback)(host.0) }
            })
            .join()
            .unwrap()
        };
        let service =
            || unsafe { run_requested_main_thread_callback(&host_data.readouts, &plugin) };

        assert!(!service(), "nothing requested yet");
        request_from_another_thread(HostPtr(&host));
        request_from_another_thread(HostPtr(&host));
        assert!(
            service(),
            "two requests before servicing fold into one call"
        );
        assert!(!service());
        assert_eq!(calls.count.load(Ordering::Relaxed), 1);

        request_from_another_thread(HostPtr(&host));
        assert!(service());
        assert_eq!(calls.count.load(Ordering::Relaxed), 2);
        let me = std::thread::current().id();
        assert!(calls.threads.lock_ignore_poison().iter().all(|t| *t == me));
    }
}

#[cfg(test)]
mod gui_host_callback_tests {
    use super::*;

    /// `request_resize` and `closed` are `[thread-safe]`: called from
    /// another thread, they land in the atomics the main thread takes.
    #[test]
    fn thread_safe_gui_callbacks_reach_the_main_thread() {
        let host_data = ClapHostData::new(std::ptr::null_mut());
        struct DataPtr(*const ClapHostData);
        unsafe impl Send for DataPtr {}
        let ptr = DataPtr(&host_data);
        std::thread::spawn(move || {
            let ptr = ptr;
            let host = ClapHost {
                clap_version: CLAP_VERSION,
                host_data: ptr.0 as *mut c_void,
                name: std::ptr::null(),
                vendor: std::ptr::null(),
                url: std::ptr::null(),
                version: std::ptr::null(),
                get_extension: clap_host_get_extension,
                request_restart: host_request_restart,
                request_process: clap_host_noop,
                request_callback: host_request_callback,
            };
            unsafe {
                (HOST_GUI.request_resize)(&host, 640, 480);
                (HOST_GUI.request_resize)(&host, 800, 600);
                (HOST_GUI.closed)(&host, true);
                (HOST_GUI.closed)(&host, false);
            }
        })
        .join()
        .unwrap();

        let take_resize = || {
            unpack_size(
                host_data
                    .pending_resize
                    .swap(NO_PENDING_RESIZE, Ordering::AcqRel),
            )
        };
        assert_eq!(take_resize(), Some((800, 600)), "the latest request wins");
        assert_eq!(take_resize(), None, "taken once");
        assert_eq!(
            host_data.gui_closed.swap(GUI_OPEN, Ordering::AcqRel),
            GUI_DESTROYED,
            "a destroy is not downgraded by a later close"
        );
    }

    /// `clap.track-info`'s `get` fails until the GUI's first sync, then
    /// answers the track's name, color, stereo channel and kind.
    #[test]
    fn track_info_get_answers_the_synced_track() {
        use crate::plugin_gui::{PluginTrackInfo, TrackRole};
        let mut gui_state = ClapGuiHostState::new();
        let host_data = ClapHostData::new(&mut gui_state);
        let host = ClapHost {
            clap_version: CLAP_VERSION,
            host_data: &host_data as *const ClapHostData as *mut c_void,
            name: std::ptr::null(),
            vendor: std::ptr::null(),
            url: std::ptr::null(),
            version: std::ptr::null(),
            get_extension: clap_host_get_extension,
            request_restart: host_request_restart,
            request_process: clap_host_noop,
            request_callback: host_request_callback,
        };
        let ext = |id: &std::ffi::CStr| unsafe {
            clap_host_get_extension(&host, id.as_ptr()) as *const ClapHostTrackInfo
        };
        let track_info = ext(c"clap.track-info/1");
        assert_eq!(track_info, ext(c"clap.track-info.draft/1"), "draft id too");
        let get = |out: &mut ClapTrackInfo| unsafe { ((*track_info).get)(&host, out) };
        let mut out: ClapTrackInfo = unsafe { std::mem::zeroed() };
        assert!(!get(&mut out), "nothing synced yet");

        let lead = PluginTrackInfo {
            name: "Lead",
            color: Some(egui::Color32::from_rgb(200, 100, 50)),
            role: TrackRole::Track,
        };
        assert!(store_track_info(
            &mut unsafe { main_thread_state(&host, "test") }
                .expect("main thread")
                .track_info,
            &lead
        ));
        assert!(get(&mut out));
        assert_eq!(
            out.flags,
            CLAP_TRACK_INFO_HAS_TRACK_NAME
                | CLAP_TRACK_INFO_HAS_TRACK_COLOR
                | CLAP_TRACK_INFO_HAS_AUDIO_CHANNEL
        );
        assert_eq!(c_char_array_to_string(&out.name), "Lead");
        assert_eq!(
            out.color,
            ClapColor {
                alpha: 255,
                red: 200,
                green: 100,
                blue: 50
            }
        );
        assert_eq!(out.audio_channel_count, 2);
        assert_eq!(unsafe { c_str_to_string(out.audio_port_type) }, "stereo");
    }

    /// `clap.voice-info` is read once at load and cached; the plugin's
    /// `changed` makes the next read ask again. Both the Sampler and the
    /// Triadic Synth implement it; the synth's Voices param moved by the
    /// host reaches the readout through `process`, `on_main_thread` and
    /// `changed`.
    #[test]
    fn voice_info_is_read_at_load_and_again_after_changed() {
        let find = |name: &str| scan_plugins().into_iter().find(|p| p.name == name);
        let (Some(sampler), Some(synth)) = (find("Slim Sampler"), find("Slim Triadic Synth"))
        else {
            eprintln!("skipping: bundled Sampler/Triadic Synth not found");
            return;
        };
        let (mut instrument, _) = instantiate_instrument(&sampler, 48_000, 256).expect("loads");
        let main = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .and_then(|i| i.main_thread_mut())
            .expect("CLAP main-thread half");
        let at_load = main
            .voice_info()
            .expect("the Sampler implements voice-info");
        // Its Polyphony setting out of the voices it allocates.
        assert_eq!((at_load.voice_count, at_load.voice_capacity), (64, 128));
        main.voice_info = None;
        assert_eq!(
            main.voice_info(),
            None,
            "cached until the plugin says otherwise"
        );
        unsafe { (HOST_VOICE_INFO.changed)(&*main.core._host) };
        assert_eq!(main.voice_info(), Some(at_load), "re-read after changed");

        use crate::plugin_gui::NativeGui;
        let (mut instrument, controls) =
            instantiate_instrument(&synth, 48_000, 256).expect("loads");
        let synth_half = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("a CLAP instrument");
        let readouts = synth_half.readouts();
        let main = synth_half.main_thread_mut().expect("main-thread half");
        let voices = main.voice_info().expect("the synth implements voice-info");
        assert_eq!(
            (voices.voice_count, voices.voice_capacity, voices.flags),
            (8, 16, 0)
        );
        controls
            .iter()
            .find(|c| c.has_name("Voices"))
            .expect("the Voices param")
            .value
            .set(4.0);
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            ..Default::default()
        };
        let mut out = vec![0.0f32; 512];
        instrument.render(&mut out, 2, 48_000, 1.0, 1.0, &transport);
        let main = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .and_then(|i| i.main_thread_mut())
            .expect("CLAP main-thread half");
        main.service_attention(readouts.take_attention());
        assert_eq!(main.voice_info().map(|v| v.voice_count), Some(4));
    }

    /// What a fake plugin's `set_automation` received: (param id, state,
    /// color).
    type IndicationCall = (u32, u32, Option<ClapColor>);

    unsafe extern "C" fn fake_set_mapping(
        _: *const ClapPlugin,
        _: u32,
        _: bool,
        _: *const ClapColor,
        _: *const c_char,
        _: *const c_char,
    ) {
        panic!("this host never sends a mapping indication");
    }
    unsafe extern "C" fn fake_set_automation(
        plugin: *const ClapPlugin,
        id: u32,
        state: u32,
        color: *const ClapColor,
    ) {
        let calls = &*((*plugin).plugin_data as *const std::cell::RefCell<Vec<IndicationCall>>);
        calls
            .borrow_mut()
            .push((id, state, color.as_ref().copied()));
    }

    /// Only changes reach the plugin, addressed by CLAP param id, with the
    /// color when there is one; a param no longer automated gets NONE.
    #[test]
    fn automation_indications_send_only_changes() {
        unsafe extern "C" fn no_bool(_: *const ClapPlugin) -> bool {
            false
        }
        unsafe extern "C" fn no_void(_: *const ClapPlugin) {}
        unsafe extern "C" fn no_activate(_: *const ClapPlugin, _: f64, _: u32, _: u32) -> bool {
            false
        }
        unsafe extern "C" fn no_process(_: *const ClapPlugin, _: *const ClapProcess) -> i32 {
            CLAP_PROCESS_ERROR
        }
        unsafe extern "C" fn no_ext(_: *const ClapPlugin, _: *const c_char) -> *const c_void {
            std::ptr::null()
        }
        let calls = std::cell::RefCell::new(Vec::<IndicationCall>::new());
        let plugin = ClapPlugin {
            desc: std::ptr::null(),
            plugin_data: &calls as *const _ as *mut c_void,
            init: no_bool,
            destroy: no_void,
            activate: no_activate,
            deactivate: no_void,
            start_processing: no_bool,
            stop_processing: no_void,
            reset: no_void,
            process: no_process,
            get_extension: no_ext,
            on_main_thread: no_void,
        };
        let ext = ClapPluginParamIndication {
            set_mapping: fake_set_mapping,
            set_automation: fake_set_automation,
        };
        let param_ids = [100, 101, 102];
        let mut sent = std::collections::HashMap::new();
        let mut sync = |wanted: &[(usize, AutomationIndication)]| {
            let updates = indication_updates(&mut sent, wanted);
            unsafe { send_indications(&ext, &plugin, &param_ids, &updates) };
            let mut got = std::mem::take(&mut *calls.borrow_mut());
            got.sort_by_key(|c| c.0);
            got
        };
        let at = |state, color| AutomationIndication { state, color };
        let red = egui::Color32::from_rgb(255, 0, 0);
        let red_clap = ClapColor {
            alpha: 255,
            red: 255,
            green: 0,
            blue: 0,
        };

        let present = [
            (0, at(CLAP_PARAM_INDICATION_AUTOMATION_PRESENT, Some(red))),
            (2, at(CLAP_PARAM_INDICATION_AUTOMATION_PRESENT, None)),
        ];
        assert_eq!(
            sync(&present),
            vec![
                (
                    100,
                    CLAP_PARAM_INDICATION_AUTOMATION_PRESENT,
                    Some(red_clap)
                ),
                (102, CLAP_PARAM_INDICATION_AUTOMATION_PRESENT, None),
            ]
        );
        assert_eq!(sync(&present), vec![], "nothing changed, nothing sent");

        let playing = [
            (0, at(CLAP_PARAM_INDICATION_AUTOMATION_PLAYING, Some(red))),
            (2, at(CLAP_PARAM_INDICATION_AUTOMATION_OVERRIDING, None)),
        ];
        assert_eq!(
            sync(&playing),
            vec![
                (
                    100,
                    CLAP_PARAM_INDICATION_AUTOMATION_PLAYING,
                    Some(red_clap)
                ),
                (102, CLAP_PARAM_INDICATION_AUTOMATION_OVERRIDING, None),
            ]
        );
        assert_eq!(
            sync(&playing[..1]),
            vec![(102, CLAP_PARAM_INDICATION_AUTOMATION_NONE, None)],
            "an untargeted param is cleared"
        );
        assert_eq!(
            sync(&[]),
            vec![(100, CLAP_PARAM_INDICATION_AUTOMATION_NONE, None)]
        );
        assert_eq!(sync(&[]), vec![]);
        assert!(sent.is_empty());
    }

    /// The plugin is told (`changed`) only when something differs.
    #[test]
    fn track_info_changes_are_detected_once() {
        use crate::plugin_gui::{PluginTrackInfo, TrackRole};
        let mut stored = None;
        let info = |name, color, role| PluginTrackInfo { name, color, role };
        let red = Some(egui::Color32::RED);
        assert!(store_track_info(
            &mut stored,
            &info("A", red, TrackRole::Track)
        ));
        assert!(!store_track_info(
            &mut stored,
            &info("A", red, TrackRole::Track)
        ));
        assert!(store_track_info(
            &mut stored,
            &info("B", red, TrackRole::Track)
        ));
        assert!(store_track_info(
            &mut stored,
            &info("B", None, TrackRole::Track)
        ));
        assert!(store_track_info(
            &mut stored,
            &info("B", None, TrackRole::Bus)
        ));
        assert!(!store_track_info(
            &mut stored,
            &info("B", None, TrackRole::Bus)
        ));
    }

    #[test]
    fn bus_master_and_colorless_tracks_set_the_right_flags() {
        use crate::plugin_gui::{OwnedTrackInfo, TrackRole};
        let info = |role| {
            clap_track_info(&OwnedTrackInfo {
                name: "é".repeat(200), // 400 bytes: cut to fit, on a char boundary
                color: None,
                role,
            })
        };
        let bus = info(TrackRole::Bus);
        assert_eq!(bus.flags & CLAP_TRACK_INFO_HAS_TRACK_COLOR, 0);
        assert_ne!(bus.flags & CLAP_TRACK_INFO_IS_FOR_BUS, 0);
        assert_eq!(bus.flags & CLAP_TRACK_INFO_IS_FOR_MASTER, 0);
        let name = c_char_array_to_string(&bus.name);
        assert_eq!(name, "é".repeat(127), "254 bytes, NUL-terminated");
        let master = info(TrackRole::Master);
        assert_ne!(master.flags & CLAP_TRACK_INFO_IS_FOR_MASTER, 0);
        assert_eq!(master.flags & CLAP_TRACK_INFO_IS_FOR_BUS, 0);
    }

    #[test]
    fn packed_sizes_round_trip() {
        for (w, h) in [(0, 0), (1, u32::MAX), (u32::MAX, 0), (1920, 1080)] {
            assert_eq!(unpack_size(pack_size(w, h)), Some((w, h)));
        }
        assert_eq!(unpack_size(NO_PENDING_RESIZE), None);
    }
}

#[cfg(test)]
mod save_flush_tests {
    use super::*;
    use crate::effects::{EffectChain, EffectSlot};
    use crate::plugin_source::PluginSource;
    use std::sync::atomic::AtomicBool;

    fn gate() -> ClapPluginInfo {
        let file = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        plugins_in_file(&file)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the bundled Gate")
    }

    /// A Gate slot, as `EffectSlot::new` builds one for the app, and the
    /// index of its Threshold param.
    fn gate_slot() -> (Arc<EffectSlot>, usize) {
        let info = gate();
        let (effect, controls) = instantiate(&info, 48_000, 256).expect("Gate loads");
        let threshold = controls
            .iter()
            .position(|c| c.has_name("Threshold"))
            .expect("a Threshold param");
        let source = PluginSource::Clap {
            path: info.path.clone(),
            plugin_id: info.plugin_id.clone(),
        };
        let slot = EffectSlot::new("Gate".into(), source, controls, effect, None);
        (slot, threshold)
    }

    /// Threshold as a fresh Gate reads it back from `state`.
    fn threshold_in(state: &[u8], threshold: usize) -> f32 {
        let (mut effect, _) = instantiate(&gate(), 48_000, 256).expect("Gate loads");
        let clap = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a CLAP effect");
        let main = clap.main_thread_mut().expect("not taken in this test");
        assert!(main.load_state(state), "state loads");
        main.live_param_value(threshold).expect("Threshold reads")
    }

    /// Sets Threshold on the host side and saves right away, with a
    /// callback thread rendering the chain (`bypassed` or not) or with no
    /// callback at all; returns what the saved state holds.
    fn save_right_after_a_change(callback: Option<bool>) -> (f32, f32) {
        let (slot, threshold) = gate_slot();
        let control = &slot.controls[threshold];
        let wanted = control.min() + (control.max() - control.min()) * 0.25;
        assert!((control.value.get() - wanted).abs() > 1e-3, "a real change");
        let Some(bypassed) = callback else {
            control.value.set(wanted);
            let state = slot
                .save_state(None)
                .and_then(crate::plugin_source::SavedPluginState::into_clap)
                .expect("Gate has clap.state");
            return (threshold_in(&state, threshold), wanted);
        };
        slot.set_bypassed(bypassed);
        let chain = EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        let heartbeat = AtomicU64::new(0);
        let stop = AtomicBool::new(false);
        let state = std::thread::scope(|scope| {
            scope.spawn(|| {
                let mut buffer = vec![0.0f32; 256 * 2];
                let mut scratch = Vec::new();
                let transport = crate::instrument::TransportInfo {
                    tempo_bpm: 120.0,
                    time_sig_num: 4,
                    time_sig_den: 4,
                    playing: false,
                    song_pos_beats: 0.0,
                    ..Default::default()
                };
                while !stop.load(Ordering::Relaxed) {
                    chain.process(
                        &mut buffer,
                        2,
                        48_000,
                        &transport,
                        0,
                        crate::effects::InputLateness::NONE,
                        &mut scratch,
                        &mut |_, _| None,
                    );
                    heartbeat.fetch_add(1, Ordering::Relaxed);
                    std::thread::sleep(std::time::Duration::from_millis(1));
                }
            });
            while heartbeat.load(Ordering::Relaxed) < 3 {
                std::thread::yield_now();
            }
            control.value.set(wanted);
            let state = slot
                .save_state(Some(&heartbeat))
                .and_then(crate::plugin_source::SavedPluginState::into_clap);
            stop.store(true, Ordering::Relaxed);
            state
        });
        drop(chain);
        let state = state.expect("Gate has clap.state");
        (threshold_in(&state, threshold), wanted)
    }

    /// Step 5.1: a chain's slots re-activate at a new rate (the full
    /// stop/deactivate/activate/start cycle) and keep processing.
    #[test]
    fn a_chain_reactivates_its_clap_effects_at_a_new_rate() {
        let (slot, _) = gate_slot();
        let chain = EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        assert_eq!(chain.reactivate_all(44_100), 0, "no slot refused");
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
            ..Default::default()
        };
        let mut buffer = vec![0.25f32; 256 * 2];
        let mut scratch = Vec::new();
        let missed = crate::lock::as_audio_thread(|| {
            chain.process(
                &mut buffer,
                2,
                44_100,
                &transport,
                0,
                crate::effects::InputLateness::NONE,
                &mut scratch,
                &mut |_, _| None,
            )
        });
        assert_eq!(missed, 0);
        assert!(buffer.iter().all(|s| s.is_finite()));
    }

    /// With nothing pending, a save doesn't wait at all, even with a
    /// heartbeat that never moves.
    #[test]
    fn a_save_with_nothing_pending_does_not_wait() {
        let (slot, _) = gate_slot();
        let heartbeat = AtomicU64::new(0);
        let start = std::time::Instant::now();
        assert!(slot
            .with_clap_main_thread(|main| main.await_param_delivery(&heartbeat))
            .unwrap());
        assert!(start.elapsed() < std::time::Duration::from_millis(10));
    }

    /// A dirty pass reads every param once, starting where the previous
    /// frame's budget stopped; a change reported mid-pass starts one more
    /// pass after it.
    #[test]
    fn a_dirty_pass_covers_every_param_once_across_frames() {
        use crate::plugin_gui::NativeGui;
        let (mut effect, controls) = instantiate(&gate(), 48_000, 256).expect("Gate loads");
        let count = controls.len();
        let clap = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a CLAP effect");
        let readouts = clap.readouts();
        let main = clap.main_thread_mut().expect("not taken in this test");
        assert_eq!(main.next_dirty_param(), None, "nothing dirty");

        readouts.mark_params_dirty();
        let mut pass: Vec<usize> = (0..5).map(|_| main.next_dirty_param().unwrap()).collect();
        readouts.mark_params_dirty();
        pass.extend((5..count).map(|_| main.next_dirty_param().unwrap()));
        pass.sort_unstable();
        assert_eq!(pass, (0..count).collect::<Vec<_>>(), "each param once");

        let second: Vec<usize> = (0..count)
            .map(|_| main.next_dirty_param().unwrap())
            .collect();
        assert_eq!(second.len(), count, "the mid-pass change got its own pass");
        assert_eq!(main.next_dirty_param(), None, "then nothing");
    }

    #[test]
    fn a_save_right_after_a_param_change_holds_it_with_no_callback() {
        let (saved, wanted) = save_right_after_a_change(None);
        assert!((saved - wanted).abs() < 1e-3, "saved {saved}, set {wanted}");
    }

    #[test]
    fn a_save_right_after_a_param_change_holds_it_with_a_running_callback() {
        let (saved, wanted) = save_right_after_a_change(Some(false));
        assert!((saved - wanted).abs() < 1e-3, "saved {saved}, set {wanted}");
    }

    /// A bypassed slot isn't processed; the callback still delivers the
    /// change for the save (`Effect::deliver_pending_params`).
    #[test]
    fn a_save_right_after_a_param_change_holds_it_on_a_bypassed_slot() {
        let (saved, wanted) = save_right_after_a_change(Some(true));
        assert!((saved - wanted).abs() < 1e-3, "saved {saved}, set {wanted}");
    }
}

#[cfg(test)]
mod latency_refresh_tests {
    use super::*;
    use crate::effects::EffectSlot;
    use crate::plugin_source::PluginSource;

    /// The Limiter changes latency with its Lookahead param while it
    /// processes and asks for a restart (it cannot call `latency.changed`
    /// there), so the slot's atomic follows through the main-thread half,
    /// whether the change was announced or only polled. The processor is
    /// never locked.
    #[test]
    fn a_slot_latency_follows_a_plugin_that_changes_it_while_processing() {
        let file = crate::plugin_library::bundled_clap("slimphonic_limiter", "limiter.clap");
        let info = plugins_in_file(&file)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the bundled Limiter");
        let (mut effect, controls) = instantiate(&info, 48_000, 256).expect("loads");
        let lookahead = controls
            .iter()
            .position(|c| c.has_name("Lookahead"))
            .expect("a Lookahead param");
        let heavy = |effect: &mut Box<dyn Effect>, value: f32| {
            controls[lookahead].value.set(value);
            let mut block = vec![0.0f32; 256 * 2];
            effect.process(&mut block, 2, 48_000);
        };
        heavy(&mut effect, 0.0);
        let source = PluginSource::Clap {
            path: info.path.clone(),
            plugin_id: info.plugin_id.clone(),
        };
        let slot = EffectSlot::new("Limiter".into(), source, controls.clone(), effect, None);
        let low = slot.latency.load(Ordering::Relaxed);

        // Held throughout, as the audio thread would.
        let mut processor = slot.processor.lock_for_test();
        heavy(&mut processor, 10.0);
        slot.with_clap_main_thread(|main| {
            main.core
                .host_data
                .readouts
                .request_attention(crate::plugin_readouts::ATTENTION_LATENCY)
        });
        slot.refresh_latency();
        let announced = slot.latency.load(Ordering::Relaxed);
        assert!(announced > low, "an announced change is re-queried at once");

        heavy(&mut processor, 0.0);
        std::thread::sleep(LATENCY_POLL_INTERVAL);
        slot.refresh_latency();
        assert_eq!(
            slot.latency.load(Ordering::Relaxed),
            low,
            "polled after the interval"
        );
    }

    /// A plugin that changes its latency without a word (no restart, no
    /// `latency.changed`) is only noticed by the poll: the slot keeps the old
    /// number until `LATENCY_POLL_INTERVAL` has passed, an announcement
    /// re-queries at once.
    #[test]
    fn a_silent_latency_change_waits_for_the_next_poll() {
        let info = super::test_probe_tests::probe_info();
        let (effect, controls) = instantiate(&info, 48_000, 256).expect("loads");
        let silent = controls
            .iter()
            .position(|c| c.has_name("Silent Latency"))
            .expect("the probe's Silent Latency");
        let set = |effect: &mut Box<dyn Effect>, value: f32| {
            controls[silent].value.set(value);
            let mut block = vec![0.0f32; 256 * 2];
            effect.process(&mut block, 2, 48_000);
        };
        let source = PluginSource::Clap {
            path: info.path.clone(),
            plugin_id: info.plugin_id.clone(),
        };
        let slot = EffectSlot::new("Probe".into(), source, controls.clone(), effect, None);
        assert_eq!(
            slot.latency.load(Ordering::Relaxed),
            0,
            "queried at creation"
        );

        // Held throughout, as the audio thread would.
        let mut processor = slot.processor.lock_for_test();
        set(&mut processor, 300.0);
        slot.refresh_latency();
        assert_eq!(
            slot.latency.load(Ordering::Relaxed),
            0,
            "a silent change waits for the next poll"
        );
        std::thread::sleep(LATENCY_POLL_INTERVAL);
        slot.refresh_latency();
        assert_eq!(
            slot.latency.load(Ordering::Relaxed),
            300,
            "polled after the interval"
        );

        set(&mut processor, 700.0);
        slot.with_clap_main_thread(|main| {
            main.core
                .host_data
                .readouts
                .request_attention(crate::plugin_readouts::ATTENTION_LATENCY)
        });
        slot.refresh_latency();
        assert_eq!(
            slot.latency.load(Ordering::Relaxed),
            700,
            "an announced change is re-queried at once"
        );
    }
}

#[cfg(test)]
mod bench;

/// Step 4.2 for the CLAP host: an instrument's event lists are sized at
/// instantiation, so its first block (every param moved plus a chord and
/// the transport) doesn't grow them on the audio thread.
#[cfg(test)]
mod first_block_alloc_tests {
    use super::*;

    #[test]
    fn a_clap_instrument_s_first_busy_block_does_not_allocate_or_free() {
        let path =
            crate::plugin_library::bundled_clap("slimphonic_triadic_synth", "triadic_synth.clap");
        let info = plugins_in_file(&path)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("synth");
        let (mut synth, controls) =
            instantiate_instrument(&info, 48_000, 256).expect("synth loads");
        for c in &controls {
            c.value.set(c.min() + (c.max() - c.min()) * 0.37);
        }
        for note in [48, 55, 60, 64, 67, 72] {
            synth.note_on_at(note, 100, 0, 3, false);
        }
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: true,
            song_pos_beats: 0.0,
            ..Default::default()
        };
        let mut buffer = vec![0.0f32; 256 * 2];
        let counts = || {
            (
                alloc_counter::thread_alloc_count(),
                alloc_counter::thread_free_count(),
            )
        };
        let before = counts();
        synth.render(&mut buffer, 2, 48_000, 1.0, 1.0, &transport);
        assert_eq!(counts(), before, "(allocations, frees) in the first block");
    }
}

#[cfg(test)]
mod warm_up_tests {
    use super::*;

    /// The bundled Wummsgeber: stopped, its envelope free-runs by exactly
    /// the frames it processes from where `reset` puts it (beat 0), and it
    /// reports the phase and cycle length at the end of its last block.
    fn wummsgeber() -> ClapPluginInfo {
        let file = crate::plugin_library::bundled_clap("slimphonic_wummsgeber", "wummsgeber.clap");
        plugins_in_file(&file)
            .unwrap_or_default()
            .into_iter()
            .next()
            .expect("the bundled Wummsgeber")
    }

    fn clap_effect(effect: &mut dyn Effect) -> &mut ClapEffect {
        effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a CLAP effect")
    }

    /// (phase, cycle samples, warm-ups so far).
    fn observe(effect: &mut dyn Effect) -> (f32, f32, u32) {
        let core = &clap_effect(effect).core;
        let ext = core.envelope_phase_ext.expect("envelope phase");
        let mut reading = ClapEnvelopePhase::default();
        assert!(unsafe { ((*ext).get)(core.plugin_ptr, &mut reading) });
        let warm_ups = core.warm_ups.load(Ordering::Relaxed);
        (reading.phase, reading.cycle_samples, warm_ups)
    }

    fn assert_phase(actual: f32, expected: f64, what: &str) {
        let expected = expected.fract() as f32;
        assert!(
            (actual - expected).abs() < 1e-4,
            "{what}: phase {actual}, expected {expected}"
        );
    }

    /// One silent block, then `reset`, on every (re)activation, before the
    /// instance is handed out: `instantiate` returns a plugin that has
    /// processed one `max_block` block from beat 0; a reactivation runs
    /// one more at the new rate, again from beat 0; and the first real
    /// block starts from beat 0 too, so neither warm-up moved it on.
    #[test]
    fn every_activation_warms_up_once_and_resets_before_publication() {
        const BLOCK: usize = 256;
        let (mut effect, _controls) = instantiate(&wummsgeber(), 48_000, BLOCK).expect("loads");
        let (phase, cycle_48k, warm_ups) = observe(effect.as_mut());
        assert_eq!(warm_ups, 1, "one warm-up per activation");
        assert!(cycle_48k > 0.0, "a block ran before instantiate returned");
        assert_phase(phase, BLOCK as f64 / cycle_48k as f64, "after instantiate");

        assert!(effect.reactivate(44_100));
        let (phase, cycle_44k, warm_ups) = observe(effect.as_mut());
        assert_eq!(warm_ups, 2, "one more for the reactivation");
        assert!(
            (cycle_44k / cycle_48k - 44_100.0 / 48_000.0).abs() < 1e-4,
            "the warm-up ran at the new rate"
        );
        let one_block = BLOCK as f64 / cycle_44k as f64;
        assert_phase(phase, one_block, "after reactivate (reset back to 0)");

        let mut buffer = vec![0.0f32; BLOCK * 2];
        crate::lock::as_audio_thread(|| effect.process(&mut buffer, 2, 44_100));
        let (phase, _, warm_ups) = observe(effect.as_mut());
        assert_eq!(warm_ups, 2);
        assert_phase(phase, one_block, "the first real block starts at 0");
    }
}
