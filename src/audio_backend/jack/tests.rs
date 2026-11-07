use std::collections::HashMap;
use std::ffi::{c_int, c_void};

use super::api::{
    library_candidates, resolve, JACK_FAILURE, JACK_NAME_NOT_UNIQUE, JACK_NO_START_SERVER,
    JACK_USE_EXACT_NAME,
};
use super::client::{client_name, open_with, Client, ClientKind};
use super::ports::{links_to_restore, playback_targets, LinkSnapshot};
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
    use std::sync::mpsc::channel;
    use std::sync::Arc;

    use crate::audio_backend::jack::callbacks::{
        deadline_from_cycle_times as deadline_of, deinterleave, on_buffer_size, on_freewheel,
        on_sample_rate, on_shutdown, output_latency_ns, render_cycle,
    };
    use crate::audio_backend::jack::stream::{AudioSide, Shared, MAX_BLOCK_FRAMES, OUT_CHANNELS};
    use crate::audio_backend::{DuplexBlock, FrameClock, Process, StreamEvents};

    #[derive(Default)]
    struct Events {
        xruns: AtomicU64,
        shutdowns: AtomicU64,
        resets: AtomicU64,
        reason: std::sync::Mutex<String>,
        freewheel_events: AtomicU64,
    }

    impl StreamEvents for Events {
        fn xrun(&self) {
            self.xruns.fetch_add(1, Ordering::Relaxed);
        }
        fn stream_error(&self, _message: &str) {}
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
        let (tid_tx, _rx) = channel();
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
        render_cycle(&mut audio, &shared, &mut left, &mut right, 1, None);
        render_cycle(&mut audio, &shared, &mut left, &mut right, 2, None);
        assert_eq!((left, right), (vec![4., 5., 6., 7.], vec![4., 5., 6., 7.]));
    }

    #[test]
    fn a_panicking_process_body_writes_silence_and_asks_for_a_rebuild() {
        let (mut audio, shared, events) = rig(Box::new(Panics));
        let (mut left, mut right) = (vec![1.0; 256], vec![1.0; 256]);
        render_cycle(&mut audio, &shared, &mut left, &mut right, 1, None);
        assert!(left.iter().chain(&right).all(|v| *v == 0.0));
        assert_eq!(events.shutdowns.load(Ordering::Relaxed), 1);
    }

    #[test]
    fn nframes_8193_counts_a_refusal_and_writes_silence() {
        let (mut audio, shared, events) = rig(Box::new(Ramp));
        let n = MAX_BLOCK_FRAMES + 1;
        let (mut left, mut right) = (vec![1.0; n], vec![1.0; n]);
        render_cycle(&mut audio, &shared, &mut left, &mut right, 1, None);
        assert!(left.iter().chain(&right).all(|v| *v == 0.0));
        assert_eq!(shared.refused_blocks.load(Ordering::Relaxed), 1);
        assert_eq!(shared.clock.frames(), 0, "a refused block is not rendered");
        assert_eq!(events.shutdowns.load(Ordering::Relaxed), 0);
        // The largest block is still rendered.
        let n = MAX_BLOCK_FRAMES;
        let (mut left, mut right) = (vec![1.0; n], vec![1.0; n]);
        render_cycle(&mut audio, &shared, &mut left, &mut right, 1, None);
        assert_eq!(left[n - 1], (n - 1) as f32);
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
        render_cycle(&mut audio, &shared, &mut left, &mut right, 1, Some(5));
        let before = alloc_counter::thread_alloc_count();
        for _ in 0..50 {
            render_cycle(&mut audio, &shared, &mut left, &mut right, 1, Some(5));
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

#[test]
fn a_snapshot_is_restored_as_is() {
    let default = [name("system:playback_1"), name("system:playback_2")];
    let user = LinkSnapshot(vec![(0, name("Carla:in_1")), (1, name("Carla:in_2"))]);
    assert_eq!(
        links_to_restore(Some(&user), &default),
        vec![(0, name("Carla:in_1")), (1, name("Carla:in_2"))]
    );
    assert!(links_to_restore(Some(&LinkSnapshot::default()), &default).is_empty());
}

#[test]
fn no_snapshot_means_the_default_links() {
    let default = [name("system:playback_1"), name("system:playback_2")];
    assert_eq!(
        links_to_restore(None, &default),
        vec![
            (0, name("system:playback_1")),
            (1, name("system:playback_2"))
        ]
    );
}
