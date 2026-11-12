//! A sandboxed effect against the same plugin in-process: the output is the in-process output
//! one pipeline delay late, the controls are the same, and the audio half allocates and waits
//! on nothing. The child is this test binary re-run (`tests::host_child_entry`).

use super::link::{self, ControlSpec};
use super::proxy::SandboxedEffect;
use super::tests::prefs_with_sandbox_on;
use super::wire::CHANNELS;
use super::{hosting_for, instantiate_effect, Hosting, Policy};
use crate::audio::test_signal;
use crate::effects::Effect;
use crate::plugin_source::{Instantiated, PluginSource};
use std::time::{Duration, Instant};

const RATE: u32 = 48_000;

fn saturation() -> PluginSource {
    PluginSource::clap(
        &crate::plugin_library::bundled_clap("slimphonic_saturation", "saturation.clap"),
        crate::BUNDLED_SATURATION_ID,
    )
}

fn in_process() -> Instantiated<Box<dyn Effect>> {
    instantiate_effect(
        &saturation(),
        "Saturation",
        RATE,
        None,
        Hosting::InProcess,
        None,
    )
    .expect("Saturation loads in-process")
}

/// Saturation through the app's load path, sent out of process by the test policy.
fn sandboxed(delay: u32) -> Instantiated<Box<dyn Effect>> {
    let source = saturation();
    let hosting = hosting_for(
        &source,
        &prefs_with_sandbox_on(&source),
        Policy::IncludeBundled,
    );
    assert_eq!(hosting, Hosting::Sandboxed);
    instantiate_effect(&source, "Saturation", RATE, None, hosting, Some(delay))
        .expect("Saturation loads in a host child")
}

fn proxy(effect: &mut Box<dyn Effect>) -> &mut SandboxedEffect {
    effect
        .as_any_mut()
        .downcast_mut::<SandboxedEffect>()
        .expect("a sandboxed effect")
}

/// Loud enough to drive the saturation, and a different signal on each channel.
fn signal(frames: usize) -> Vec<f32> {
    (0..frames)
        .flat_map(|i| {
            [
                2.0 * test_signal::frame(i),
                2.0 * test_signal::frame(i + 5_000),
            ]
        })
        .collect()
}

/// `input` through `effect` in calls of `calls`' sizes, round and round; `before` runs before
/// each call with the frame it starts at.
fn render(
    effect: &mut Box<dyn Effect>,
    input: &[f32],
    calls: &[usize],
    mut before: impl FnMut(&mut Box<dyn Effect>, usize),
) -> Vec<f32> {
    let mut out = Vec::with_capacity(input.len());
    let mut at = 0;
    for &frames in calls.iter().cycle() {
        if at * CHANNELS >= input.len() {
            break;
        }
        let end = (at + frames).min(input.len() / CHANNELS);
        let mut buffer = input[at * CHANNELS..end * CHANNELS].to_vec();
        before(effect, at);
        crate::lock::as_audio_thread(|| effect.process(&mut buffer, CHANNELS, RATE));
        out.extend_from_slice(&buffer);
        at = end;
    }
    out
}

/// Asserts frame `t` of `sandboxed` is the input where `void(t)`, else the in-process output
/// `delay` frames earlier.
fn assert_shifted(
    input: &[f32],
    in_process: &[f32],
    sandboxed: &[f32],
    delay: usize,
    void: impl Fn(usize) -> bool,
) {
    let frame = |s: &[f32], t: usize| [s[t * CHANNELS], s[t * CHANNELS + 1]];
    for t in 0..input.len() / CHANNELS {
        let want = if void(t) {
            frame(input, t)
        } else {
            frame(in_process, t - delay)
        };
        assert_eq!(
            frame(sandboxed, t).map(f32::to_bits),
            want.map(f32::to_bits),
            "frame {t}"
        );
    }
}

#[test]
fn a_sandboxed_saturation_plays_the_in_process_output_one_pipeline_delay_late() {
    for calls in [&[64][..], &[256], &[37, 256, 200]] {
        let delay = *calls.iter().max().unwrap();
        let input = signal(300 * delay);
        let mut reference = in_process();
        let expected = render(&mut reference.plugin, &input, calls, |_, _| {});
        assert_ne!(expected, input, "the plugin changes the sound");
        let mut loaded = sandboxed(delay as u32);
        // Waiting for the child before each call stands in for real time's slack.
        let got = render(&mut loaded.plugin, &input, calls, |e, _| proxy(e).settle());
        assert_shifted(&input, &expected, &got, delay, |t| t < delay);
        let proxy = proxy(&mut loaded.plugin);
        assert_eq!(
            (proxy.late_frames(), proxy.skipped_calls()),
            (0, 0),
            "{calls:?}"
        );
    }
}

#[test]
fn a_reset_mid_stream_plays_the_frames_in_flight_as_input_then_the_reset_plugin_exactly() {
    const DELAY: usize = 256;
    const RESET_AT: usize = 100 * DELAY;
    let input = signal(300 * DELAY);
    let reset_at = |effect: &mut Box<dyn Effect>, at: usize| {
        if at == RESET_AT {
            effect.reset();
        }
    };
    let mut reference = in_process();
    let expected = render(&mut reference.plugin, &input, &[DELAY], reset_at);
    let mut loaded = sandboxed(DELAY as u32);
    let got = render(&mut loaded.plugin, &input, &[DELAY], |e, at| {
        proxy(e).settle();
        reset_at(e, at);
    });
    assert_shifted(&input, &expected, &got, DELAY, |t| {
        t < DELAY || (RESET_AT..RESET_AT + DELAY).contains(&t)
    });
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
    proxy(&mut loaded.plugin).host().kill();
    let started = Instant::now();
    for _ in 0..1_000 {
        call(&mut loaded.plugin, &mut buffer);
    }
    assert!(started.elapsed() < Duration::from_secs(1), "a call waited");
    assert_eq!(counts(), before, "with the child gone");
    assert_eq!(buffer, input, "a gone child's frames play as input");
}

#[test]
fn the_instantiate_reply_lists_the_same_controls_and_latency_as_an_in_process_load() {
    let mut reference = in_process();
    let loaded = sandboxed(256);
    let specs = |controls: &[crate::effects::EffectControl]| {
        controls.iter().map(ControlSpec::of).collect::<Vec<_>>()
    };
    assert!(!reference.controls.is_empty());
    assert_eq!(specs(&loaded.controls), specs(&reference.controls));
    let gui = reference
        .native_gui
        .as_mut()
        .expect("a CLAP main-thread half");
    assert_eq!(loaded.facts.latency, gui.query_latency());
    // A saved state crosses too and is taken.
    let state = gui.save_state().expect("Saturation saves a state");
    let source = saturation();
    let prefs = prefs_with_sandbox_on(&source);
    let hosting = hosting_for(&source, &prefs, Policy::IncludeBundled);
    let with_state = instantiate_effect(&source, "Saturation", RATE, Some(&state), hosting, None)
        .expect("Saturation loads with its state");
    assert!(!with_state.state_refused);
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
