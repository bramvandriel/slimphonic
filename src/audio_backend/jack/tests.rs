use std::collections::HashMap;
use std::ffi::{c_int, c_void};

use super::api::{
    library_candidates, resolve, JACK_FAILURE, JACK_NAME_NOT_UNIQUE, JACK_NO_START_SERVER,
    JACK_USE_EXACT_NAME,
};
use super::client::{client_name, open_with, Client, ClientKind};
use super::ports::{links_to_restore, outputs_lost, playback_targets, remembered, LinkSnapshot};
use super::JackBackend;
use crate::audio_backend::AudioBackend;

extern "C" fn dummy() {}

const REQUIRED: &[&str] = &[
    "jack_client_open",
    "jack_client_close",
    "jack_activate",
    "jack_deactivate",
    "jack_get_sample_rate",
    "jack_get_buffer_size",
    "jack_set_buffer_size",
    "jack_port_register",
    "jack_port_unregister",
    "jack_port_get_buffer",
    "jack_port_name",
    "jack_port_flags",
    "jack_port_by_name",
    "jack_get_ports",
    "jack_free",
    "jack_connect",
    "jack_disconnect",
    "jack_port_get_all_connections",
    "jack_port_get_latency_range",
    "jack_set_process_callback",
    "jack_set_buffer_size_callback",
    "jack_set_sample_rate_callback",
    "jack_set_xrun_callback",
    "jack_on_shutdown",
    "jack_set_latency_callback",
    "jack_set_port_registration_callback",
    "jack_set_freewheel_callback",
    "jack_set_error_function",
    "jack_get_client_name",
];
const OPTIONAL: &[&str] = &["jack_get_cycle_times", "jack_get_version_string"];

fn table(names: &[&'static str]) -> HashMap<&'static str, *const c_void> {
    names
        .iter()
        .map(|n| (*n, dummy as extern "C" fn() as *const c_void))
        .collect()
}

#[test]
fn every_required_symbol_present_resolves() {
    let t = table(REQUIRED);
    let fns = resolve(&|n| t.get(n).copied()).expect("resolves");
    assert!(fns.get_cycle_times.is_none() && fns.get_version_string.is_none());
}

#[test]
fn a_missing_required_symbol_names_it() {
    let mut t = table(REQUIRED);
    t.remove("jack_set_xrun_callback");
    let err = resolve(&|n| t.get(n).copied()).err().expect("fails");
    assert!(err.contains("jack_set_xrun_callback"), "{err}");
}

#[test]
fn a_missing_optional_symbol_is_none() {
    let mut names = REQUIRED.to_vec();
    names.push(OPTIONAL[0]);
    let t = table(&names);
    let fns = resolve(&|n| t.get(n).copied()).expect("resolves");
    assert!(fns.get_cycle_times.is_some());
    assert!(fns.get_version_string.is_none());
}

#[test]
fn library_candidates_prefer_the_pipewire_path() {
    let c = library_candidates();
    assert!(c[0]
        .to_string_lossy()
        .contains("/pipewire-0.3/jack/libjack.so.0"));
    assert_eq!(c.last().unwrap().to_string_lossy(), "libjack.so.0");
}

#[test]
fn the_client_name_rule() {
    assert_eq!(client_name(ClientKind::App), ("Slimphonic", true));
    assert_eq!(client_name(ClientKind::Smoke), ("Slimphonic Smoke", false));
    assert_eq!(client_name(ClientKind::Probe), ("Slimphonic Probe", false));
}

#[test]
fn an_app_name_collision_retries_without_exact_naming() {
    let mut calls: Vec<c_int> = Vec::new();
    let result = open_with(ClientKind::App, &mut |_, options| {
        calls.push(options);
        if options & JACK_USE_EXACT_NAME != 0 {
            (None, JACK_FAILURE | JACK_NAME_NOT_UNIQUE)
        } else {
            (Some(7), 0)
        }
    });
    assert_eq!(result, Ok((7, true)));
    assert_eq!(
        calls,
        vec![
            JACK_NO_START_SERVER | JACK_USE_EXACT_NAME,
            JACK_NO_START_SERVER
        ]
    );
}

#[test]
fn the_servers_name_not_unique_status_is_retried_as_the_log_showed_it() {
    // jack/types.h: JackNameNotUnique is 0x04 (0x02 is JackInvalidOption). A second instance's
    // refusal arrived as exactly 0x4, with no handle and no Failure bit.
    let mut calls: Vec<c_int> = Vec::new();
    let result = open_with(ClientKind::App, &mut |_, options| {
        calls.push(options);
        if options & JACK_USE_EXACT_NAME != 0 {
            (None, 0x4)
        } else {
            (Some(9), 0)
        }
    });
    assert_eq!(result, Ok((9, true)));
    assert_eq!(calls.len(), 2);
}

#[test]
fn a_first_try_that_succeeds_is_not_retried() {
    let mut n = 0;
    let r = open_with(ClientKind::App, &mut |_, _| {
        n += 1;
        (Some(3), 0)
    });
    assert_eq!(r, Ok((3, false)));
    assert_eq!(n, 1);
}

#[test]
fn a_refused_retry_reports_the_retrys_status() {
    let r = open_with::<u8>(ClientKind::App, &mut |_, options| {
        if options & JACK_USE_EXACT_NAME != 0 {
            (None, 0x4)
        } else {
            (None, JACK_FAILURE)
        }
    });
    assert!(r.unwrap_err().contains("0x1"));
}

#[test]
fn a_probe_collision_is_not_retried_and_other_failures_err() {
    let mut n = 0;
    let r = open_with::<u8>(ClientKind::Probe, &mut |_, _| {
        n += 1;
        (None, JACK_FAILURE | JACK_NAME_NOT_UNIQUE)
    });
    assert!(r.is_err() && n == 1);
    let r = open_with::<u8>(ClientKind::App, &mut |_, _| (None, JACK_FAILURE));
    assert!(r.unwrap_err().contains("Slimphonic"));
}

#[test]
fn a_request_calls_set_buffer_size_once_and_remembers_the_force() {
    use super::stream::apply_buffer_request;
    let mut calls = Vec::new();
    let mut forced = None;
    let mut grant = |n: u32| {
        calls.push(n);
        0
    };
    assert_eq!(
        apply_buffer_request(&mut forced, Some(256), &mut grant),
        Ok(true)
    );
    assert_eq!((calls.clone(), forced), (vec![256], Some(256)));
    let mut grant = |n: u32| {
        calls.push(n);
        0
    };
    assert_eq!(
        apply_buffer_request(&mut forced, None, &mut grant),
        Ok(true)
    );
    assert_eq!(calls, vec![256], "Default asks nothing");
    assert_eq!(forced, Some(256), "the force stays until the client closes");
    let mut refuse = |_: u32| -1;
    let err = apply_buffer_request(&mut forced, Some(64), &mut refuse).unwrap_err();
    assert!(err.contains("64"), "{err}");
    assert_eq!(forced, Some(256));
}

pub(super) fn live_enabled() -> bool {
    std::env::var("SLIMPHONIC_JACK_LIVE").is_ok_and(|v| v == "1")
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn live_open_read_rate_and_quantum_close() {
    if !live_enabled() {
        return;
    }
    let client = Client::open(ClientKind::Probe).expect("opens");
    let (rate, quantum) = (client.sample_rate(), client.buffer_size());
    println!(
        "[jack live] name {:?} rate {rate} quantum {quantum} version {:?} lib {}",
        client.name(),
        client.server_version(),
        client.api().library_path
    );
    assert_eq!(rate, 48000);
    assert_ne!(quantum, 0);
}

#[test]
#[ignore = "needs a JACK server; SLIMPHONIC_JACK_LIVE=1"]
fn live_devices_lists_the_server() {
    if !live_enabled() {
        return;
    }
    let backend = JackBackend::new(ClientKind::Probe, false).expect("starts");
    let devices = backend.devices().expect("lists");
    println!(
        "[jack live] devices {devices:?} report {:?}",
        backend.report()
    );
    assert_eq!(devices.len(), 1);
    assert_eq!(devices[0].rates, vec![devices[0].preferred_rate]);
    let report = backend.report();
    assert!(report.library_path.is_some() && report.server.is_some());
}

mod process_body {
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;

    use crate::audio_backend::jack::callbacks::{
        deadline_from_cycle_times as deadline_of, deinterleave, on_buffer_size, on_freewheel,
        on_sample_rate, on_shutdown, output_latency_ns, render_cycle, CycleTiming,
    };
    use crate::audio_backend::jack::stream::{AudioSide, Shared, OUT_CHANNELS};
    use crate::audio_backend::{DuplexBlock, ExtraOutputs, FrameClock, Process, StreamEvents};
    use crate::effects::MAX_BLOCK_FRAMES;

    #[derive(Default)]
    struct Events {
        xruns: AtomicU64,
        shutdowns: AtomicU64,
        stream_errors: AtomicU64,
        resets: AtomicU64,
        reason: std::sync::Mutex<String>,
        freewheel_events: AtomicU64,
    }

    impl StreamEvents for Events {
        fn xrun(&self) {
            self.xruns.fetch_add(1, Ordering::Relaxed);
        }
        fn stream_error(&self, message: &str) {
            self.stream_errors.fetch_add(1, Ordering::Relaxed);
            let mut stored = self.reason.lock().unwrap();
            stored.clear();
            stored.push_str(message);
        }
        fn shutdown(&self, reason: &str) {
            self.shutdowns.fetch_add(1, Ordering::Relaxed);
            // Reuses the string's capacity once it is big enough, so a warm call allocates
            // nothing.
            let mut stored = self.reason.lock().unwrap();
            stored.clear();
            stored.push_str(reason);
        }
        fn reset_requested(&self, reason: &str) {
            self.resets.fetch_add(1, Ordering::Relaxed);
            let mut stored = self.reason.lock().unwrap();
            stored.clear();
            stored.push_str(reason);
        }
        fn latency_changed(&self) {}
        fn freewheel(&self, _on: bool) {
            self.freewheel_events.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// Writes the frame number into both channels.
    struct Ramp;
    impl Process for Ramp {
        fn process(&mut self, block: &mut DuplexBlock<'_>) {
            for (i, frame) in block
                .output
                .chunks_exact_mut(block.out_channels)
                .enumerate()
            {
                frame.fill((block.first_frame + i as u64) as f32);
            }
        }
    }

    struct Panics;
    impl Process for Panics {
        fn process(&mut self, _block: &mut DuplexBlock<'_>) {
            panic!("a plugin blew up");
        }
    }

    fn rig(process: Box<dyn Process>) -> (AudioSide, Shared, Arc<Events>) {
        let events = Arc::new(Events::default());
        let (tid_tx, _rx) = crate::rt_priority::tid_channel();
        let audio = AudioSide {
            process,
            interleaved: vec![0.0; MAX_BLOCK_FRAMES * OUT_CHANNELS],
            tid_sent: true,
            tid_tx,
        };
        let shared = Shared::new(Arc::new(FrameClock::default()), events.clone(), 48_000);
        (audio, shared, events)
    }

    #[test]
    fn deinterleave_round_trips_bit_for_bit() {
        let source: Vec<f32> = (0..64u32)
            .map(|i| f32::from_bits(0x3f00_0000 + i * 977))
            .collect();
        let (mut left, mut right) = (vec![0.0; 32], vec![0.0; 32]);
        deinterleave(&source, &mut left, &mut right);
        let back: Vec<f32> = left
            .iter()
            .zip(&right)
            .flat_map(|(l, r)| [*l, *r])
            .collect();
        assert_eq!(
            back.iter().map(|v| v.to_bits()).collect::<Vec<_>>(),
            source.iter().map(|v| v.to_bits()).collect::<Vec<_>>()
        );
    }

    #[test]
    fn output_latency_ns_from_frames() {
        assert_eq!(output_latency_ns(480, 48_000), 10_000_000);
        assert_eq!(output_latency_ns(0, 48_000), 0);
    }

    #[test]
    fn deadline_from_cycle_times() {
        assert_eq!(deadline_of(0, 1_234_567), Some(1_234_567_000));
        assert_eq!(deadline_of(-1, 1_234_567), None);
        assert_eq!(deadline_of(0, 0), None);
    }

    #[test]
    fn a_block_is_rendered_into_both_ports_and_stamps_the_clock() {
        let (mut audio, shared, _) = rig(Box::new(Ramp));
        let (mut left, mut right) = (vec![9.0; 4], vec![9.0; 4]);
        render_cycle(
            &mut audio,
            &shared,
            &mut left,
            &mut right,
            ExtraOutputs::empty(),
            CycleTiming::new(1, None, 0),
        );
        render_cycle(
            &mut audio,
            &shared,
            &mut left,
            &mut right,
            ExtraOutputs::empty(),
            CycleTiming::new(2, None, 0),
        );
        assert_eq!((left, right), (vec![4., 5., 6., 7.], vec![4., 5., 6., 7.]));
    }

    #[test]
    fn a_panicking_process_body_writes_silence_and_asks_for_a_rebuild() {
        let (mut audio, shared, events) = rig(Box::new(Panics));
        let (mut left, mut right) = (vec![1.0; 256], vec![1.0; 256]);
        render_cycle(
            &mut audio,
            &shared,
            &mut left,
            &mut right,
            ExtraOutputs::empty(),
            CycleTiming::new(1, None, 0),
        );
        assert!(left.iter().chain(&right).all(|v| *v == 0.0));
        assert_eq!(events.shutdowns.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn nframes_8193_counts_a_refusal_reports_it_once_and_keeps_the_heartbeat_ticking() {
        let (mut audio, shared, events) = rig(Box::new(Ramp));
        let n = MAX_BLOCK_FRAMES + 1;
        let (mut left, mut right) = (vec![1.0; n], vec![1.0; n]);
        render_cycle(
            &mut audio,
            &shared,
            &mut left,
            &mut right,
            ExtraOutputs::empty(),
            CycleTiming::new(1, None, 0),
        );
        assert!(left.iter().chain(&right).all(|v| *v == 0.0));
        assert_eq!(shared.refused_blocks.load(Ordering::Relaxed), 1);
        assert_eq!(
            shared.clock.blocks(),
            1,
            "the watchdog sees a live callback"
        );
        assert_eq!(events.shutdowns.load(Ordering::Relaxed), 0);
        assert_eq!(events.stream_errors.load(Ordering::Relaxed), 1);
        assert_eq!(
            *events.reason.lock().unwrap(),
            "JACK's buffer of 8193 frames is larger than Slimphonic supports (8192)."
        );
        render_cycle(
            &mut audio,
            &shared,
            &mut left,
            &mut right,
            ExtraOutputs::empty(),
            CycleTiming::new(1, None, 0),
        );
        assert_eq!(shared.refused_blocks.load(Ordering::Relaxed), 2);
        assert_eq!(events.stream_errors.load(Ordering::Relaxed), 1, "said once");
        // The largest block is still rendered.
        let n = MAX_BLOCK_FRAMES;
        let (mut left, mut right) = (vec![1.0; n], vec![1.0; n]);
        render_cycle(
            &mut audio,
            &shared,
            &mut left,
            &mut right,
            ExtraOutputs::empty(),
            CycleTiming::new(1, None, 0),
        );
        // The two refused cycles advanced the frame clock, so the ramp carries on from there.
        assert_eq!(left[n - 1], (2 * (MAX_BLOCK_FRAMES + 1) + n - 1) as f32);
    }

    #[test]
    fn the_buffer_size_callback_sets_observed_frames() {
        let (_, shared, _) = rig(Box::new(Ramp));
        assert_eq!(shared.observed(), None);
        on_buffer_size(&shared, 256);
        assert_eq!(shared.observed(), Some(256));
    }

    #[test]
    fn the_process_body_does_not_allocate() {
        let (mut audio, shared, _) = rig(Box::new(Ramp));
        let (mut left, mut right) = (vec![0.0; 1024], vec![0.0; 1024]);
        render_cycle(
            &mut audio,
            &shared,
            &mut left,
            &mut right,
            ExtraOutputs::empty(),
            CycleTiming::new(1, Some(5), 0),
        );
        let before = alloc_counter::thread_alloc_count();
        for _ in 0..50 {
            render_cycle(
                &mut audio,
                &shared,
                &mut left,
                &mut right,
                ExtraOutputs::empty(),
                CycleTiming::new(1, Some(5), 0),
            );
        }
        assert_eq!(alloc_counter::thread_alloc_count() - before, 0);
    }

    #[test]
    fn the_sample_rate_body_requests_one_reset_per_change() {
        let (_, shared, events) = rig(Box::new(Ramp));
        on_sample_rate(&shared, 48_000);
        on_sample_rate(&shared, 48_000);
        assert_eq!(
            events.resets.load(Ordering::Relaxed),
            0,
            "the stream's own rate"
        );
        on_sample_rate(&shared, 44_100);
        on_sample_rate(&shared, 44_100);
        assert_eq!(events.resets.load(Ordering::Relaxed), 1);
        assert_eq!(
            *events.reason.lock().unwrap(),
            "JACK changed the sample rate to 44100"
        );
        on_sample_rate(&shared, 96_000);
        assert_eq!(events.resets.load(Ordering::Relaxed), 2);
    }

    #[test]
    fn the_shutdown_body_allocates_nothing_and_stores_the_reason() {
        let (_, shared, events) = rig(Box::new(Ramp));
        // Give the sink's string room, so only the bodies themselves are measured.
        events.reason.lock().unwrap().reserve(128);
        let before = alloc_counter::thread_alloc_count();
        on_shutdown(&shared, "the JACK server shut down");
        on_sample_rate(&shared, 44_100);
        assert_eq!(alloc_counter::thread_alloc_count() - before, 0);
        assert!(shared.dead.load(Ordering::Acquire));
        assert_eq!(events.shutdowns.load(Ordering::Relaxed), 1);
        assert_eq!(
            *events.reason.lock().unwrap(),
            "JACK changed the sample rate to 44100"
        );
        on_shutdown(&shared, "the JACK server shut down");
        assert_eq!(*events.reason.lock().unwrap(), "the JACK server shut down");
    }

    #[test]
    fn freewheel_sets_and_clears_the_flag() {
        let (_, shared, events) = rig(Box::new(Ramp));
        on_freewheel(&shared, true);
        assert!(shared.freewheeling.load(Ordering::Relaxed));
        on_freewheel(&shared, false);
        assert!(!shared.freewheeling.load(Ordering::Relaxed));
        assert_eq!(events.freewheel_events.load(Ordering::Relaxed), 2);
    }
}

fn name(s: &str) -> Vec<u8> {
    s.as_bytes().to_vec()
}

#[test]
fn playback_targets_prefer_system_names() {
    let listed = [(name("Card:playback_FL"), 0x05)];
    let both = |n: &str| n == "system:playback_1" || n == "system:playback_2";
    assert_eq!(
        playback_targets(&both, &listed),
        vec![name("system:playback_1"), name("system:playback_2")]
    );
}

#[test]
fn playback_targets_fall_back_to_physical_non_monitor_inputs() {
    let none = |_: &str| false;
    let listed = [
        (name("Card:monitor_FL"), 0x02 | 0x04),
        (name("Other:capture_1"), 0x02),
        (name("Card:playback_FL"), 0x01 | 0x04),
        (name("Card:playback_FR"), 0x01 | 0x04),
        (name("Card:playback_RL"), 0x01 | 0x04),
    ];
    assert_eq!(
        playback_targets(&none, &listed),
        vec![name("Card:playback_FL"), name("Card:playback_FR")]
    );
}

fn defaults() -> [Vec<u8>; 2] {
    [name("system:playback_1"), name("system:playback_2")]
}

fn default_links() -> Vec<(usize, Vec<u8>)> {
    vec![
        (0, name("system:playback_1")),
        (1, name("system:playback_2")),
    ]
}

#[test]
fn a_user_routing_snapshot_is_restored_as_is() {
    let user = LinkSnapshot(vec![(0, name("Carla:in_1")), (1, name("Carla:in_2"))]);
    let plan = links_to_restore(Some(&user), &defaults(), &|_| true);
    assert_eq!(plan.links, user.0);
    assert!(plan.gone.is_empty());
}

#[test]
fn an_empty_snapshot_restores_the_default_links_not_silence() {
    let plan = links_to_restore(Some(&LinkSnapshot::default()), &defaults(), &|_| true);
    assert_eq!(plan.links, default_links());
}

#[test]
fn no_snapshot_means_the_default_links() {
    assert_eq!(
        links_to_restore(None, &defaults(), &|_| true).links,
        default_links()
    );
}

#[test]
fn a_snapshot_keeps_its_present_targets_and_names_the_gone_ones() {
    let user = LinkSnapshot(vec![(0, name("Carla:in_1")), (1, name("Unplugged:in_2"))]);
    let plan = links_to_restore(Some(&user), &defaults(), &|t| t != b"Unplugged:in_2");
    assert_eq!(plan.links, vec![(0, name("Carla:in_1"))]);
    assert_eq!(plan.gone, vec![name("Unplugged:in_2")]);
}

#[test]
fn a_snapshot_whose_targets_all_left_falls_back_to_the_defaults() {
    let user = LinkSnapshot(vec![(0, name("Unplugged:in_1"))]);
    let plan = links_to_restore(Some(&user), &defaults(), &|t| t.starts_with(b"system:"));
    assert_eq!(plan.links, default_links());
    assert_eq!(plan.gone, vec![name("Unplugged:in_1")]);
}

#[test]
fn with_no_target_present_nothing_is_planned() {
    let plan = links_to_restore(None, &defaults(), &|_| false);
    assert!(plan.links.is_empty());
    assert_eq!(plan.gone, defaults().to_vec());
}

#[test]
fn lost_links_are_never_remembered_over_a_routing() {
    let user = LinkSnapshot(vec![(0, name("Carla:in_1"))]);
    assert_eq!(
        remembered(Some(user.clone()), LinkSnapshot::default()),
        Some(user.clone())
    );
    assert_eq!(remembered(None, LinkSnapshot::default()), None);
    let new = LinkSnapshot(vec![(1, name("Other:in"))]);
    assert_eq!(remembered(Some(user), new.clone()), Some(new));
}

#[test]
fn the_outputs_are_lost_only_when_no_port_has_a_link() {
    assert!(outputs_lost(&[0, 0]));
    assert!(!outputs_lost(&[1, 0]), "a mono routing is the user's");
    assert!(!outputs_lost(&[0, 2]));
    assert!(!outputs_lost(&[1, 1]));
}

mod inputs {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ffi::{c_char, c_int, c_ulong, c_void, CStr};
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::sync::Arc;
    use std::time::Duration;

    use super::{name, REQUIRED};
    use crate::audio_backend::jack::api::{
        resolve, JackApi, JackClient, JackPort, PORT_IS_INPUT, PORT_IS_OUTPUT, PORT_IS_PHYSICAL,
    };
    use crate::audio_backend::jack::input::{
        connect_feed_ports, feed_cycle, group_sources, register_feed_ports, resolve_pick,
        sources_of, DeviceFeed, JackInputs,
    };
    use crate::audio_input::{CaptureDevice, InputChannels, InputPick};

    const OUT: c_ulong = PORT_IS_OUTPUT | PORT_IS_PHYSICAL;

    #[test]
    fn sources_are_grouped_by_client_in_port_order() {
        let listed = [
            (name("Mic:capture_FL"), OUT),
            (name("Interface:capture_1"), OUT),
            (name("Mic:capture_FR"), OUT),
            (name("Interface:capture_2"), OUT),
            (name("Interface:playback_1"), PORT_IS_INPUT),
            (name("Interface:capture_3"), OUT),
            (name("NoColon"), PORT_IS_OUTPUT),
        ];
        let groups = group_sources(&listed);
        let summary: Vec<(String, Vec<String>)> = groups
            .iter()
            .map(|g| {
                (
                    String::from_utf8_lossy(&g.client).into_owned(),
                    g.ports
                        .iter()
                        .map(|p| String::from_utf8_lossy(p).into_owned())
                        .collect(),
                )
            })
            .collect();
        assert_eq!(
            summary,
            vec![
                (
                    "Mic".into(),
                    vec!["Mic:capture_FL".into(), "Mic:capture_FR".into()]
                ),
                (
                    "Interface".into(),
                    vec![
                        "Interface:capture_1".into(),
                        "Interface:capture_2".into(),
                        "Interface:capture_3".into()
                    ]
                ),
                ("NoColon".into(), vec!["NoColon".into()]),
            ]
        );
        let sources = sources_of(&groups, None);
        assert_eq!(sources[0].id, "Mic:capture_FL");
        assert_eq!(sources[0].display_name, "Mic");
        assert_eq!((sources[0].channels, sources[1].channels), (2, 3));
        assert!(sources.iter().all(|s| s.product_name.is_none()));
    }

    #[test]
    fn a_non_utf8_port_is_listed_but_not_bindable() {
        let mut bad = b"Odd \xff device:capture_1".to_vec();
        bad.shrink_to_fit();
        let groups = group_sources(&[(bad, OUT), (name("Mic:capture_1"), OUT)]);
        let sources = sources_of(&groups, None);
        assert_eq!(sources.len(), 2, "listed");
        assert!(sources[0].display_name.contains('\u{fffd}'));
        let pick = |s: &crate::audio_input::InputSource| InputPick {
            source_id: s.id.clone(),
            source_channels: s.channels,
            channels: InputChannels::Mono(0),
        };
        let err = resolve_pick(&groups, &pick(&sources[0])).unwrap_err();
        assert!(err.contains("not valid UTF-8"), "{err}");
        assert_eq!(
            resolve_pick(&groups, &pick(&sources[1])),
            Ok(vec![name("Mic:capture_1")])
        );
        let gone = InputPick {
            source_id: "Gone:capture_1".into(),
            source_channels: 1,
            channels: InputChannels::Mono(0),
        };
        assert!(resolve_pick(&groups, &gone)
            .unwrap_err()
            .contains("no longer"));
    }

    /// A feed of `channels` fake ports on a device on the output's clock, and a tap on it.
    fn feed_of(channels: usize) -> (Arc<DeviceFeed>, Arc<dyn crate::audio_input::InputCapture>) {
        let (device, producer) = CaptureDevice::new_on_output_clock(48_000, channels, 1024, 0);
        let tap = device.test_tap(InputChannels::Mono(0), 1 << 16);
        let sources = (0..channels)
            .map(|c| name(&format!("Mic:capture_{c}")))
            .collect();
        let feed = DeviceFeed::new(producer, sources, (0..channels as u32).collect());
        let ports = (1..=channels).map(|p| p as JackPort).collect();
        (Arc::new(feed.with_ports(ports)), tap)
    }

    /// Port `p` (1-based) carries `base + p * 0.001 + frame`: the buffers of one cycle.
    fn buffers(channels: usize, frames: usize, base: f32) -> Vec<Vec<f32>> {
        (1..=channels)
            .map(|p| {
                (0..frames)
                    .map(|k| base + p as f32 * 0.001 + k as f32)
                    .collect()
            })
            .collect()
    }

    #[test]
    fn the_feed_body_does_not_allocate() {
        let (feed, tap) = feed_of(4);
        let feeds = [feed];
        let data = buffers(4, 1024, 0.0);
        let buffer_of = |p: JackPort| data[p as usize - 1].as_ptr();
        let missed = AtomicU64::new(0);
        let count = || {
            missed.fetch_add(1, Ordering::Relaxed);
        };
        tap.begin_take(0);
        // Warm: the first call may size lazily-touched structures.
        feed_cycle(&feeds, 1024, 0, &buffer_of, &count);
        let before = alloc_counter::thread_alloc_count();
        for cycle in 1..50u64 {
            // Quanta of 1024 and 128 alternate.
            let n = if cycle % 2 == 0 { 1024 } else { 128 };
            feed_cycle(&feeds, n, cycle * 1024, &buffer_of, &count);
        }
        assert_eq!(alloc_counter::thread_alloc_count() - before, 0);
        assert_eq!(missed.load(Ordering::Relaxed), 0);
    }

    #[test]
    fn a_missed_try_lock_counts_and_the_next_cycle_fills_silence() {
        let (feed, tap) = feed_of(1);
        let feeds = [feed.clone()];
        let n = 256usize;
        let data = [vec![0.5f32; n]];
        let buffer_of = |p: JackPort| data[p as usize - 1].as_ptr();
        let missed = AtomicU64::new(0);
        let count = || {
            missed.fetch_add(1, Ordering::Relaxed);
        };
        tap.begin_take(0);
        feed_cycle(&feeds, n, 0, &buffer_of, &count);
        {
            let _busy = feed.body.lock().unwrap();
            feed_cycle(&feeds, n, n as u64, &buffer_of, &count);
        }
        assert_eq!(missed.load(Ordering::Relaxed), 1);
        assert_eq!(tap.clock().frames_captured, n as u64, "nothing was fed");
        feed_cycle(&feeds, n, 2 * n as u64, &buffer_of, &count);
        assert_eq!(tap.clock().frames_captured, 3 * n as u64);
        tap.end_take(3 * n as u64);
        feed_cycle(&feeds, n, 3 * n as u64, &buffer_of, &count);
        let mut take = Vec::new();
        let mut chunk = vec![0.0; 4096];
        for _ in 0..50 {
            let got = tap.pop_take(&mut chunk);
            take.extend_from_slice(&chunk[..got]);
            if tap.take_complete() && got == 0 {
                break;
            }
        }
        assert_eq!(take.len(), 3 * n);
        assert!(take[..n].iter().all(|v| *v == 0.5), "the first cycle");
        assert!(
            take[n..2 * n].iter().all(|v| *v == 0.0),
            "the missed cycle is silence"
        );
        assert!(take[2 * n..].iter().all(|v| *v == 0.5), "the next cycle");
    }

    thread_local! {
        static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn log(entry: String) {
        CALLS.with(|c| c.borrow_mut().push(entry));
    }

    unsafe extern "C" fn fake_register(
        _client: JackClient,
        name: *const c_char,
        _kind: *const c_char,
        _flags: c_ulong,
        _size: c_ulong,
    ) -> JackPort {
        let name = CStr::from_ptr(name).to_string_lossy().into_owned();
        log(format!("register {name}"));
        0x1000 as JackPort
    }
    unsafe extern "C" fn fake_unregister(_client: JackClient, _port: JackPort) -> c_int {
        log("unregister".into());
        0
    }
    unsafe extern "C" fn fake_connect(
        _client: JackClient,
        from: *const c_char,
        _to: *const c_char,
    ) -> c_int {
        log(format!(
            "connect {}",
            CStr::from_ptr(from).to_string_lossy()
        ));
        0
    }
    unsafe extern "C" fn fake_port_name(_port: JackPort) -> *const c_char {
        c"fake:in".as_ptr()
    }

    fn fake_api() -> &'static JackApi {
        let mut t: HashMap<&str, *const c_void> = super::table(REQUIRED);
        t.insert("jack_port_register", fake_register as *const c_void);
        t.insert("jack_port_unregister", fake_unregister as *const c_void);
        t.insert("jack_connect", fake_connect as *const c_void);
        t.insert("jack_port_name", fake_port_name as *const c_void);
        let fns = resolve(&|n| t.get(n).copied()).expect("resolves");
        Box::leak(Box::new(JackApi {
            fns,
            library_path: String::new(),
        }))
    }

    fn take_log() -> Vec<String> {
        CALLS.with(|c| std::mem::take(&mut *c.borrow_mut()))
    }

    #[test]
    fn feeds_survive_a_rebuild_with_their_ports_registered_and_linked_again() {
        take_log();
        let api = fake_api();
        let inputs = JackInputs::new();
        let (device, producer) = CaptureDevice::new_on_output_clock(48_000, 2, 1024, 0);
        drop(device);
        let feed = Arc::new(DeviceFeed::new(
            producer,
            vec![name("Mic:capture_FL"), name("Mic:capture_FR")],
            vec![7, 8],
        ));
        inputs.feeds.edit(|feeds| feeds.push(feed.clone()));
        let first = 0x10 as JackClient;
        inputs.attach(api, first, 48_000);
        inputs.connect_all();
        let expected = vec![
            "register in_7",
            "register in_8",
            "connect Mic:capture_FL",
            "connect Mic:capture_FR",
        ];
        assert_eq!(take_log(), expected);
        // The stream goes (its ports die with its client), a new one attaches.
        inputs.detach(first, false);
        assert!(
            take_log().is_empty(),
            "nothing is unregistered on a dead client"
        );
        let second = 0x20 as JackClient;
        inputs.attach(api, second, 48_000);
        inputs.connect_all();
        assert_eq!(
            take_log(),
            expected,
            "the same names, linked to the same sources"
        );
        // A detach from a stream that is not the attached one changes nothing.
        inputs.detach(first, false);
        inputs.connect_all();
        assert_eq!(take_log().len(), 2);
        // The same code serves an open on a running stream.
        register_feed_ports(api, second, &feed).unwrap();
        connect_feed_ports(api, second, &feed, Duration::from_millis(1)).unwrap();
        assert_eq!(take_log(), expected);
    }

    /// Two feeds with taps: one on `Mic`, one on `Line`, attached to a fake client.
    fn two_attached_feeds() -> (
        Arc<JackInputs>,
        [Arc<dyn crate::audio_input::InputCapture>; 2],
    ) {
        let inputs = JackInputs::new();
        let mut taps = Vec::new();
        for (client, number) in [("Mic", 1u32), ("Line", 2)] {
            let (device, producer) = CaptureDevice::new_on_output_clock(48_000, 1, 1024, 0);
            taps.push(device.test_tap(InputChannels::Mono(0), 1 << 12));
            let feed = DeviceFeed::new(
                producer,
                vec![name(&format!("{client}:capture_1"))],
                vec![number],
            );
            inputs.feeds.edit(|feeds| feeds.push(Arc::new(feed)));
        }
        inputs.attach(fake_api(), 0x10 as JackClient, 48_000);
        let [a, b]: [_; 2] = taps.try_into().ok().expect("two taps");
        (inputs, [a, b])
    }

    #[test]
    fn a_rebuild_leaves_feeds_alive_and_capture_resumes() {
        take_log();
        let (inputs, taps) = two_attached_feeds();
        take_log();
        // A plain rebuild: the old stream goes, a new one attaches.
        inputs.detach(0x10 as JackClient, false);
        inputs.attach(fake_api(), 0x20 as JackClient, 48_000);
        inputs.connect_all();
        let log = take_log();
        assert!(log.contains(&"register in_1".to_string()), "{log:?}");
        assert!(log.contains(&"register in_2".to_string()), "{log:?}");
        assert!(taps.iter().all(|t| t.is_alive()), "no device died");
    }

    #[test]
    fn the_servers_shutdown_marks_every_feed_dead() {
        let (inputs, taps) = two_attached_feeds();
        inputs.detach(0x10 as JackClient, true);
        assert!(taps.iter().all(|t| !t.is_alive()));
    }

    #[test]
    fn a_source_port_removal_marks_its_feed_dead() {
        let (inputs, taps) = two_attached_feeds();
        let listed = [(name("Mic:capture_1"), OUT), (name("Line:capture_1"), OUT)];
        inputs.retire_missing(&group_sources(&listed));
        assert!(taps.iter().all(|t| t.is_alive()), "both ports are there");
        // The Line interface is unplugged.
        inputs.retire_missing(&group_sources(&listed[..1]));
        assert!(taps[0].is_alive());
        assert!(!taps[1].is_alive(), "its take ends with the frames it has");
    }

    #[test]
    fn dropping_the_input_backend_marks_every_feed_dead() {
        let (inputs, taps) = two_attached_feeds();
        let backend = crate::audio_backend::jack::input::JackInputBackend::new(inputs);
        assert!(taps.iter().all(|t| t.is_alive()));
        drop(backend);
        assert!(taps.iter().all(|t| !t.is_alive()));
    }

    #[test]
    fn the_own_jack_client_is_an_internal_output() {
        use crate::audio_input::InputSourceKind;
        let listed = [
            (name("Mic:capture_1"), OUT),
            (name("Slimphonic:out_1"), PORT_IS_OUTPUT),
        ];
        let sources = sources_of(&group_sources(&listed), Some(b"Slimphonic"));
        assert_eq!(sources[0].kind, InputSourceKind::Interface);
        assert_eq!(sources[1].kind, InputSourceKind::DesktopMonitor);
    }

    #[test]
    fn own_output_ports_carry_the_feedback_flag() {
        let listed = [
            (name("Mic:capture_1"), OUT),
            (name("Slimphonic:out_1"), PORT_IS_OUTPUT),
            (name("Slimphonic:out_2"), PORT_IS_OUTPUT),
        ];
        let sources = sources_of(&group_sources(&listed), Some(b"Slimphonic"));
        assert!(!sources[0].monitors_default_output);
        assert!(sources[1].monitors_default_output);
        assert!(crate::audio_input::feedback_risk_message(&sources[1]).is_some());
        let unflagged = sources_of(&group_sources(&listed), None);
        assert!(unflagged.iter().all(|s| !s.monitors_default_output));
    }
}

/// A stream over a fake function table: the buffer requests and link attempts it makes.
mod stream_on_fake_server {
    use std::cell::{Cell, RefCell};
    use std::collections::HashMap;
    use std::ffi::{c_char, c_int, c_ulong, c_void};
    use std::sync::{Arc, Mutex};
    use std::time::{Duration, Instant};

    use super::{table, REQUIRED};
    use crate::audio_backend::jack::api::{resolve, JackApi, JackClient, JackPort};
    use crate::audio_backend::jack::client::Client;
    use crate::audio_backend::jack::input::JackInputs;
    use crate::audio_backend::jack::output::JackOutputs;
    use crate::audio_backend::jack::ports::LinkSnapshot;
    use crate::audio_backend::jack::stream::{DynamicPorts, JackStream, ProcessState, Shared};
    use crate::audio_backend::worker_context::{WorkerContext, WorkerContextKind};
    use crate::audio_backend::{
        AudioStream, DuplexBlock, FrameClock, OutputLinks, Process, Relink, StreamEvents,
        StreamFormat,
    };

    thread_local! {
        static BUFFER_CALLS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
        static CONNECTS: Cell<u32> = const { Cell::new(0) };
        /// `system:playback_1/2` resolve by name (a playback device is there).
        static DEVICE_PRESENT: Cell<bool> = const { Cell::new(false) };
        /// `jack_connect` succeeds (and links); otherwise it refuses.
        static CONNECT_OK: Cell<bool> = const { Cell::new(false) };
        /// Our ports hold a link to `system:playback_1`.
        static LINKED: Cell<bool> = const { Cell::new(false) };
    }

    unsafe extern "C" fn fake_set_buffer_size(_client: JackClient, frames: u32) -> c_int {
        BUFFER_CALLS.with(|c| c.borrow_mut().push(frames));
        0
    }
    unsafe extern "C" fn fake_connect(
        _client: JackClient,
        _from: *const c_char,
        _to: *const c_char,
    ) -> c_int {
        CONNECTS.with(|c| c.set(c.get() + 1));
        if CONNECT_OK.with(Cell::get) {
            LINKED.with(|l| l.set(true));
            return 0;
        }
        1
    }
    unsafe extern "C" fn fake_activate(_client: JackClient) -> c_int {
        0
    }
    /// `system:playback_1` while `LINKED`, else no link. Leaked: a few bytes per test call.
    unsafe extern "C" fn fake_get_all_connections(
        _client: JackClient,
        _port: JackPort,
    ) -> *mut *const c_char {
        if !LINKED.with(Cell::get) {
            return std::ptr::null_mut();
        }
        let list = vec![c"system:playback_1".as_ptr(), std::ptr::null()];
        Box::leak(list.into_boxed_slice()).as_mut_ptr()
    }
    unsafe extern "C" fn fake_port_name(_port: JackPort) -> *const c_char {
        c"Slimphonic:out_1".as_ptr()
    }
    /// Only `system:playback_*`, and only while `DEVICE_PRESENT`.
    unsafe extern "C" fn fake_port_by_name(_client: JackClient, name: *const c_char) -> JackPort {
        let name = unsafe { std::ffi::CStr::from_ptr(name) }.to_bytes();
        match DEVICE_PRESENT.with(Cell::get) && name.starts_with(b"system:playback_") {
            true => 0x2000 as JackPort,
            false => std::ptr::null_mut(),
        }
    }
    /// The server lists no input port at all.
    unsafe extern "C" fn fake_get_ports(
        _client: JackClient,
        _pattern: *const c_char,
        _kind: *const c_char,
        _flags: c_ulong,
    ) -> *mut *const c_char {
        std::ptr::null_mut()
    }
    unsafe extern "C" fn fake_free(_ptr: *mut c_void) {}

    struct Silent;
    impl Process for Silent {
        fn process(&mut self, _block: &mut DuplexBlock<'_>) {}
    }
    struct Quiet;
    impl StreamEvents for Quiet {
        fn xrun(&self) {}
        fn stream_error(&self, _message: &str) {}
        fn shutdown(&self, _reason: &str) {}
        fn reset_requested(&self, _reason: &str) {}
        fn latency_changed(&self) {}
        fn freewheel(&self, _on: bool) {}
    }

    fn stream(snapshot: Option<LinkSnapshot>) -> JackStream {
        stream_and_memory(snapshot).0
    }

    /// A fresh fake server: no device, refused links, nothing linked.
    fn reset_server() {
        CONNECTS.with(|c| c.set(0));
        DEVICE_PRESENT.with(|c| c.set(false));
        CONNECT_OK.with(|c| c.set(false));
        LINKED.with(|c| c.set(false));
    }

    /// The stream and the backend's link memory it reads and writes.
    #[allow(clippy::type_complexity)]
    fn stream_and_memory(
        snapshot: Option<LinkSnapshot>,
    ) -> (JackStream, Arc<Mutex<Option<LinkSnapshot>>>) {
        let mut t: HashMap<&str, *const c_void> = table(REQUIRED);
        t.insert(
            "jack_set_buffer_size",
            fake_set_buffer_size as *const c_void,
        );
        t.insert("jack_connect", fake_connect as *const c_void);
        t.insert("jack_port_name", fake_port_name as *const c_void);
        t.insert("jack_port_by_name", fake_port_by_name as *const c_void);
        t.insert("jack_get_ports", fake_get_ports as *const c_void);
        t.insert("jack_free", fake_free as *const c_void);
        t.insert("jack_activate", fake_activate as *const c_void);
        t.insert("jack_deactivate", fake_activate as *const c_void);
        t.insert(
            "jack_port_get_all_connections",
            fake_get_all_connections as *const c_void,
        );
        let fns = resolve(&|n| t.get(n).copied()).expect("resolves");
        let api: &'static JackApi = Box::leak(Box::new(JackApi {
            fns,
            library_path: String::new(),
        }));
        let handle = 0x10 as JackClient;
        let (tid_tx, _rx) = crate::rt_priority::tid_channel();
        let state = Box::new(ProcessState::new(
            Shared::new(Arc::new(FrameClock::default()), Arc::new(Quiet), 48_000),
            Box::new(Silent),
            tid_tx,
            api,
            handle,
            [0x1000 as JackPort, 0x1001 as JackPort],
            DynamicPorts {
                inputs: JackInputs::new(),
                outputs: JackOutputs::new(),
            },
        ));
        let memory = Arc::new(Mutex::new(snapshot));
        let stream = JackStream::new(
            StreamFormat {
                sample_rate: 48_000,
                out_channels: 2,
                rates: vec![48_000],
                rate_fixed_by_server: true,
            },
            WorkerContext::new(1, WorkerContextKind::Test),
            Client::from_parts(api, handle),
            state,
            true,
            memory.clone(),
        );
        (stream, memory)
    }

    /// A started stream linked to the default device.
    fn linked_stream() -> (JackStream, Arc<Mutex<Option<LinkSnapshot>>>) {
        reset_server();
        DEVICE_PRESENT.with(|c| c.set(true));
        CONNECT_OK.with(|c| c.set(true));
        let (mut stream, memory) = stream_and_memory(None);
        stream.start().unwrap();
        assert_eq!(stream.output_links(), OutputLinks::Linked);
        (stream, memory)
    }

    #[test]
    fn a_stream_whose_links_were_dropped_reports_its_outputs_lost() {
        let (stream, _memory) = linked_stream();
        LINKED.with(|l| l.set(false));
        assert_eq!(stream.output_links(), OutputLinks::Lost);
    }

    #[test]
    fn an_unstarted_stream_has_no_links_to_check_or_make() {
        reset_server();
        let stream = stream(None);
        assert_eq!(stream.output_links(), OutputLinks::Unchecked);
        assert_eq!(stream.relink_outputs(Duration::ZERO), Relink::Unsupported);
    }

    #[test]
    fn a_relink_with_no_wait_makes_one_attempt_per_port_and_returns_at_once() {
        let (stream, _memory) = linked_stream();
        LINKED.with(|l| l.set(false));
        CONNECT_OK.with(|c| c.set(false));
        CONNECTS.with(|c| c.set(0));
        let started = Instant::now();
        let answer = stream.relink_outputs(Duration::ZERO);
        assert!(matches!(answer, Relink::NotLinked { .. }), "{answer:?}");
        assert_eq!(CONNECTS.with(Cell::get), 2, "one attempt per port");
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "{:?}",
            started.elapsed()
        );
        CONNECT_OK.with(|c| c.set(true));
        assert_eq!(
            stream.relink_outputs(Duration::ZERO),
            Relink::Linked {
                to: "system".to_string()
            }
        );
        assert_eq!(stream.output_links(), OutputLinks::Linked);
    }

    #[test]
    fn with_no_playback_device_a_relink_says_none_was_found() {
        let (stream, _memory) = linked_stream();
        LINKED.with(|l| l.set(false));
        DEVICE_PRESENT.with(|c| c.set(false));
        CONNECTS.with(|c| c.set(0));
        assert_eq!(
            stream.relink_outputs(Duration::ZERO),
            Relink::NotLinked {
                why: "no playback device found".to_string()
            }
        );
        assert_eq!(CONNECTS.with(Cell::get), 0);
    }

    #[test]
    fn a_stream_stopped_after_its_links_were_lost_remembers_no_silence() {
        let (mut stream, memory) = linked_stream();
        LINKED.with(|l| l.set(false));
        stream.stop().unwrap();
        assert_eq!(
            *memory.lock().unwrap(),
            None,
            "the next stream links the defaults"
        );
        let user = LinkSnapshot(vec![(0, b"Carla:in_1".to_vec())]);
        *memory.lock().unwrap() = Some(user.clone());
        stream.start().unwrap();
        LINKED.with(|l| l.set(false));
        stream.stop().unwrap();
        assert_eq!(
            *memory.lock().unwrap(),
            Some(user),
            "the user's routing is kept"
        );
    }

    #[test]
    fn a_vanished_link_target_is_skipped_without_retries() {
        reset_server();
        let gone = LinkSnapshot(vec![(0, b"Unplugged:playback_1".to_vec())]);
        let stream = stream(Some(gone));
        let started = Instant::now();
        stream.connect_links();
        assert_eq!(CONNECTS.with(Cell::get), 0, "no connect attempt");
        assert!(
            started.elapsed() < Duration::from_millis(100),
            "{:?}",
            started.elapsed()
        );
    }

    #[test]
    fn a_rebuild_reapplies_the_requested_buffer() {
        BUFFER_CALLS.with(|c| c.borrow_mut().clear());
        let mut stream = stream(None);
        stream.reapply_buffer(None).unwrap();
        assert!(
            BUFFER_CALLS.with(|c| c.borrow().is_empty()),
            "None asks nothing"
        );
        assert!(!stream.buffer_force_active());
        stream.reapply_buffer(Some(256)).unwrap();
        assert_eq!(BUFFER_CALLS.with(|c| c.borrow().clone()), vec![256]);
        assert!(stream.buffer_force_active());
    }
}

mod extra_outputs {
    use std::cell::RefCell;
    use std::collections::HashMap;
    use std::ffi::{c_char, c_int, c_ulong, c_void, CStr};
    use std::sync::Arc;

    use super::{name, resolve, table, REQUIRED};
    use crate::audio_backend::jack::api::{JackApi, JackClient, JackPort};
    use crate::audio_backend::jack::callbacks::{render_cycle, CycleTiming};
    use crate::audio_backend::jack::output::{group_playback, JackOutputs, OutputSlot};
    use crate::audio_backend::jack::stream::{AudioSide, Shared, OUT_CHANNELS};
    use crate::audio_backend::{
        DuplexBlock, ExtraOutput, FrameClock, OutputDevice, Process, StreamEvents,
        MAX_EXTRA_OUTPUTS,
    };
    use crate::effects::MAX_BLOCK_FRAMES;

    const PLAYBACK: u64 = 0x01 | 0x04;

    #[test]
    fn outputs_lists_playback_ports_grouped_by_client() {
        let listed = [
            (name("Card:playback_FL"), PLAYBACK),
            (name("Card:monitor_FL"), PLAYBACK | 0x08),
            (name("Other:capture_1"), 0x02 | 0x04),
            (name("Interface:playback_1"), PLAYBACK),
            (name("Card:playback_FR"), PLAYBACK),
            (name("Soft:in_1"), 0x01),
            (b"Odd \xff:playback_1".to_vec(), PLAYBACK),
        ];
        assert_eq!(
            group_playback(&listed),
            vec![
                OutputDevice {
                    name: "Card".into(),
                    ports: vec!["Card:playback_FL".into(), "Card:playback_FR".into()],
                },
                OutputDevice {
                    name: "Interface".into(),
                    ports: vec!["Interface:playback_1".into()],
                },
            ]
        );
    }

    #[test]
    fn linked_hardware_is_named_by_device_and_short_port_names() {
        let device = |name: &str, ports: &[&str]| OutputDevice {
            name: name.into(),
            ports: ports.iter().map(|p| format!("{name}:{p}")).collect(),
        };
        let devices = [
            device("Card", &["pb_FL", "pb_FR"]),
            device("Other", &["pb_1"]),
        ];
        let linked = |ports: &[&str]| ports.iter().map(|p| p.to_string()).collect::<Vec<_>>();
        let cases = [
            (
                linked(&["Card:pb_FL", "Card:pb_FR"]),
                Some("Card: pb_FL, pb_FR"),
            ),
            (
                linked(&["Other:pb_1", "Card:pb_FR"]),
                Some("Card: pb_FR\nOther: pb_1"),
            ),
            (linked(&["Soft:in_1"]), None),
            (linked(&[]), None),
        ];
        for (links, expected) in cases {
            assert_eq!(
                crate::audio_backend::jack::output::describe_linked(&devices, &links).as_deref(),
                expected
            );
        }
    }

    fn spec(slot: u32, name: &str, links: &[&str]) -> ExtraOutput {
        ExtraOutput {
            slot,
            name: name.to_string(),
            links: links.iter().map(|l| l.to_string()).collect(),
        }
    }

    /// Writes the frame number into slot 7 and the first sample of slot 9 only.
    struct Writes;
    impl Process for Writes {
        fn process(&mut self, block: &mut DuplexBlock<'_>) {
            if let Some(seven) = block.extra_outputs.slot_mut(7) {
                for (i, v) in seven.iter_mut().enumerate() {
                    *v = (block.first_frame + i as u64) as f32;
                }
            }
            if let Some(nine) = block.extra_outputs.slot_mut(9) {
                nine[0] = 1.0;
            }
        }
    }

    struct Quiet;
    impl StreamEvents for Quiet {
        fn xrun(&self) {}
        fn stream_error(&self, _message: &str) {}
        fn shutdown(&self, _reason: &str) {}
        fn reset_requested(&self, _reason: &str) {}
        fn latency_changed(&self) {}
    }

    fn rig() -> (AudioSide, Shared) {
        let (tid_tx, _rx) = crate::rt_priority::tid_channel();
        let audio = AudioSide {
            process: Box::new(Writes),
            interleaved: vec![0.0; MAX_BLOCK_FRAMES * OUT_CHANNELS],
            tid_sent: true,
            tid_tx,
        };
        let shared = Shared::new(Arc::new(FrameClock::default()), Arc::new(Quiet), 48_000);
        (audio, shared)
    }

    /// Fake port buffers: a port's pointer is its index (offset by 1) into `buffers`.
    fn buffer_of(buffers: &mut [Vec<f32>]) -> impl Fn(JackPort) -> *mut f32 + '_ {
        let base = buffers.as_mut_ptr();
        move |port| {
            let i = port as usize - 1;
            // SAFETY: the tests only pass ports they made from indices into `buffers`.
            unsafe { (*base.add(i)).as_mut_ptr() }
        }
    }

    #[test]
    fn render_cycle_hands_jack_extra_port_buffers_in_without_allocating() {
        let (mut audio, shared) = rig();
        let outputs = JackOutputs::new();
        outputs.publish_for_test(vec![
            Arc::new(OutputSlot::for_test(&spec(7, "a", &[])).with_port(1 as JackPort)),
            Arc::new(OutputSlot::for_test(&spec(9, "b", &[])).with_port(2 as JackPort)),
            Arc::new(OutputSlot::for_test(&spec(11, "no port", &[]))),
        ]);
        let mut buffers = vec![vec![9.0f32; 64], vec![9.0f32; 64]];
        let (mut left, mut right) = (vec![0.0; 64], vec![0.0; 64]);
        let mut cycle = |buffers: &mut [Vec<f32>]| {
            let get = buffer_of(buffers);
            outputs.begin_cycle();
            let extra = outputs.extra_outputs(64, &get);
            assert_eq!(extra.len(), 2, "the slot without a port is skipped");
            render_cycle(
                &mut audio,
                &shared,
                &mut left,
                &mut right,
                extra,
                CycleTiming::new(1, None, 0),
            );
            outputs.end_cycle();
        };
        cycle(&mut buffers);
        assert_eq!(buffers[0][..3], [0.0, 1.0, 2.0], "slot 7 got the ramp");
        assert_eq!(buffers[1][0], 1.0);
        assert!(buffers[1][1..].iter().all(|v| *v == 0.0), "zeroed first");
        let before = alloc_counter::thread_alloc_count();
        for _ in 0..50 {
            cycle(&mut buffers);
        }
        assert_eq!(alloc_counter::thread_alloc_count() - before, 0);
    }

    thread_local! {
        static CALLS: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn log(entry: String) {
        CALLS.with(|c| c.borrow_mut().push(entry));
    }

    unsafe extern "C" fn fake_register(
        _client: JackClient,
        name: *const c_char,
        _kind: *const c_char,
        _flags: c_ulong,
        _size: c_ulong,
    ) -> JackPort {
        log(format!(
            "register {}",
            CStr::from_ptr(name).to_string_lossy()
        ));
        0x1000 as JackPort
    }
    unsafe extern "C" fn fake_unregister(_client: JackClient, _port: JackPort) -> c_int {
        log("unregister".into());
        0
    }
    unsafe extern "C" fn fake_connect(
        _client: JackClient,
        _from: *const c_char,
        to: *const c_char,
    ) -> c_int {
        log(format!("connect {}", CStr::from_ptr(to).to_string_lossy()));
        0
    }
    unsafe extern "C" fn fake_port_name(_port: JackPort) -> *const c_char {
        c"Slimphonic:out".as_ptr()
    }

    fn fake_api() -> &'static JackApi {
        let mut t: HashMap<&str, *const c_void> = table(REQUIRED);
        t.insert("jack_port_register", fake_register as *const c_void);
        t.insert("jack_port_unregister", fake_unregister as *const c_void);
        t.insert("jack_connect", fake_connect as *const c_void);
        t.insert("jack_port_name", fake_port_name as *const c_void);
        let fns = resolve(&|n| t.get(n).copied()).expect("resolves");
        Box::leak(Box::new(JackApi {
            fns,
            library_path: String::new(),
        }))
    }

    fn take_log() -> Vec<String> {
        CALLS.with(|c| std::mem::take(&mut *c.borrow_mut()))
    }

    #[test]
    fn a_slot_past_max_extra_outputs_is_refused() {
        take_log();
        let outputs = JackOutputs::new();
        outputs.attach(fake_api(), 0x10 as JackClient);
        let wanted: Vec<ExtraOutput> = (0..MAX_EXTRA_OUTPUTS as u32 + 1)
            .map(|slot| spec(slot, &format!("o{slot}"), &[]))
            .collect();
        let err = outputs.set(&wanted).unwrap_err();
        assert!(err.contains(&format!("slot {MAX_EXTRA_OUTPUTS}")), "{err}");
        assert_eq!(outputs.published_names().len(), MAX_EXTRA_OUTPUTS);
        let registered = take_log()
            .iter()
            .filter(|l| l.starts_with("register"))
            .count();
        assert_eq!(registered, MAX_EXTRA_OUTPUTS, "the 33rd got no port");
        let err = outputs
            .set(&[spec(1, "a", &[]), spec(1, "b", &[])])
            .unwrap_err();
        assert!(err.contains("twice"), "{err}");
    }

    #[test]
    fn extra_output_slots_survive_a_rebuild() {
        take_log();
        let api = fake_api();
        let outputs = JackOutputs::new();
        let first = 0x10 as JackClient;
        outputs.attach(api, first);
        outputs.connect_all();
        outputs
            .set(&[spec(3, "Out 3/4", &["system:playback_3"])])
            .unwrap();
        let expected = vec!["register Out 3_4", "connect system:playback_3"];
        assert_eq!(take_log(), expected);
        // The stream goes (its ports die with its client), a new one attaches.
        outputs.detach(first);
        assert!(
            take_log().is_empty(),
            "nothing is unregistered on a dead client"
        );
        let second = 0x20 as JackClient;
        outputs.attach(api, second);
        outputs.connect_all();
        assert_eq!(
            take_log(),
            expected,
            "the same port, linked to the same target"
        );
        // A detach from a stream that is not the attached one changes nothing.
        outputs.detach(first);
        outputs.connect_all();
        assert_eq!(take_log(), vec!["connect system:playback_3"]);
        // Removing the slot unregisters its port.
        outputs.set(&[]).unwrap();
        assert_eq!(take_log(), vec!["unregister"]);
    }

    #[test]
    fn port_names_are_made_safe_and_unique() {
        let outputs = JackOutputs::new();
        outputs
            .set(&[
                spec(1, "a:b", &[]),
                spec(2, "a_b", &[]),
                spec(3, "out_1", &[]),
                spec(4, "", &[]),
            ])
            .unwrap();
        assert_eq!(
            outputs.published_names(),
            vec!["a_b", "a_b_2", "out_1_3", "extra_4"]
        );
    }
}
