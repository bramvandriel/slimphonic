//! A sandboxed effect against the same plugin in-process: the output is the in-process output
//! one pipeline delay late (with transport, sidechain and notes forwarded), the controls are the
//! same, and the audio half allocates and waits on nothing. The child is this test binary
//! re-run (`tests::host_child_entry`).

use super::link::{self, ControlSpec};
use super::proxy::{Pipeline, SandboxedEffect};
use super::tests::prefs_with_sandbox_on;
pub(super) use super::tests::{bundled, saturation};
use super::wire::CHANNELS;
use super::{hosting_for, instantiate_effect, Hosting, Policy};
use crate::audio::test_signal;
use crate::effects::{Effect, EffectRole};
use crate::instrument::TransportInfo;
use crate::note_log::{TapEvent, TapKind};
use crate::plugin_source::{Instantiated, PluginSource, SavedPluginState};
use std::time::{Duration, Instant};

pub(super) const RATE: u32 = 48_000;

/// Ragged call sizes, as a stream with a changing quantum gives them.
pub(super) const RAGGED: [usize; 5] = [64, 256, 37, 256, 200];

pub(super) fn in_process_of(
    source: &PluginSource,
    state: Option<&SavedPluginState>,
) -> Instantiated<Box<dyn Effect>> {
    instantiate_effect(
        source,
        "Effect",
        RATE,
        state,
        EffectRole::Audio,
        Hosting::InProcess,
        None,
    )
    .expect("the plugin loads in-process")
}

/// `source` through the app's load path, sent out of process by the test policy.
pub(super) fn sandboxed_of(
    source: &PluginSource,
    delay: u32,
    state: Option<&SavedPluginState>,
) -> Instantiated<Box<dyn Effect>> {
    let hosting = hosting_for(
        source,
        &prefs_with_sandbox_on(source),
        Policy::IncludeBundled,
    );
    assert_eq!(hosting, Hosting::Sandboxed);
    instantiate_effect(
        source,
        "Effect",
        RATE,
        state,
        EffectRole::Audio,
        hosting,
        Some(delay),
    )
    .expect("the plugin loads in a host child")
}

fn in_process() -> Instantiated<Box<dyn Effect>> {
    in_process_of(&saturation(), None)
}

fn sandboxed(delay: u32) -> Instantiated<Box<dyn Effect>> {
    sandboxed_of(&saturation(), delay, None)
}

pub(super) fn proxy(effect: &mut Box<dyn Effect>) -> &mut Pipeline {
    &mut effect
        .as_any_mut()
        .downcast_mut::<SandboxedEffect>()
        .expect("a sandboxed effect")
        .pipeline
}

/// Loud enough to drive the saturation, and a different signal on each channel.
pub(super) fn signal(frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            [
                2.0 * test_signal::frame(i),
                2.0 * test_signal::frame(i + 5_000),
            ]
        })
        .collect()
}

/// `input` (`channels` a frame) through `effect` in calls of `calls`' sizes, round and round,
/// with `sidechain`'s frames beside it when there is one; `before` runs before each call with
/// the frame it starts at and its length.
pub(super) fn render_with(
    effect: &mut Box<dyn Effect>,
    input: &[f32],
    channels: usize,
    sidechain: Option<&[f32]>,
    calls: &[usize],
    mut before: impl FnMut(&mut Box<dyn Effect>, usize, usize),
) -> Vec<f32> {
    let mut out = Vec::with_capacity(input.len());
    let mut at = 0;
    for &frames in calls.iter().cycle() {
        if at * channels >= input.len() {
            break;
        }
        let end = (at + frames).min(input.len() / channels);
        let mut buffer = input[at * channels..end * channels].to_vec();
        let sidechain = sidechain.map(|s| &s[at * channels..end * channels]);
        before(effect, at, end - at);
        crate::lock::as_audio_thread(|| {
            effect.process_with_sidechain(&mut buffer, sidechain, channels, RATE)
        });
        out.extend_from_slice(&buffer);
        at = end;
    }
    out
}

/// `render_with` for a stereo call with no sidechain.
fn render(
    effect: &mut Box<dyn Effect>,
    input: &[f32],
    calls: &[usize],
    before: impl FnMut(&mut Box<dyn Effect>, usize, usize),
) -> Vec<f32> {
    render_with(effect, input, CHANNELS, None, calls, before)
}

/// Asserts frame `t` of `sandboxed` (`channels` a frame) is the input where `void(t)`, else the
/// in-process output `delay` frames earlier.
fn assert_shifted_with(
    channels: usize,
    input: &[f32],
    in_process: &[f32],
    sandboxed: &[f32],
    delay: usize,
    void: impl Fn(usize) -> bool,
) {
    let frame = |s: &[f32], t: usize| -> Vec<u32> {
        s[t * channels..(t + 1) * channels]
            .iter()
            .map(|x| x.to_bits())
            .collect()
    };
    for t in 0..input.len() / channels {
        let want = if void(t) {
            frame(input, t)
        } else {
            frame(in_process, t - delay)
        };
        assert_eq!(frame(sandboxed, t), want, "frame {t}");
    }
}

pub(super) fn assert_shifted(
    input: &[f32],
    in_process: &[f32],
    sandboxed: &[f32],
    delay: usize,
    void: impl Fn(usize) -> bool,
) {
    assert_shifted_with(CHANNELS, input, in_process, sandboxed, delay, void);
}

/// `reference` and `loaded` (sandboxed, `delay` frames) render `input` in `RAGGED` calls with
/// the same `before`; the sandboxed output is the in-process one `delay` late, with no frame
/// late or skipped. Returns the in-process output.
fn assert_exact(
    reference: &mut Instantiated<Box<dyn Effect>>,
    loaded: &mut Instantiated<Box<dyn Effect>>,
    delay: usize,
    input: &[f32],
    sidechain: Option<&[f32]>,
    mut before: impl FnMut(&mut Box<dyn Effect>, usize, usize),
) -> Vec<f32> {
    let expected = render_with(
        &mut reference.plugin,
        input,
        CHANNELS,
        sidechain,
        &RAGGED,
        &mut before,
    );
    let got = render_with(
        &mut loaded.plugin,
        input,
        CHANNELS,
        sidechain,
        &RAGGED,
        |e, at, frames| {
            // Waiting for the child before each call stands in for real time's slack.
            proxy(e).settle();
            before(e, at, frames);
        },
    );
    assert_shifted(input, &expected, &got, delay, |t| t < delay);
    let proxy = proxy(&mut loaded.plugin);
    assert_eq!((proxy.late_frames(), proxy.skipped_calls()), (0, 0));
    expected
}

#[test]
fn a_sandboxed_saturation_plays_the_in_process_output_one_pipeline_delay_late() {
    for calls in [&[64][..], &[256], &RAGGED] {
        let delay = *calls.iter().max().unwrap();
        let input = signal(300 * delay);
        let mut reference = in_process();
        let expected = render(&mut reference.plugin, &input, calls, |_, _, _| {});
        assert_ne!(expected, input, "the plugin changes the sound");
        let mut loaded = sandboxed(delay as u32);
        // Waiting for the child before each call stands in for real time's slack.
        let got = render(&mut loaded.plugin, &input, calls, |e, _, _| {
            proxy(e).settle()
        });
        assert_shifted(&input, &expected, &got, delay, |t| t < delay);
        let proxy = proxy(&mut loaded.plugin);
        assert_eq!(
            (proxy.late_frames(), proxy.skipped_calls()),
            (0, 0),
            "{calls:?}"
        );
    }
}

/// A gap in the chain's calls as the four ways back from it make one: a skipped slot (bypass,
/// mute, a disabled chain) gets `deliver_pending_params` instead of `process`; a frozen one too,
/// and a reset before its next call; a Stop resets the slot between two calls.
#[derive(Clone, Copy, Debug)]
enum Gap {
    UnbypassOrUnmute,
    Unfreeze,
    Stop,
}

#[test]
fn unfreeze_unmute_unbypass_and_stop_play_no_frames_from_before_the_gap() {
    const DELAY: usize = 256;
    // In calls of `DELAY` frames.
    const GAP: std::ops::Range<usize> = 100..108;
    let input = signal(300 * DELAY);
    for gap in [Gap::UnbypassOrUnmute, Gap::Unfreeze, Gap::Stop] {
        let skips = !matches!(gap, Gap::Stop);
        let resets = !matches!(gap, Gap::UnbypassOrUnmute);
        // Whether the chain calls `process` in call `call`, after what it does before.
        let chain = |effect: &mut Box<dyn Effect>, call: usize| {
            if skips && GAP.contains(&call) {
                effect.deliver_pending_params();
                return false;
            }
            if resets && call == GAP.end {
                effect.reset();
            }
            true
        };
        let run = |effect: &mut Box<dyn Effect>, settle: bool| {
            let mut out = Vec::with_capacity(input.len());
            for (call, chunk) in input.chunks(DELAY * CHANNELS).enumerate() {
                let mut buffer = chunk.to_vec();
                if settle {
                    proxy(effect).settle();
                }
                crate::lock::as_audio_thread(|| {
                    if chain(effect, call) {
                        effect.process(&mut buffer, CHANNELS, RATE);
                    }
                });
                out.extend_from_slice(&buffer);
            }
            out
        };
        let expected = run(&mut in_process().plugin, false);
        let mut loaded = sandboxed(DELAY as u32);
        let got = run(&mut loaded.plugin, true);
        // What was in flight when the gap began is void, never played after it; then the
        // plugin's fresh output, exactly.
        let (gap_start, gap_end) = (GAP.start * DELAY, GAP.end * DELAY);
        assert_shifted(&input, &expected, &got, DELAY, |t| {
            t < DELAY
                || (skips && (gap_start..gap_end).contains(&t))
                || (gap_end..gap_end + DELAY).contains(&t)
        });
        let proxy = proxy(&mut loaded.plugin);
        assert_eq!(
            (proxy.late_frames(), proxy.skipped_calls()),
            (0, 0),
            "{gap:?}: a gap plays input but loses nothing"
        );
    }
}

#[test]
fn a_sandboxed_effect_allocates_frees_and_waits_on_nothing_even_with_its_child_gone() {
    const FRAMES: usize = 256;
    let mut loaded = sandboxed(FRAMES as u32);
    let input = signal(FRAMES);
    let mut buffer = input.clone();
    let call = |effect: &mut Box<dyn Effect>, buffer: &mut Vec<f32>| {
        buffer.copy_from_slice(&input);
        crate::lock::as_audio_thread(|| effect.process(buffer, CHANNELS, RATE));
    };
    for _ in 0..8 {
        call(&mut loaded.plugin, &mut buffer);
    }
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    for _ in 0..1_000 {
        call(&mut loaded.plugin, &mut buffer);
    }
    assert_eq!(counts(), before, "with the child running");
    // Dropping the main-thread half kills and reaps the child (and frees, off the count).
    loaded.native_gui = None;
    let before = counts();
    let started = Instant::now();
    for _ in 0..1_000 {
        call(&mut loaded.plugin, &mut buffer);
    }
    assert!(started.elapsed() < Duration::from_secs(1), "a call waited");
    assert_eq!(counts(), before, "with the child gone");
    assert_eq!(buffer, input, "a gone child's frames play as input");
}

#[test]
fn the_instantiate_reply_lists_the_same_controls_and_latency_plus_the_delay_as_in_process() {
    let mut reference = in_process();
    let loaded = sandboxed(256);
    let specs = |controls: &[crate::effects::EffectControl]| {
        controls.iter().map(ControlSpec::of).collect::<Vec<_>>()
    };
    assert!(!reference.controls.is_empty());
    assert!(
        loaded.controls.iter().all(|c| c.stable_id.is_some()),
        "the stable ids cross the socket"
    );
    assert_eq!(specs(&loaded.controls), specs(&reference.controls));
    let gui = reference
        .native_gui
        .as_mut()
        .expect("a CLAP main-thread half");
    assert_eq!(loaded.facts.latency, gui.query_latency() + 256);
    // A saved state crosses too and is taken.
    let state = gui.save_state().expect("Saturation saves a state");
    let source = saturation();
    let prefs = prefs_with_sandbox_on(&source);
    let hosting = hosting_for(&source, &prefs, Policy::IncludeBundled);
    let with_state = instantiate_effect(
        &source,
        "Saturation",
        RATE,
        Some(&state),
        EffectRole::Audio,
        hosting,
        None,
    )
    .expect("Saturation loads with its state");
    assert!(!with_state.state_refused);
}

/// A call longer than `D` (a JACK quantum grown live) grows `D` to it for good: that call plays
/// its input (not counted: the stream changed, not the child), the slot's latency republishes
/// once as the plugin's plus the new `D`, and from the next call on, shorter ones too, the
/// output is exact at the new `D`.
#[test]
fn a_longer_call_grows_the_delay_with_one_uncounted_gap_then_plays_exactly_at_the_new_delay() {
    const SHORT: usize = 256;
    const LONG: usize = 1024;
    const GROWS_AT: usize = 40 * SHORT;
    let calls: Vec<usize> = std::iter::repeat_n(SHORT, 40)
        .chain(std::iter::repeat_n(LONG, 10))
        .chain(std::iter::repeat_n(SHORT, 40))
        .collect();
    let input = signal(calls.iter().sum());
    let mut reference = in_process();
    let expected = render(&mut reference.plugin, &input, &calls, |_, _, _| {});
    let mut loaded = sandboxed(SHORT as u32);
    let gui = loaded.native_gui.as_mut().expect("a main-thread half");
    let own = gui.query_latency() - SHORT as u32;
    let mut republished = Vec::new();
    let got = render(&mut loaded.plugin, &input, &calls, |e, at, _| {
        proxy(e).settle();
        republished.extend(gui.latency_if_due().map(|latency| (at, latency)));
    });
    assert_eq!(republished, [(GROWS_AT + LONG, own + LONG as u32)]);
    assert_eq!(gui.query_latency(), own + LONG as u32);
    let bits = |s: &[f32], t: usize| [s[2 * t].to_bits(), s[2 * t + 1].to_bits()];
    for t in 0..input.len() / CHANNELS {
        let want = match t {
            _ if t < SHORT || (GROWS_AT..GROWS_AT + LONG).contains(&t) => bits(&input, t),
            _ if t < GROWS_AT => bits(&expected, t - SHORT),
            _ => bits(&expected, t - LONG),
        };
        assert_eq!(bits(&got, t), want, "frame {t}");
    }
    let proxy = proxy(&mut loaded.plugin);
    assert_eq!((proxy.late_frames(), proxy.skipped_calls()), (0, 0));
}

/// The Compressor's attack and release are times, so the child left at the load rate sounds
/// different from the in-process plugin. A child that was not answering is told again.
#[test]
fn a_sandboxed_plugin_follows_a_sample_rate_change() {
    const DELAY: usize = 256;
    let source = bundled(
        "slimphonic_compressor",
        "compressor.clap",
        crate::BUNDLED_COMPRESSOR_ID,
    );
    let input = signal(40_000);
    let at_the_old_rate = render(
        &mut in_process_of(&source, None).plugin,
        &input,
        &RAGGED,
        |_, _, _| {},
    );
    for busy in [false, true] {
        let mut reference = in_process_of(&source, None);
        let mut loaded = sandboxed_of(&source, DELAY as u32, None);
        for instance in [&mut reference, &mut loaded] {
            assert!(crate::lock::as_audio_thread(|| instance
                .plugin
                .reactivate(96_000)));
        }
        let gui = loaded.native_gui.as_mut().expect("a main-thread half");
        if busy {
            let asleep = link::Request::SleepMainThread(3_000);
            let host = gui.as_sandboxed_mut().expect("sandboxed").host_mut();
            assert!(host.tell(&asleep).unwrap());
            // A request gives up: from here on nothing more is sent to it.
            gui.save_state();
            assert!(gui.not_responding());
        }
        assert_eq!(gui.follow_sample_rate(96_000), !busy);
        if busy {
            let started = Instant::now();
            while gui.not_responding() {
                assert!(started.elapsed() < Duration::from_secs(10), "no pong");
                std::thread::sleep(Duration::from_millis(20));
                gui.tick();
            }
            // Answered after what `tick` sent.
            assert!(gui.save_state().is_some());
        }
        let expected = assert_exact(
            &mut reference,
            &mut loaded,
            DELAY,
            &input,
            None,
            |_, _, _| {},
        );
        assert_ne!(expected, at_the_old_rate, "the rate is audible");
    }
}

#[test]
fn a_vst3_fakes_controls_survive_the_trip_unchanged() {
    let (_effect, controls, _log) =
        crate::vst3_host::fake_plugin::fake_effect_with_view((200, 100));
    let specs: Vec<ControlSpec> = controls.iter().map(ControlSpec::of).collect();
    assert!(!specs.is_empty());
    let mut bytes = Vec::new();
    link::send(&mut bytes, &specs).unwrap();
    let back: Vec<ControlSpec> = link::recv(&mut bytes.as_slice()).unwrap();
    let rebuilt: Vec<ControlSpec> = back.iter().map(|s| ControlSpec::of(&s.control())).collect();
    assert_eq!(rebuilt, specs);
}

/// What the engine would hand a slot at frame `at` of a song that plays at 120 BPM, ramps to
/// 150 between frames 20,000 and 40,000 (a tempo segment: `tempo_inc`), is seeked 7.3 beats
/// ahead at 60,000 and loops half a beat from 80,000 on, the loop's end falling inside calls.
/// Not one consistent song: the plugin only has to get the same values both ways.
pub(super) fn transport_at(at: usize) -> TransportInfo {
    const RAMP: (usize, usize) = (20_000, 40_000);
    let tempo_inc = 30.0 / (RAMP.1 - RAMP.0) as f64;
    let (tempo, inc) = match at {
        _ if at < RAMP.0 => (120.0, 0.0),
        _ if at < RAMP.1 => (120.0 + (at - RAMP.0) as f64 * tempo_inc, tempo_inc),
        _ => (150.0, 0.0),
    };
    let mut beats = at as f64 / f64::from(RATE) / 60.0 * tempo;
    if at >= 60_000 {
        beats += 7.3;
    }
    let (loop_start, loop_end) = if at >= 80_000 { (8.0, 8.5) } else { (0.0, 0.0) };
    if loop_end > loop_start {
        beats = loop_start + (beats - loop_start).rem_euclid(loop_end - loop_start);
    }
    TransportInfo {
        tempo_bpm: tempo as f32,
        tempo_inc: inc,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: true,
        song_pos_beats: beats,
        loop_start_beats: loop_start,
        loop_end_beats: loop_end,
        playhead_samples: (beats / tempo * 60.0 * f64::from(RATE)) as u64,
        frame_clock: at as u64,
        system_time_ns: at as i64 * 1_000,
        block_serial: at as u64,
        ..Default::default()
    }
}

pub(super) fn set_transport_at(effect: &mut Box<dyn Effect>, at: usize) {
    let transport = transport_at(at);
    effect.set_transport(&transport, transport.playhead_samples);
}

#[test]
fn a_sandboxed_wummsgeber_follows_tempo_changes_a_seek_and_mid_call_loop_wraps_exactly() {
    const DELAY: usize = 256;
    let source = bundled(
        "slimphonic_wummsgeber",
        "wummsgeber.clap",
        crate::BUNDLED_WUMMSGEBER_ID,
    );
    let input = signal(120_000);
    let mut reference = in_process_of(&source, None);
    let mut loaded = sandboxed_of(&source, DELAY as u32, None);
    let expected = assert_exact(
        &mut reference,
        &mut loaded,
        DELAY,
        &input,
        None,
        |e, at, _| set_transport_at(e, at),
    );
    // The duck follows the song: at one steady tempo from the start it is another sound.
    let steady = render(
        &mut in_process_of(&source, None).plugin,
        &input,
        &RAGGED,
        |e, at, _| {
            let transport = TransportInfo {
                frame_clock: at as u64,
                ..transport_at(0)
            };
            e.set_transport(&transport, 0);
        },
    );
    assert_ne!(expected, input, "the plugin changes the sound");
    assert_ne!(expected, steady, "the output depends on the transport");
}

/// A Compressor whose hidden "Sidechain" switch is on, as choosing a source sets it.
fn keyed_compressor_state(source: &PluginSource) -> SavedPluginState {
    let mut loaded = in_process_of(source, None);
    crate::effects::find_control(
        &loaded.controls,
        crate::effects::SIDECHAIN_FOLLOWS_SOURCE_PARAM,
    )
    .expect("the Compressor has the hidden Sidechain param")
    .value
    .set(1.0);
    let mut buffer = signal(64);
    crate::lock::as_audio_thread(|| loaded.plugin.process(&mut buffer, CHANNELS, RATE));
    loaded
        .native_gui
        .as_mut()
        .and_then(|gui| gui.save_state())
        .expect("the Compressor saves a state")
}

#[test]
fn a_sandboxed_compressor_keyed_by_a_sidechain_ducks_exactly_as_in_process() {
    const DELAY: usize = 256;
    let source = bundled(
        "slimphonic_compressor",
        "compressor.clap",
        crate::BUNDLED_COMPRESSOR_ID,
    );
    let state = keyed_compressor_state(&source);
    let frames = 60_000;
    let input: Vec<f32> = signal(frames).iter().map(|x| x * 0.25).collect();
    let key = signal(frames + 9_000)[9_000 * CHANNELS..].to_vec();
    let mut reference = in_process_of(&source, Some(&state));
    let mut loaded = sandboxed_of(&source, DELAY as u32, Some(&state));
    let expected = assert_exact(
        &mut reference,
        &mut loaded,
        DELAY,
        &input,
        Some(&key),
        |_, _, _| {},
    );
    let silent_key = vec![0.0; key.len()];
    let unkeyed = render_with(
        &mut in_process_of(&source, Some(&state)).plugin,
        &input,
        CHANNELS,
        Some(&silent_key),
        &RAGGED,
        |_, _, _| {},
    );
    assert_ne!(expected, unkeyed, "the output depends on the sidechain");
}

/// A note on every 6,000 frames, its note off 3,000 later, a pitch bend between them: the
/// events of the call `[at, at + frames)`, offsets from its start, in time order.
fn notes_in(at: usize, frames: usize, into: &mut Vec<TapEvent>) {
    into.clear();
    for t in at..at + frames {
        let (kind, a) = match t % 6_000 {
            0 => (TapKind::NoteOn, 100.0),
            1_500 => (TapKind::PitchBend, 10_000.0),
            3_000 => (TapKind::NoteOff, 64.0),
            _ => continue,
        };
        into.push(TapEvent {
            kind,
            key: 48 + (t / 6_000 % 24) as u8,
            channel: 0,
            note_id: -1,
            a,
            b: 0.0,
            offset_frames: (t - at) as u32,
            flags: 0,
        });
    }
}

#[test]
fn a_sandboxed_note_port_plugin_plays_the_notes_set_notes_handed_it_exactly() {
    // No bundled effect has a note port, so the Triadic Synth stands in, loaded as an effect
    // (`ClapEffect` takes any plugin): its output is the notes.
    const DELAY: usize = 256;
    let source = bundled(
        "slimphonic_triadic_synth",
        "triadic_synth.clap",
        crate::BUNDLED_TRIADIC_SYNTH_ID,
    );
    let input = vec![0.0; 60_000 * CHANNELS];
    let mut reference = in_process_of(&source, None);
    let mut loaded = sandboxed_of(&source, DELAY as u32, None);
    let mut notes = Vec::new();
    let expected = assert_exact(
        &mut reference,
        &mut loaded,
        DELAY,
        &input,
        None,
        |e, at, n| {
            set_transport_at(e, at);
            notes_in(at, n, &mut notes);
            e.set_notes(&notes);
        },
    );
    assert!(expected.iter().any(|x| *x != 0.0), "the notes sound");
}

/// The host child behind a main-thread half, stopped (SIGSTOP, on Windows suspended) until this
/// drops: it finishes nothing meanwhile, as a child the scheduler starves.
pub(super) struct StoppedChild(u32);

#[cfg(windows)]
#[link(name = "ntdll")]
unsafe extern "system" {
    fn NtSuspendProcess(process: std::os::windows::io::RawHandle) -> i32;
    fn NtResumeProcess(process: std::os::windows::io::RawHandle) -> i32;
}

impl StoppedChild {
    /// Returns once the child has stopped: `kill` returns before it does, and under load it
    /// could still finish a job.
    #[cfg(target_os = "linux")]
    pub(super) fn stop(id: u32) -> Self {
        let pid = id as i32;
        // SAFETY: a signal to our own child.
        assert_eq!(unsafe { libc::kill(pid, libc::SIGSTOP) }, 0);
        let mut status = 0;
        // SAFETY: our own child; `WUNTRACED` returns its stop without reaping it.
        assert_eq!(
            unsafe { libc::waitpid(pid, &mut status, libc::WUNTRACED) },
            pid
        );
        assert!(libc::WIFSTOPPED(status));
        Self(id)
    }

    #[cfg(windows)]
    pub(super) fn stop(id: u32) -> Self {
        assert_eq!(Self::call(id, NtSuspendProcess), 0);
        Self(id)
    }

    #[cfg(windows)]
    fn call(
        id: u32,
        call: unsafe extern "system" fn(std::os::windows::io::RawHandle) -> i32,
    ) -> i32 {
        use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_SUSPEND_RESUME};
        // SAFETY: our own child; a null handle (one that is gone) makes the call fail.
        unsafe {
            let process = OpenProcess(PROCESS_SUSPEND_RESUME, 0, id);
            let status = call(process);
            windows_sys::Win32::Foundation::CloseHandle(process);
            status
        }
    }

    pub(super) fn of<P>(loaded: &mut Instantiated<P>) -> Self {
        let gui = loaded
            .native_gui
            .as_deref_mut()
            .expect("a main-thread half");
        Self::stop(gui.as_sandboxed_mut().unwrap().host().id())
    }
}

/// A child killed meanwhile ignores it.
impl Drop for StoppedChild {
    fn drop(&mut self) {
        // SAFETY: as in `stop`.
        #[cfg(target_os = "linux")]
        unsafe {
            libc::kill(self.0 as i32, libc::SIGCONT)
        };
        #[cfg(windows)]
        Self::call(self.0, NtResumeProcess);
    }
}

fn note(kind: TapKind, key: u8) -> TapEvent {
    TapEvent {
        kind,
        key,
        channel: 0,
        note_id: -1,
        a: 100.0,
        b: 0.0,
        offset_frames: 0,
        flags: 0,
    }
}

/// The Triadic Synth (loaded as an effect, as above) holds a note whose note-off falls in calls
/// the full rings refused while its child was stopped. Once the child runs again, the next job
/// ends the note and resets the plugin, so the first frames it makes after the gap are silent.
#[test]
fn a_note_on_stalled_across_its_note_off_is_silent_one_block_after_the_child_recovers() {
    const DELAY: usize = 256;
    let source = bundled(
        "slimphonic_triadic_synth",
        "triadic_synth.clap",
        crate::BUNDLED_TRIADIC_SYNTH_ID,
    );
    let mut loaded = sandboxed_of(&source, DELAY as u32, None);
    let call = |effect: &mut Box<dyn Effect>, notes: &[TapEvent]| {
        let mut buffer = vec![0.0; DELAY * CHANNELS];
        crate::lock::as_audio_thread(|| {
            effect.set_notes(notes);
            effect.process(&mut buffer, CHANNELS, RATE);
        });
        buffer
    };
    let quiet = crate::plugin_sleep::is_quiet;
    call(&mut loaded.plugin, &[note(TapKind::NoteOn, 60)]);
    proxy(&mut loaded.plugin).settle();
    assert!(!quiet(&call(&mut loaded.plugin, &[])), "the note sounds");

    let stopped = StoppedChild::of(&mut loaded);
    let mut calls = 0;
    while proxy(&mut loaded.plugin).skipped_calls() == 0 {
        assert!(
            calls <= super::wire::RING_FRAMES / DELAY,
            "the rings never filled"
        );
        call(&mut loaded.plugin, &[]);
        calls += 1;
    }
    call(&mut loaded.plugin, &[note(TapKind::NoteOff, 60)]);
    call(&mut loaded.plugin, &[]);
    assert_eq!(
        proxy(&mut loaded.plugin).skipped_calls(),
        3,
        "the note-off was lost"
    );
    drop(stopped);
    proxy(&mut loaded.plugin).settle();

    // This call's job goes through; what it plays is the last refused call's frames (void).
    assert!(quiet(&call(&mut loaded.plugin, &[])));
    for i in 0..8 {
        proxy(&mut loaded.plugin).settle();
        assert!(
            quiet(&call(&mut loaded.plugin, &[])),
            "block {i} after the gap"
        );
    }
}

/// Calls refused while the child is stopped, then the job carrying the gap once it runs again:
/// the audio half allocates, frees and waits on nothing through either.
#[test]
fn a_discontinuity_allocates_frees_and_waits_on_nothing_on_the_audio_thread() {
    const FRAMES: usize = 256;
    let mut loaded = sandboxed(FRAMES as u32);
    let input = signal(FRAMES);
    let mut buffer = input.clone();
    let notes = [note(TapKind::NoteOn, 60), note(TapKind::NoteOff, 61)];
    let mut call = |effect: &mut Box<dyn Effect>| {
        buffer.copy_from_slice(&input);
        crate::lock::as_audio_thread(|| {
            effect.set_notes(&notes);
            effect.process(&mut buffer, CHANNELS, RATE);
        });
    };
    for _ in 0..8 {
        call(&mut loaded.plugin);
    }
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let stopped = StoppedChild::of(&mut loaded);
    let before = counts();
    let started = Instant::now();
    while proxy(&mut loaded.plugin).skipped_calls() < 3 {
        call(&mut loaded.plugin);
    }
    let refusing = started.elapsed();
    assert_eq!(counts(), before, "refused calls");
    drop(stopped);
    proxy(&mut loaded.plugin).settle();
    let before = counts();
    let started = Instant::now();
    for _ in 0..100 {
        call(&mut loaded.plugin);
    }
    assert_eq!(
        counts(),
        before,
        "the job carrying the gap and the calls after it"
    );
    let took = refusing + started.elapsed();
    assert!(took < Duration::from_secs(1), "a call waited: {took:?}");
}

/// `input` (`channels` a frame) through the sandboxed Saturation is the in-process output,
/// `DELAY` late.
fn assert_plays_as_in_process(channels: usize, input: &[f32]) {
    const DELAY: usize = 256;
    let expected = render_with(
        &mut in_process().plugin,
        input,
        channels,
        None,
        &RAGGED,
        |_, _, _| {},
    );
    let mut loaded = sandboxed(DELAY as u32);
    let got = render_with(
        &mut loaded.plugin,
        input,
        channels,
        None,
        &RAGGED,
        |e, _, _| proxy(e).settle(),
    );
    assert_shifted_with(channels, input, &expected, &got, DELAY, |t| t < DELAY);
}

#[test]
fn a_stream_of_three_channels_plays_its_first_two_through_the_plugin_as_in_process() {
    let stereo = signal(40_000);
    let input: Vec<f32> = stereo
        .as_chunks::<CHANNELS>()
        .0
        .iter()
        .flat_map(|[left, right]| [*left, *right, 0.5 * left])
        .collect();
    assert_plays_as_in_process(3, &input);
}

#[test]
fn a_one_channel_stream_plays_through_the_stereo_plugin_as_in_process() {
    let stereo = signal(40_000);
    let input: Vec<f32> = stereo
        .as_chunks::<CHANNELS>()
        .0
        .iter()
        .map(|[left, _]| *left)
        .collect();
    assert_plays_as_in_process(1, &input);
}

#[test]
fn transport_sidechain_and_notes_cross_without_allocating_freeing_or_waiting() {
    const FRAMES: usize = 256;
    let mut loaded = sandboxed(FRAMES as u32);
    let input = signal(FRAMES);
    let key = signal(FRAMES + 100)[100 * CHANNELS..].to_vec();
    let mut notes = Vec::with_capacity(8);
    notes_in(0, 6_001, &mut notes);
    for note in &mut notes {
        note.offset_frames %= FRAMES as u32;
    }
    let mut buffer = input.clone();
    let mut call = |effect: &mut Box<dyn Effect>, at: usize| {
        buffer.copy_from_slice(&input);
        let transport = transport_at(at);
        crate::lock::as_audio_thread(|| {
            effect.set_transport(&transport, transport.playhead_samples);
            effect.set_notes(&notes);
            effect.process_with_sidechain(&mut buffer, Some(&key), CHANNELS, RATE);
        });
    };
    for i in 0..8 {
        call(&mut loaded.plugin, i * FRAMES);
    }
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    let started = Instant::now();
    for i in 8..1_008 {
        call(&mut loaded.plugin, i * FRAMES);
    }
    assert_eq!(counts(), before);
    assert!(started.elapsed() < Duration::from_secs(2), "a call waited");
}

#[test]
fn a_full_event_ring_skips_the_call_counts_it_and_allocates_nothing() {
    const FRAMES: usize = 16;
    let mut loaded = sandboxed(FRAMES as u32);
    // A child that finishes nothing (dropping the main-thread half kills it): the ring of
    // notes fills.
    loaded.native_gui = None;
    let notes = vec![
        TapEvent {
            kind: TapKind::ControlChange,
            key: 1,
            channel: 0,
            note_id: -1,
            a: 64.0,
            b: 0.0,
            offset_frames: 0,
            flags: 0,
        };
        crate::note_input::NOTE_EVENT_ROOM
    ];
    let input = signal(FRAMES);
    let mut buffer = input.clone();
    let mut skipped = Vec::with_capacity(3);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    for _ in 0..3 {
        buffer.copy_from_slice(&input);
        crate::lock::as_audio_thread(|| {
            loaded.plugin.set_notes(&notes);
            loaded.plugin.process(&mut buffer, CHANNELS, RATE);
        });
        skipped.push(proxy(&mut loaded.plugin).skipped_calls());
    }
    assert_eq!(counts(), before);
    // One block's worth fits; the next ones find too little room and post nothing.
    assert_eq!(skipped, [0, 1, 2]);
    assert_eq!(buffer, input, "a skipped call plays its input");
}
