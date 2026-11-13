//! A CLAP effect's ports against the track stream through the real host (`plugin_channels`,
//! the one rule): the fake plugin declares mono and stereo ports and writes twice its main
//! input on every output channel, so the exact output shows what each port channel heard.

use super::fake_plugin::{fake_effect_sized, FakeState};
use super::*;

const FRAMES: usize = 64;
const RATE: u32 = 48_000;
const MONO_MAIN: (u32, u32) = (1, CLAP_AUDIO_PORT_IS_MAIN);
const STEREO_MAIN: (u32, u32) = (2, CLAP_AUDIO_PORT_IS_MAIN);

fn effect(port_in: (u32, u32), port_out: (u32, u32)) -> Box<dyn Effect> {
    let state = Arc::new(FakeState::default());
    state.answers.lock_ignore_poison().push(c"clap.audio-ports");
    *state.ports_in.lock_ignore_poison() = vec![port_in];
    *state.ports_out.lock_ignore_poison() = vec![port_out];
    fake_effect_sized(state, "Fake FX", FRAMES).0
}

fn process(effect: &mut Box<dyn Effect>, buffer: &mut [f32], channels: usize) {
    crate::audio_role::run_as_audio_role(|| effect.process(buffer, channels, RATE));
}

/// A ramp on the left, a constant on the right: every frame's pair differs, and every sum
/// and mean is exact in `f32`.
fn stereo_input() -> Vec<f32> {
    (0..FRAMES).flat_map(|f| [f as f32 / 64.0, 0.5]).collect()
}

#[test]
fn a_mono_effect_hears_the_mean_of_left_and_right_and_its_output_fills_both_channels() {
    let mut effect = effect(MONO_MAIN, MONO_MAIN);
    let input = stereo_input();
    let mut buffer = input.clone();
    process(&mut effect, &mut buffer, 2);
    let expected: Vec<f32> = input
        .as_chunks::<2>()
        .0
        .iter()
        .flat_map(|[left, right]| {
            let out = 2.0 * ((left + right) * 0.5);
            [out, out]
        })
        .collect();
    assert_eq!(buffer, expected);
}

#[test]
fn a_mono_in_stereo_out_effect_hears_the_mean_and_writes_its_left_and_right() {
    let mut effect = effect(MONO_MAIN, STEREO_MAIN);
    let input = stereo_input();
    let mut buffer = input.clone();
    process(&mut effect, &mut buffer, 2);
    // The fake writes its one input channel on both outputs.
    let expected: Vec<f32> = input
        .as_chunks::<2>()
        .0
        .iter()
        .flat_map(|[left, right]| {
            let out = 2.0 * ((left + right) * 0.5);
            [out, out]
        })
        .collect();
    assert_eq!(buffer, expected);
}

#[test]
fn a_stereo_effect_on_a_one_channel_stream_hears_the_same_frame_in_both_channels() {
    let mut effect = effect(STEREO_MAIN, STEREO_MAIN);
    let input: Vec<f32> = (0..FRAMES).map(|f| f as f32 / 64.0).collect();
    let mut buffer = input.clone();
    process(&mut effect, &mut buffer, 1);
    let doubled: Vec<f32> = input.iter().map(|x| 2.0 * x).collect();
    let ports = effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .expect("a CLAP effect")
        .ports();
    assert_eq!(ports.output_channel(0, 0)[..FRAMES], doubled[..], "left");
    assert_eq!(
        ports.output_channel(0, 1)[..FRAMES],
        doubled[..],
        "right: this frame, not the next"
    );
    assert_eq!(buffer, doubled, "the mean of left and right");
}
