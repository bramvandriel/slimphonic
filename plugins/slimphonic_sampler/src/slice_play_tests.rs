//! Tests: slice playback in Slicer mode (key to slice, start, end, pitch, gain, Trigger, Play
//! Through, Loop off, Reverse off, latency 0), and Playback mode rendering as it did before
//! where nothing is stolen.

use super::*;
use crate::handoff_tests::{shaped_pcm, SERIAL};
use crate::slices_tests::set_settings;
use clap_test_host::TimedEvent::{Choke, Off, On};
use clap_test_host::{EventList, TestPlugin, TimedEvent};
use sample_asset::{SliceMethod, SliceTable, SLICE_FADE_OUT_SECS};

/// Stereo noise, the same every run: left and right differ.
pub(crate) fn noise_pcm(frames: u32) -> Vec<u8> {
    let mut bytes = CLAP_SAMPLER_SAMPLE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&frames.to_le_bytes());
    let mut seed = 0x2468_ace1u32;
    for _ in 0..frames * 2 {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        let v = ((seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5) * 0.5;
        bytes.extend_from_slice(&v.to_le_bytes());
    }
    bytes
}

/// A Sampler holding `pcm` with `params` set, installed by two silent blocks.
pub(crate) fn sampler(pcm: &[u8], params: &[(u32, f64)]) -> TestPlugin {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(params);
    assert!(plugin.load(pcm));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process(None, &mut l, &mut r, &[]);
    plugin.process(None, &mut l, &mut r, &[]);
    plugin
}

/// `blocks` 256-frame blocks, `events(block)` in each; both channels, one after the other.
pub(crate) fn render(
    plugin: &TestPlugin,
    blocks: usize,
    events: impl Fn(usize) -> Vec<TimedEvent>,
) -> (Vec<f32>, Vec<f32>) {
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for block in 0..blocks {
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_events(None, &mut l, &mut r, &EventList::new(&events(block)));
        left.extend_from_slice(&l);
        right.extend_from_slice(&r);
    }
    (left, right)
}

/// FNV-1a over every sample's bits.
pub(crate) fn hash(samples: &[f32]) -> u64 {
    samples.iter().fold(0xcbf2_9ce4_8422_2325, |h, s| {
        (h ^ u64::from(s.to_bits())).wrapping_mul(0x0100_0000_01b3)
    })
}

/// A Playback render through the old features: a forward loop with a crossfade, Play Start
/// and End, steals at Polyphony 3, releases through the envelope, a choke, Start Delay; on
/// Cubic only keys at or below the root (band copies arrive from a worker at a time that
/// varies), on Sinc keys above it too.
fn playback_hash(interpolation: f64, keys: [i16; 4]) -> u64 {
    playback_render_hash(&playback_sampler(interpolation), keys)
}

/// The Sampler `playback_hash` renders with.
pub(crate) fn playback_sampler(interpolation: f64) -> TestPlugin {
    sampler(
        &noise_pcm(24_000),
        &[
            (PARAM_INTERP_QUALITY, interpolation),
            (PARAM_POLYPHONY, 3.0),
            (PARAM_ENVELOPE_ACTIVE, 1.0),
            (PARAM_RELEASE, 30.0),
            (PARAM_LOOP_MODE, 1.0),
            (PARAM_LOOP_START, 0.3),
            (PARAM_LOOP_END, 0.6),
            (PARAM_LOOP_CROSSFADE, 0.2),
            (PARAM_PLAY_START, 0.1),
            (PARAM_PLAY_END, 0.9),
            (PARAM_START_DELAY, 1.0),
        ],
    )
}

/// `playback_hash`'s render of `plugin`.
pub(crate) fn playback_render_hash(plugin: &TestPlugin, keys: [i16; 4]) -> u64 {
    let (l, r) = render(plugin, 120, |block| match block {
        0 => vec![On(10, keys[0], 0.9), On(100, keys[1], 0.5)],
        3 => vec![On(7, keys[2], 0.7), On(200, keys[3], 1.0)],
        8 => vec![Off(30, keys[0]), Off(31, keys[1])],
        20 => vec![Choke(5, keys[2])],
        30 => vec![On(0, keys[0], 0.8), Off(128, keys[3])],
        60 => vec![Off(255, keys[0])],
        _ => vec![],
    });
    assert!(l.iter().any(|s| s.abs() > 0.01), "the render sounds");
    hash(&l) ^ hash(&r).rotate_left(1)
}

/// Per system: the platform's C maths library rounds the last bit differently.
pub(crate) fn pin(linux: u64, windows: u64) -> u64 {
    if cfg!(windows) {
        windows
    } else {
        linux
    }
}

/// With Polyphony 4 nothing is stolen: pinned on master `82d3243e`, before steals faded in
/// Playback mode (that code rendered Playback bit for bit as the Sampler before slice
/// playback existed, `0cb842e3`), so the fading steals change nothing a steal-free render plays.
#[test]
fn playback_mode_without_a_steal_renders_bit_for_bit_as_before_slice_playback() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let hash = |interpolation, keys| {
        let plugin = playback_sampler(interpolation);
        plugin.flush_values(&[(PARAM_POLYPHONY, 4.0)]);
        playback_render_hash(&plugin, keys)
    };
    assert_eq!(hash(1.0, [60, 55, 48, 57]), 0xe192_efed_d606_85dd);
    let pinned_sinc = pin(0xac51_1db0_51e1_635a, 0xe91e_203a_e546_fb6e);
    assert_eq!(hash(2.0, [60, 67, 72, 84]), pinned_sinc);
    assert_eq!(hash(0.0, [60, 64, 71, 50]), 0x9385_e19f_e405_25cc);
}

/// At Polyphony 3 the fourth key steals the first: re-pinned when a steal began to fade in
/// Playback mode too.
#[test]
fn playback_mode_with_a_steal_renders_as_pinned() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let cubic = playback_hash(1.0, [60, 55, 48, 57]);
    let sinc = playback_hash(2.0, [60, 67, 72, 84]);
    let none = playback_hash(0.0, [60, 64, 71, 50]);
    assert_eq!(cubic, 0x852a_e9af_eaf3_e8f6);
    assert_eq!(sinc, pin(0xf2b8_7c40_4441_ed7e, 0xd363_b6b2_b2de_dcaa));
    assert_eq!(none, 0x3ea4_976f_cabd_8579);
}

/// The first slice's key in every table here.
pub(crate) const BASE: i16 = 48;

/// The slice fade-out in frames at the test host's 48 kHz.
pub(crate) fn fade_out_frames() -> usize {
    (SLICE_FADE_OUT_SECS * 48_000.0).round() as usize
}

/// A Divisions table of `count` slices from key `BASE`.
pub(crate) fn divisions(count: u8) -> Vec<u8> {
    let mut table = SliceTable::default();
    table.set_method(SliceMethod::Divisions);
    let mut knobs = table.knobs();
    knobs.count = count;
    table.set_knobs(knobs);
    table.set_base_key(Some(BASE as u8));
    table.to_bytes()
}

/// A Slicer-mode Sampler holding `pcm`, sliced by `table`, with `params` set.
pub(crate) fn slicer(pcm: &[u8], table: &[u8], params: &[(u32, f64)]) -> TestPlugin {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    plugin.flush_values(params);
    assert!(set_settings(&plugin, table));
    assert!(plugin.load(pcm));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process(None, &mut l, &mut r, &[]);
    plugin
}

/// A second of 0.5 on both channels: no zero crossing, so no start moves.
pub(crate) fn level_pcm() -> Vec<u8> {
    shaped_pcm(48_000, |_| 0.5)
}

/// A rising ramp from 0.1 to 0.9 over a second.
pub(crate) fn ramp_at(frame: u32) -> f32 {
    0.1 + 0.8 * frame as f32 / 48_000.0
}

pub(crate) fn ramp_pcm() -> Vec<u8> {
    shaped_pcm(48_000, ramp_at)
}

pub(crate) fn audio_of(plugin: &TestPlugin) -> &AudioState {
    // SAFETY: nothing processes this instance while a test reads it.
    unsafe { super::Plugin::audio_of(plugin.ptr()) }
}

/// The largest step between two neighbouring samples of `out[range]`.
pub(crate) fn largest_step(out: &[f32], range: std::ops::Range<usize>) -> f32 {
    out[range]
        .windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// A slice of 0.5 fading to silence over the slice fade-out never steps by more than the
/// fade's own slope (with a little room for rounding).
pub(crate) fn fade_slope() -> f32 {
    0.5 / fade_out_frames() as f32 * 1.01
}

#[test]
fn a_slice_starts_on_its_own_frame() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&noise_pcm(48_000), &divisions(4), &[]);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_timed(None, &mut l, &mut r, &[On(100, BASE + 1, 1.0)]);
    assert!(
        l[..100].iter().chain(&r[..100]).all(|&s| s == 0.0),
        "silent before frame 100"
    );
    assert!(
        l[100..].iter().any(|s| s.abs() > 0.001),
        "sounds from frame 100"
    );
}

#[test]
fn mid_block_slice_events_match_a_block_split_at_their_frames() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let new = || {
        slicer(
            &noise_pcm(48_000),
            &divisions(4),
            &[(PARAM_SLICE_TRIGGER, 1.0)],
        )
    };
    let (whole, split) = clap_test_host::whole_and_split(
        new,
        &[On(0, BASE, 0.8)],
        &[On(40, BASE + 2, 0.6), Off(90, BASE), On(170, BASE + 3, 1.0)],
    );
    assert_eq!(whole, split);
}

#[test]
fn a_slice_ends_at_the_next_slices_start_after_a_fade() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // Envelope off: the fixed slice fade (with it on, the fade is Release).
    let plugin = slicer(&level_pcm(), &divisions(4), &[(PARAM_ENVELOPE_ACTIVE, 0.0)]);
    let (l, _) = render(&plugin, 60, |b| {
        if b == 0 {
            vec![On(0, BASE, 1.0)]
        } else {
            vec![]
        }
    });
    let fade = fade_out_frames();
    assert!(l[1_000..12_000 - fade]
        .iter()
        .all(|s| (s - 0.5).abs() < 1e-4));
    assert!(
        l[12_000 - fade / 2] > 0.1 && l[12_000 - fade / 2] < 0.4,
        "inside the fade"
    );
    assert!(largest_step(&l, 11_000..12_100) <= fade_slope());
    assert!(
        l[12_000..].iter().all(|&s| s == 0.0),
        "silent from the next start"
    );
    assert_eq!(audio_of(&plugin).voice_pool.active_voice_count(), 0);
}

/// A One-shot slice of 12,000 frames fades out over Release with the Envelope on, over the
/// fixed slice fade with it off; Release read at the note-on moves no sounding voice.
#[test]
fn a_one_shot_slice_fades_out_over_release_with_the_envelope_on() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    for (envelope, release_ms, fade) in [(1.0, 10.0, 480), (1.0, 100.0, 4_800), (0.0, 100.0, 96)] {
        let plugin = slicer(
            &level_pcm(),
            &divisions(4),
            &[
                (PARAM_ENVELOPE_ACTIVE, envelope),
                (PARAM_RELEASE, release_ms),
            ],
        );
        let (l, _) = render(&plugin, 60, |b| match b {
            0 => vec![On(0, BASE, 1.0)],
            // Turned while the slice plays: this voice keeps its fade.
            8 => vec![TimedEvent::Param(0, PARAM_RELEASE, 1_000.0)],
            _ => vec![],
        });
        let starts = (1_000..12_000)
            .find(|&i| (l[i] - 0.5).abs() > 2e-5)
            .unwrap();
        assert!(
            starts.abs_diff(12_000 - fade) <= 2,
            "Release {release_ms} ms, Envelope {envelope}: fade starts at {starts}"
        );
        assert!(
            l[12_000..].iter().all(|&s| s == 0.0),
            "silent at the slice end"
        );
    }
    // Step +12 plays the slice at double speed, 6,000 output frames: a Release of 1,000 ms is
    // clamped to the slice less its 24-frame fade in, so the fade starts as the fade in ends.
    let plugin = slicer(
        &level_pcm(),
        &divisions(4),
        &[
            (PARAM_ENVELOPE_ACTIVE, 1.0),
            (PARAM_RELEASE, 1_000.0),
            (PARAM_COARSE_TUNE, 12.0),
        ],
    );
    let (l, _) = render(&plugin, 60, |b| {
        if b == 0 {
            vec![On(0, BASE, 1.0)]
        } else {
            vec![]
        }
    });
    let peak = l[..6_000].iter().fold(0.0f32, |m, s| m.max(s.abs()));
    assert!(
        peak > 0.49,
        "the fade starts at frame 24, not before the slice: {peak}"
    );
    assert!(
        l[6_001..].iter().all(|&s| s == 0.0),
        "silent at the slice end"
    );
}

#[test]
fn play_through_ends_at_play_end_with_a_fade() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(
        &level_pcm(),
        &divisions(4),
        &[(PARAM_PLAY_THROUGH, 1.0), (PARAM_PLAY_END, 0.75)],
    );
    let (l, _) = render(&plugin, 160, |b| {
        if b == 0 {
            vec![On(0, BASE, 1.0)]
        } else {
            vec![]
        }
    });
    // Play End moved: Divisions slices the region 0..0.75 in four.
    assert!(
        l[1_000..30_000].iter().all(|s| (s - 0.5).abs() < 1e-4),
        "past the next start"
    );
    assert!(largest_step(&l, 35_000..36_100) <= fade_slope());
    assert!(
        l[36_000 - fade_out_frames() / 2] < 0.4,
        "a fade before Play End"
    );
    assert!(
        l[36_000..].iter().all(|&s| s == 0.0),
        "silent from Play End"
    );
}

/// Play Through switched off at `at` frames (a Param event inside its block) while a slice
/// struck with it on sounds: the left channel.
fn play_through_switched_off_at(at: usize) -> Vec<f32> {
    let plugin = slicer(&level_pcm(), &divisions(4), &[(PARAM_PLAY_THROUGH, 1.0)]);
    render(&plugin, 160, |b| match b {
        0 => vec![On(0, BASE, 1.0)],
        b if b == at / 256 => vec![TimedEvent::Param(
            (at % 256) as u32,
            PARAM_PLAY_THROUGH,
            0.0,
        )],
        _ => vec![],
    })
    .0
}

#[test]
fn switching_play_through_off_fades_a_slice_past_its_own_end_and_ends_one_inside_it_there() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let fade = fade_out_frames();
    // Past the slice's own end (12 000): silent within the fade after the event, no click.
    let l = play_through_switched_off_at(20_480 + 100);
    assert!(
        l[1_000..20_580].iter().all(|s| (s - 0.5).abs() < 1e-4),
        "sound up to the event"
    );
    assert!(largest_step(&l, 20_500..20_700 + fade) <= fade_slope());
    assert!(
        l[20_580 + fade + 2..].iter().all(|&s| s == 0.0),
        "silent after the fade"
    );
    // Still inside it: plays on to its own end and fades there.
    let l = play_through_switched_off_at(5_000);
    assert!(l[1_000..11_000].iter().all(|s| (s - 0.5).abs() < 1e-4));
    assert!(largest_step(&l, 11_000..12_100) <= fade_slope());
    assert!(
        l[12_000..].iter().all(|&s| s == 0.0),
        "silent from its own end"
    );
}

#[test]
fn a_one_shot_slice_ignores_its_note_off() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&level_pcm(), &divisions(4), &[]);
    let (l, _) = render(&plugin, 50, |b| match b {
        0 => vec![On(0, BASE, 1.0)],
        4 => vec![Off(0, BASE)],
        _ => vec![],
    });
    assert!(l[1_000..11_000].iter().all(|s| (s - 0.5).abs() < 1e-4));
}

#[test]
fn a_gate_slice_releases_through_the_envelope() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // Release 10 ms: 480 frames from the note-off at 1024.
    let plugin = slicer(
        &level_pcm(),
        &divisions(4),
        &[(PARAM_SLICE_TRIGGER, 1.0), (PARAM_ENVELOPE_ACTIVE, 1.0)],
    );
    let (l, _) = render(&plugin, 20, |b| match b {
        0 => vec![On(0, BASE, 1.0)],
        4 => vec![Off(0, BASE)],
        _ => vec![],
    });
    assert!((l[1_000] - 0.5).abs() < 1e-4, "held");
    assert!(l[1_024 + 240] > 0.05, "still releasing halfway");
    assert!(l[1_024 + 600..].iter().all(|&s| s == 0.0), "released");
}

#[test]
fn a_gate_slice_with_the_envelope_off_fades_over_the_slice_fade() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(
        &level_pcm(),
        &divisions(4),
        &[(PARAM_SLICE_TRIGGER, 1.0), (PARAM_ENVELOPE_ACTIVE, 0.0)],
    );
    let (l, _) = render(&plugin, 20, |b| match b {
        0 => vec![On(0, BASE, 1.0)],
        4 => vec![Off(0, BASE)],
        _ => vec![],
    });
    assert!((l[1_023] - 0.5).abs() < 1e-4, "held up to the note-off");
    assert!(largest_step(&l, 1_000..1_200) <= fade_slope());
    assert!(l[1_024 + fade_out_frames()..].iter().all(|&s| s == 0.0));
}

/// Slice 2 of a Manual table at -6 dB and +12: half as loud and twice as fast, so it ends
/// in half its length. Root and Key track would put key 49 eleven semitones under the root.
#[test]
fn each_slice_plays_at_its_own_gain_and_pitch() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut table = SliceTable::default();
    table.set_method(SliceMethod::Manual);
    table.add_point(0.5);
    table.set_base_key(Some(BASE as u8));
    let second = table.resolve(&[], 1.0, 120.0, 0.0, 1.0).slices[1];
    table.set_slice_gain(&second, -6.0);
    let second = table.resolve(&[], 1.0, 120.0, 0.0, 1.0).slices[1];
    table.set_slice_pitch(&second, 12.0);
    let plugin = slicer(&level_pcm(), &table.to_bytes(), &[]);
    let (l, _) = render(&plugin, 60, |b| {
        if b == 0 {
            vec![On(0, BASE + 1, 1.0)]
        } else {
            vec![]
        }
    });
    let half = 0.5 * decibel::db_to_gain(-6.0);
    assert!(
        l[1_000..11_000].iter().all(|s| (s - half).abs() < 1e-4),
        "{}",
        l[1_000]
    );
    assert!(
        l[12_000..].iter().all(|&s| s == 0.0),
        "24 000 frames at twice the speed"
    );
    // The first slice is untouched.
    let (l, _) = render(&plugin, 100, |b| {
        if b == 0 {
            vec![On(0, BASE, 1.0)]
        } else {
            vec![]
        }
    });
    assert!((l[20_000] - 0.5).abs() < 1e-4);
}

#[test]
fn a_slice_does_not_wrap_with_the_loop_on_forward() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(
        &ramp_pcm(),
        &divisions(4),
        &[
            (PARAM_LOOP_MODE, 1.0),
            (PARAM_LOOP_START, 0.0),
            (PARAM_LOOP_END, 0.1),
        ],
    );
    let (l, _) = render(&plugin, 60, |b| {
        if b == 0 {
            vec![On(0, BASE, 1.0)]
        } else {
            vec![]
        }
    });
    // Past the loop's end (4 800) the ramp goes on rising.
    assert!((l[9_000] - ramp_at(9_000)).abs() < 1e-3, "{}", l[9_000]);
    assert!(l[12_000..].iter().all(|&s| s == 0.0));
    assert_eq!(audio_of(&plugin).voice_pool.active_voice_count(), 0);
}

/// A rising ramp: forward, the slice's first frames are near 0; reversed they would be near
/// the top.
#[test]
fn slicer_mode_plays_forward_with_the_reverse_param_on() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&ramp_pcm(), &divisions(4), &[(PARAM_REVERSE, 1.0)]);
    let (l, _) = render(&plugin, 4, |b| {
        if b == 0 {
            vec![On(0, BASE, 1.0)]
        } else {
            vec![]
        }
    });
    assert!((l[480] - ramp_at(480)).abs() < 1e-3, "{}", l[480]);
    assert!(!audio_of(&plugin).asset.edits().reverse);
}

#[test]
fn latency_is_0_in_slicer_mode_with_stretch_and_keys_keep_tempo_on() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&[(PARAM_STRETCH, 1.0), (PARAM_KEYS_KEEP_TEMPO, 1.0)]);
    assert!(plugin.latency().unwrap() > 0, "Playback mode pays it");
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    assert_eq!(plugin.latency(), Some(0));
}

#[test]
fn a_key_without_a_slice_is_silent() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&level_pcm(), &divisions(4), &[]);
    let (l, _) = render(&plugin, 4, |b| {
        if b == 0 {
            vec![On(0, BASE + 4, 1.0), On(0, BASE - 1, 1.0), On(0, 60, 1.0)]
        } else {
            vec![]
        }
    });
    assert!(l.iter().all(|&s| s == 0.0));
    assert_eq!(audio_of(&plugin).voice_pool.active_voice_count(), 0);
}

#[test]
fn a_table_edit_between_two_notes_changes_the_second_note_only() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&level_pcm(), &divisions(4), &[]);
    let (first, _) = render(&plugin, 10, |b| {
        if b == 0 {
            vec![On(0, BASE, 1.0)]
        } else {
            vec![]
        }
    });
    // Two slices now: the first ends at 24 000, not 12 000.
    assert!(set_settings(&plugin, &divisions(2)));
    let (rest, _) = render(&plugin, 200, |b| {
        if b == 50 {
            vec![On(0, BASE, 1.0)]
        } else {
            vec![]
        }
    });
    let l = [first, rest].concat();
    assert!(
        l[12_000..60 * 256].iter().all(|&s| s == 0.0),
        "the first kept its end"
    );
    let second = 60 * 256;
    assert!(
        (l[second + 20_000] - 0.5).abs() < 1e-4,
        "the second plays the new one"
    );
    assert!(l[second + 24_000..].iter().all(|&s| s == 0.0));
}

#[test]
fn process_with_slices_playing_neither_allocates_nor_frees() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(
        &noise_pcm(48_000),
        &divisions(16),
        &[(PARAM_SLICE_TRIGGER, 1.0), (PARAM_POLYPHONY, 4.0)],
    );
    let blocks: Vec<EventList> = (0..32)
        .map(|b| {
            let key = BASE + (b % 16) as i16;
            EventList::new(&[
                On(0, key, 1.0),
                On(10, key + 1, 0.5),
                Off(100, key),
                Choke(150, key + 2),
                Off(200, key + 1),
            ])
        })
        .collect();
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    for events in &blocks {
        plugin.process_events(None, &mut l, &mut r, events);
    }
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    for events in &blocks {
        plugin.process_events(None, &mut l, &mut r, events);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "no allocation");
    assert_eq!(alloc_counter::thread_free_count(), frees, "no free");
}
