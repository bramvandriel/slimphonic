use super::wire::{Replay, Wire, WireEvent, CHANNELS, JOBS, RING_FRAMES};
use super::{bench, Host};
#[cfg(target_os = "linux")]
use super::{hosting_for, Hosting, Policy};
use crate::platform::doorbell::{Doorbell, Sleeper, Wait};
use crate::platform::shm::SharedMemory;
use crate::plugin_source::PluginSource;
use std::time::{Duration, Instant};

/// The child half of the end-to-end tests: `Host::start` re-executes this test binary with
/// `SLIMPHONIC_PLUGIN_HOST` set and this test as the only filter. With the variable unset
/// (every normal run) it does nothing.
#[test]
fn host_child_entry() {
    if std::env::var_os(super::HOST_ENV).is_some() {
        // The probe's Crash trigger kills test children on purpose: no core dump for them.
        crate::platform::process::no_core_dumps();
    }
    if let Some(code) = super::child_mode_entry() {
        std::process::exit(code);
    }
}

/// Waits until the child has finished job `seq`.
fn wait_done(block: &Wire, seq: u64) {
    assert!(
        block.wait_done(seq, Duration::from_secs(5)),
        "the child never finished job {seq}"
    );
}

fn ramp(frames: usize, from: f32) -> Vec<f32> {
    (0..frames * CHANNELS).map(|i| from + i as f32).collect()
}

pub(super) fn bundled(dir: &str, file: &str, id: &str) -> PluginSource {
    PluginSource::clap(&crate::plugin_library::bundled_clap(dir, file), id)
}

pub(super) fn saturation() -> PluginSource {
    bundled(
        "slimphonic_saturation",
        "saturation.clap",
        crate::BUNDLED_SATURATION_ID,
    )
}

pub(super) fn probe() -> PluginSource {
    let info = crate::clap_host::test_probe_tests::probe_info();
    bundled("slimphonic_test_probe", "test_probe.clap", &info.plugin_id)
}

#[test]
fn the_same_memory_mapped_twice_shows_each_sides_writes_to_the_other() {
    let first = SharedMemory::create(3 * 4096).unwrap();
    // SAFETY: duplicating the fd for a second owner.
    #[cfg(target_os = "linux")]
    let duplicate = unsafe { libc::dup(first.fd()) };
    // SAFETY: the handle lives as long as `first`; the copy goes to the second owner.
    #[cfg(windows)]
    let duplicate = unsafe { std::os::windows::io::BorrowedHandle::borrow_raw(first.fd()) }
        .try_clone_to_owned()
        .map(std::os::windows::io::IntoRawHandle::into_raw_handle)
        .unwrap();
    let second = SharedMemory::from_fd(duplicate, first.len()).unwrap();
    assert_ne!(first.as_ptr(), second.as_ptr());
    // SAFETY: both mappings are `len` bytes and nothing else uses them.
    unsafe {
        first.as_ptr().add(5000).write(7);
        assert_eq!(second.as_ptr().add(5000).read(), 7);
        second.as_ptr().add(11).write(9);
        assert_eq!(first.as_ptr().add(11).read(), 9);
    }
}

#[test]
fn a_ring_rung_after_the_value_was_read_ends_the_wait_at_once() {
    let (bell, sleeper) = (Doorbell::new(), Sleeper::new().unwrap());
    let seen = bell.value();
    bell.ring(&sleeper);
    let started = Instant::now();
    let wait = bell.wait(seen, Duration::from_secs(5), &sleeper);
    assert_eq!(wait, Wait::Woken);
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_wait_nobody_rings_ends_within_twice_its_bound() {
    let (bell, sleeper) = (Doorbell::new(), Sleeper::new().unwrap());
    let bound = Duration::from_millis(100);
    let started = Instant::now();
    assert_eq!(bell.wait(bell.value(), bound, &sleeper), Wait::TimedOut);
    let took = started.elapsed();
    assert!(took >= bound && took < bound * 2, "{took:?}");
}

#[test]
fn a_million_doorbell_rounds_with_yields_between_the_steps_lose_nothing() {
    assert_eq!(bench::doorbell_rounds(1_000_000, true), 0);
}

/// Each thread rings only once it was woken, so no later ring makes up for a lost one.
#[test]
fn two_threads_that_wake_each_other_in_turn_never_miss_a_ring() {
    let bells = [(); 2].map(|()| (Doorbell::new(), Sleeper::new().unwrap()));
    let ring = |i: usize| bells[i].0.ring(&bells[i].1);
    let woken =
        |i: usize, seen| bells[i].0.wait(seen, Duration::from_secs(2), &bells[i].1) == Wait::Woken;
    std::thread::scope(|scope| {
        scope.spawn(|| (0..100_000).all(|n| woken(0, n).then(|| ring(1)).is_some()));
        ring(0);
        assert!((0..100_000).all(|n| woken(1, n).then(|| ring(0)).is_some()));
    });
}

#[test]
fn the_block_refuses_a_post_that_would_overrun_the_child() {
    let wire = Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap();
    // The child has finished nothing, so the ring holds at most one ring of frames.
    assert!(wire
        .post(0, &ramp(RING_FRAMES, 0.0), 0, &Replay::default())
        .is_some());
    assert!(wire
        .post(RING_FRAMES as u64, &ramp(1, 0.0), 0, &Replay::default())
        .is_none());
    // The job table fills before the ring does when calls are tiny.
    let wire = Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap();
    for i in 0..JOBS as u64 {
        assert!(wire.post(i, &ramp(1, 0.0), 0, &Replay::default()).is_some());
    }
    assert!(wire
        .post(JOBS as u64, &ramp(1, 0.0), 0, &Replay::default())
        .is_none());
}

#[test]
fn a_child_that_fell_a_whole_ring_behind_gets_jobs_again_once_it_has_caught_up() {
    let wire = Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap();
    assert!(wire
        .post(0, &ramp(64, 0.0), 0, &Replay::default())
        .is_some());
    // While that job is in flight, a post a whole ring further on would overwrite its frames.
    let far = 64 + 2 * RING_FRAMES as u64;
    assert!(wire
        .post(far, &ramp(64, 0.0), 0, &Replay::default())
        .is_none());
    // The child finishes it; the app's position has meanwhile run far past the ring.
    let job = wire.next_job().expect("the posted job");
    wire.finish(&job);
    assert!(
        wire.post(far, &ramp(64, 0.0), 0, &Replay::default())
            .is_some(),
        "nothing is in flight, so the ring is free"
    );
    let job = wire.next_job().expect("the new job");
    assert_eq!(job.start, far);
}

#[test]
fn every_kind_of_note_event_crosses_the_block_unchanged_with_its_live_flag_across_the_rings_end() {
    use crate::midi_clip::NoteExpressionKind;
    use crate::note_log::{TapEvent, TapKind};
    let kinds = [
        TapKind::NoteOn,
        TapKind::NoteOff,
        TapKind::ControlChange,
        TapKind::PitchBend,
    ]
    .into_iter()
    .chain(NoteExpressionKind::ALL.map(TapKind::Expression));
    let notes: Vec<TapEvent> = kinds
        .enumerate()
        .map(|(i, kind)| TapEvent {
            kind,
            key: 60 + i as u8,
            channel: i as u8,
            note_id: i as i32 - 1,
            a: 0.25 * i as f32,
            b: -0.5,
            offset_frames: i as u32,
            flags: 0,
        })
        .collect();
    // Every other one played live; the far side reads the wire's flag back as `LIVE`.
    let sent: Vec<(TapEvent, bool)> = notes
        .iter()
        .map(|n| match n.key % 2 == 1 {
            true => (n.with_flag(TapEvent::LIVE), true),
            false => (*n, false),
        })
        .collect();
    let on_wire: Vec<WireEvent> = sent
        .iter()
        .map(|(n, live)| WireEvent::of(n, *live))
        .collect();
    let wire = Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap();
    let mut back = Vec::new();
    let room = super::wire::IN_EVENTS / notes.len() + 1;
    // Enough posts, each finished at once, to wrap the ring of notes.
    for i in 0..room as u64 {
        let replay = Replay {
            flags: super::wire::JOB_NOTES,
            notes: &on_wire,
            ..Default::default()
        };
        assert!(
            wire.post(i, &ramp(1, 0.0), 0, &replay).is_some(),
            "post {i}"
        );
        let job = wire.next_job().unwrap();
        back.clear();
        wire.read_events(&job, |event, live| back.push((event, live)));
        assert_eq!(back, sent, "post {i}");
        wire.finish(&job);
    }
}

#[test]
fn a_killed_child_ends_its_own_channel_and_leaves_the_other_child_answering() {
    use std::io::Read;
    let [mut first, mut second] = [(); 2].map(|()| Host::start().unwrap());
    first.kill();
    let wait = Duration::from_secs(5);
    assert!(first.child.channel.wait_readable(wait).unwrap());
    assert_eq!(first.child.channel.read(&mut [0]).unwrap(), 0);
    let pong = second.request(&super::link::Request::Ping, wait);
    assert!(matches!(pong, Ok(super::link::Reply::Pong)));
    assert!(second.exited().is_none());
}

#[test]
fn the_child_echoes_what_is_posted_including_across_the_rings_end() {
    let host = Host::start().unwrap();
    let block = &host.wire;
    let started = Instant::now();
    for start in (0..30).map(|i| i * 1_000).chain([RING_FRAMES as u64 - 100]) {
        let input = ramp(256, start as f32);
        let seq = block.post(start, &input, 0, &Replay::default()).unwrap();
        wait_done(block, seq);
        assert_eq!(block.done_end(), start + 256);
        let mut out = vec![0.0; input.len()];
        block.read_output(start, &mut out);
        assert_eq!(out, input);
    }
    // A child the bell does not reach finds each job only when its idle wait ends.
    assert!(started.elapsed() < Duration::from_secs(1));
}

#[test]
fn a_job_takes_at_least_its_spin() {
    let host = Host::start().unwrap();
    let started = Instant::now();
    let seq = host
        .wire
        .post(0, &ramp(64, 0.0), 20_000_000, &Replay::default())
        .unwrap();
    wait_done(&host.wire, seq);
    assert!(started.elapsed() >= Duration::from_millis(20));
}

#[cfg(target_os = "linux")]
#[test]
fn a_child_dies_when_the_thread_that_started_it_ends() {
    let mut host = std::thread::spawn(|| Host::start().unwrap())
        .join()
        .unwrap();
    let until = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = host.exited() {
            break status;
        }
        assert!(Instant::now() < until, "the child outlived its spawner");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        crate::platform::process::exit_signal(&status),
        Some(libc::SIGKILL)
    );
}

#[cfg(target_os = "linux")]
#[test]
fn kill_ends_a_child_with_sigkill() {
    let mut host = Host::start().unwrap();
    assert!(host.exited().is_none());
    host.kill();
    let until = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = host.exited() {
            break status;
        }
        assert!(Instant::now() < until, "the child survived SIGKILL");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        crate::platform::process::exit_signal(&status),
        Some(libc::SIGKILL)
    );
}

/// A child whose link broke is killed and reported crashed: its main thread sleeps, so it cannot
/// have left by itself when the request fails on the replaced socket.
#[cfg(target_os = "linux")]
#[test]
fn a_child_that_closed_its_socket_is_killed_and_reported_crashed() {
    let mut host = Host::start().unwrap();
    assert!(host
        .tell(&super::link::Request::SleepMainThread(4_000))
        .unwrap());
    let (ours, _other_end_dropped) = crate::platform::channel::Channel::pair().unwrap();
    host.child.channel = ours;
    drop(_other_end_dropped);
    let reply = host.request(&super::link::Request::Ping, Duration::from_secs(1));
    assert!(reply.is_err());
    assert!(host.wire.is_dead());
    let until = Instant::now() + Duration::from_secs(5);
    let status = loop {
        if let Some(status) = host.exited() {
            break status;
        }
        assert!(Instant::now() < until, "the child was never killed");
        std::thread::sleep(Duration::from_millis(5));
    };
    assert_eq!(
        crate::platform::process::exit_signal(&status),
        Some(libc::SIGKILL)
    );
}

/// A frame the host cannot decode, arriving outside any request, marks the plugin dead and
/// kills the child just as a failed request does.
#[cfg(target_os = "linux")]
#[test]
fn an_undecodable_message_outside_a_request_is_reported_crashed() {
    use std::io::Write;
    let mut host = Host::start().unwrap();
    assert!(host
        .tell(&super::link::Request::SleepMainThread(4_000))
        .unwrap());
    let (ours, mut theirs) = crate::platform::channel::Channel::pair().unwrap();
    host.child.channel = ours;
    theirs
        .write_all(&[4, 0, 0, 0, b'n', b'o', b'p', b'e'])
        .unwrap();
    host.poll();
    assert!(host.wire.is_dead());
    let until = Instant::now() + Duration::from_secs(5);
    loop {
        if let Some(failure) = host.check() {
            assert_eq!(failure, super::PluginFailure::Crashed);
            break;
        }
        assert!(Instant::now() < until, "the failure was never reported");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// No rig can send a gigabyte, so the two ways a message fails before the socket are checked at
/// the link: both are `InvalidInput` (which `Host::request` does not kill the child for) and
/// nothing is written.
#[test]
fn a_message_too_long_to_send_fails_the_request_and_leaves_the_child_alive() {
    struct Unserialisable;
    impl serde::Serialize for Unserialisable {
        fn serialize<S: serde::Serializer>(&self, _: S) -> Result<S::Ok, S::Error> {
            Err(serde::ser::Error::custom("not serialisable"))
        }
    }
    let too_long = super::link::frame_len((1 << 30) + 1).unwrap_err();
    assert_eq!(too_long.kind(), std::io::ErrorKind::InvalidInput);
    let mut sink = Vec::new();
    let failed = super::link::send(&mut sink, &Unserialisable).unwrap_err();
    assert_eq!(failed.kind(), std::io::ErrorKind::InvalidInput);
    assert!(sink.is_empty());
}

/// Run alone: `cargo test --release bench_sandbox -- --ignored --nocapture --test-threads=1`.
#[test]
#[ignore = "benchmark: run alone, in release"]
fn bench_sandbox() {
    bench::run();
}

/// Run alone: `cargo test --release bench_smoke_song_sandboxed -- --ignored --nocapture
/// --test-threads=1`.
#[cfg(target_os = "linux")]
#[test]
#[ignore = "benchmark: run alone, in release"]
fn bench_smoke_song_sandboxed() {
    bench::smoke_song();
}

pub(crate) fn prefs_with_sandbox_on(
    source: &crate::plugin_source::PluginSource,
) -> crate::plugin_prefs::PluginPrefs {
    let mut warnings = crate::load_safety::LoadWarnings::default();
    let mut prefs = crate::plugin_prefs::PluginPrefs::from_catalog(
        &crate::web_catalog::manifest::Catalog::embedded(&mut warnings),
    );
    crate::settings::with_temp_config_home(|| {
        prefs
            .set_sandboxed(&source.key().expect("a keyed plugin"), true)
            .unwrap();
    });
    prefs
}

// The two rules below need `AVAILABLE`.
#[cfg(target_os = "linux")]
#[test]
fn a_bundled_plugin_stays_in_process_even_with_the_pref_set_and_the_test_policy_forces_it_out() {
    let bundled = crate::plugin_source::PluginSource::clap(
        &crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap"),
        "com.slimphonic.gate",
    );
    let prefs = prefs_with_sandbox_on(&bundled);
    assert_eq!(
        hosting_for(&bundled, &prefs, Policy::Normal),
        Hosting::InProcess
    );
    assert_eq!(
        hosting_for(&bundled, &prefs, Policy::IncludeBundled),
        Hosting::Sandboxed
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_third_party_plugin_is_sandboxed_only_when_its_pref_is_set() {
    let other = crate::plugin_source::PluginSource::clap(
        std::path::Path::new("/usr/lib/clap/other.clap"),
        "org.example.other",
    );
    let off = prefs_with_sandbox_on(&crate::plugin_source::PluginSource::clap(
        std::path::Path::new("/usr/lib/clap/else.clap"),
        "org.example.else",
    ));
    assert_eq!(
        hosting_for(&other, &off, Policy::Normal),
        Hosting::InProcess
    );
    let on = prefs_with_sandbox_on(&other);
    assert_eq!(hosting_for(&other, &on, Policy::Normal), Hosting::Sandboxed);
}

#[test]
fn a_drag_in_the_plugin_s_own_editor_is_reported_once_as_begin_value_end() {
    use super::wire::{WireEdit, EDIT_GESTURE_BEGIN, EDIT_GESTURE_END, EDIT_VALUE};
    let wire = Wire::new(SharedMemory::create(Wire::BYTES).unwrap()).unwrap();
    let controls: Vec<_> = (0..2)
        .map(|i| {
            crate::effects::EffectControl::new(
                format!("P{i}"),
                std::sync::Arc::new(crate::atomic_value::AtomicF32::new(0.5)),
                0.0,
                1.0,
                0.5,
            )
        })
        .collect();
    let shared = super::child::SharedControls::new(controls.clone());
    // What a VST3 editor's beginEdit, performEdit and endEdit do to the child's control.
    controls[1].set_user_controlled(true);
    controls[1].value.set(0.7);
    controls[1].set_user_controlled(false);
    shared.report(&wire);
    let edit = |kind, value| WireEdit {
        seq: 0,
        kind,
        index: 1,
        value,
    };
    let edits: Vec<_> = std::iter::from_fn(|| wire.take_edit()).collect();
    assert_eq!(
        edits,
        [
            edit(EDIT_GESTURE_BEGIN, 0.0),
            edit(EDIT_VALUE, 0.7),
            edit(EDIT_GESTURE_END, 0.0)
        ]
    );
    shared.report(&wire);
    assert_eq!(wire.take_edit(), None, "told once");
}
