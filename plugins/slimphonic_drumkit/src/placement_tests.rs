//! A layer's own pan and width (SFZ's order: pan, then width) against a note's own Pan, which
//! places the voice after them (SFZ's `position`), through the real C ABI.

use super::layer_tests::{kit, layer, load, shaped_wav, temp_dir};
use super::*;
use clap_abi::CLAP_NOTE_EXPRESSION_PAN as PAN;
use clap_test_host::TestPlugin;
use clap_test_host::TimedEvent::{self, Choke, Expression, Off, On};

const BLOCK: usize = 4096;
const KEY: i16 = FIRST_PAD_NOTE as i16;
/// Past a pan ramp (5 ms is 240 frames at 48 kHz).
const SETTLED: usize = 1300;

/// A second of 16-bit stereo at 48 kHz whose channels differ and never sit still.
fn sines_wav(dir: &std::path::Path) -> String {
    let path = dir.join("sines.wav");
    let frames = 48_000u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + frames * 4).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    for field in [1u16, 2] {
        bytes.extend_from_slice(&field.to_le_bytes());
    }
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&192_000u32.to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(frames * 4).to_le_bytes());
    for i in 0..frames {
        let t = i as f32 / 48_000.0;
        let left = 0.4 * (std::f32::consts::TAU * 440.0 * t).sin();
        let right = 0.4 * (std::f32::consts::TAU * 330.0 * t + 1.0).sin();
        for v in [left, right] {
            bytes.extend_from_slice(&((v * i16::MAX as f32).round() as i16).to_le_bytes());
        }
    }
    std::fs::write(&path, bytes).unwrap();
    path.to_str().unwrap().to_string()
}

fn placed(path: &str, pan: f32, width: f32) -> ClapDrumkitLayer {
    ClapDrumkitLayer {
        pan,
        width,
        ..layer(path)
    }
}

fn run(plugin: &TestPlugin, events: &[TimedEvent]) -> (Vec<f32>, Vec<f32>) {
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process_timed(None, &mut l, &mut r, events);
    (l, r)
}

/// One block of a note on a kit of one layer.
fn play(path: &str, pan: f32, width: f32, events: &[TimedEvent]) -> (Vec<f32>, Vec<f32>) {
    play_layer(placed(path, pan, width), events)
}

fn play_layer(layer: ClapDrumkitLayer, events: &[TimedEvent]) -> (Vec<f32>, Vec<f32>) {
    let plugin = kit();
    load(&plugin, 0, &[layer]);
    let mut all = vec![On(0, KEY, 1.0)];
    all.extend_from_slice(events);
    run(&plugin, &all)
}

/// `block` put through `pan`'s balance, then mid and side scaled by `width`: the placement's
/// formula applied to a neutral render.
fn placed_by_formula(block: &(Vec<f32>, Vec<f32>), pan: f32, width: f32) -> (Vec<f32>, Vec<f32>) {
    let (gain_l, gain_r) = note_expression::balance_gains(pan);
    let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
    for (&l, &r) in block.0.iter().zip(&block.1) {
        let (l, r) = (l * gain_l, r * gain_r);
        let (mid, side) = (0.5 * (l + r), 0.5 * (l - r) * width);
        out_l.push(mid + side);
        out_r.push(mid - side);
    }
    (out_l, out_r)
}

fn assert_close(
    got: &(Vec<f32>, Vec<f32>),
    want: &(Vec<f32>, Vec<f32>),
    tolerance: f32,
    what: &str,
) {
    for i in 0..BLOCK {
        assert!(
            (got.0[i] - want.0[i]).abs() < tolerance && (got.1[i] - want.1[i]).abs() < tolerance,
            "{what} frame {i}: {} {} vs {} {}",
            got.0[i],
            got.1[i],
            want.0[i],
            want.1[i]
        );
    }
}

// A valid old-versus-new check: the old code ran the same formula on the pool's sum, and the
// pad chain at its default settings is linear, so baking before the voices changes nothing.
#[test]
fn a_placed_layer_matches_pan_then_width_on_the_sum() {
    let dir = temp_dir("placed_sum");
    let path = sines_wav(&dir);
    let base = play(&path, 0.0, 1.0, &[]);
    for (pan, width) in [(0.6, 0.5), (0.6, -1.0), (-0.6, -1.0), (-0.6, 0.5)] {
        let got = play(&path, pan, width, &[]);
        assert_close(
            &got,
            &placed_by_formula(&base, pan, width),
            1e-6,
            &format!("{pan} {width}"),
        );
    }
}

#[test]
fn a_hard_left_note_stays_hard_left_at_any_width() {
    let dir = temp_dir("hard_left");
    let path = sines_wav(&dir);
    for width in [1.0, 0.0, -1.0, 0.5] {
        for pan in [0.0, 0.6, -0.6] {
            let (left, right) = play(&path, pan, width, &[Expression(0, KEY, PAN, 0.0)]);
            assert!(
                right[SETTLED..].iter().all(|&s| s == 0.0),
                "width {width} pan {pan}: right"
            );
            assert!(
                left[SETTLED..].iter().any(|&s| s != 0.0),
                "width {width} pan {pan}: left"
            );
        }
    }
}

#[test]
fn a_note_pan_back_to_centre_restores_the_layer_placement() {
    let dir = temp_dir("pan_back");
    let path = sines_wav(&dir);
    let plain = play(&path, 0.6, 0.5, &[]);
    let swung = play(
        &path,
        0.6,
        0.5,
        &[
            Expression(100, KEY, PAN, 0.0),
            Expression(700, KEY, PAN, 0.5),
        ],
    );
    assert_ne!(swung.1[600], plain.1[600], "the swing is heard");
    assert_eq!(swung.0[SETTLED..], plain.0[SETTLED..]);
    assert_eq!(swung.1[SETTLED..], plain.1[SETTLED..]);
}

#[test]
fn layers_of_one_file_with_different_widths_each_keep_theirs() {
    let dir = temp_dir("two_widths");
    let path = sines_wav(&dir);
    let plugin = kit();
    load(
        &plugin,
        0,
        &[
            ClapDrumkitLayer {
                hivel: 63,
                ..placed(&path, 0.0, 0.0)
            },
            ClapDrumkitLayer {
                lovel: 64,
                ..placed(&path, 0.0, 1.0)
            },
        ],
    );
    let soft = run(&plugin, &[On(0, KEY, 0.2)]);
    run(&plugin, &[Choke(0, KEY)]);
    let loud = run(&plugin, &[On(0, KEY, 1.0)]);
    assert_eq!(soft.0, soft.1, "width 0 is mono");
    assert_ne!(loud.0, loud.1, "width 1 keeps the stereo image");
}

#[test]
fn activate_keeps_a_layers_placement() {
    let dir = temp_dir("activate");
    let path = sines_wav(&dir);
    let plugin = kit();
    load(&plugin, 0, &[placed(&path, 0.6, 0.5)]);
    let before = run(&plugin, &[On(0, KEY, 1.0)]);
    let p = plugin.ptr();
    // SAFETY: the host's restart cycle, as `go_offline` does it.
    unsafe {
        ((*p).stop_processing)(p);
        ((*p).deactivate)(p);
        assert!(((*p).activate)(p, 48_000.0, 1, 512));
        assert!(((*p).start_processing)(p));
    }
    assert_eq!(run(&plugin, &[On(0, KEY, 1.0)]), before);
}

#[test]
fn a_state_reload_keeps_the_placement() {
    let dir = temp_dir("reload");
    let path = sines_wav(&dir);
    let plugin = kit();
    load(&plugin, 0, &[placed(&path, -0.6, 0.5)]);
    let before = run(&plugin, &[On(0, KEY, 1.0)]);
    let reloaded = kit();
    assert!(reloaded.load(&plugin.save().unwrap()));
    assert_eq!(run(&reloaded, &[On(0, KEY, 1.0)]), before);
}

#[test]
fn a_block_cut_at_an_expression_frame_renders_as_the_whole_block_on_a_placed_layer() {
    let dir = temp_dir("placed_split");
    let path = sines_wav(&dir);
    let at = 1500u32;
    let events = |at: u32| {
        vec![
            On(0, KEY, 1.0),
            Expression(at, KEY, PAN, 0.2),
            Expression(at + 700, KEY, PAN, 0.5),
        ]
    };
    let whole = {
        let plugin = kit();
        load(&plugin, 0, &[placed(&path, 0.6, 0.5)]);
        run(&plugin, &events(at))
    };
    let plugin = kit();
    load(&plugin, 0, &[placed(&path, 0.6, 0.5)]);
    let cut = at as usize;
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process_timed(None, &mut l[..cut], &mut r[..cut], &[On(0, KEY, 1.0)]);
    plugin.process_timed(None, &mut l[cut..], &mut r[cut..], &events(0)[1..]);
    assert_eq!((l, r), whole);
}

#[test]
fn a_release_layers_own_pan_stays_under_the_notes_pan() {
    let dir = temp_dir("release_pan");
    let wav = shaped_wav(&dir, "release.wav", |_| 0.5);
    let plugin = kit();
    load(
        &plugin,
        0,
        &[ClapDrumkitLayer {
            trigger_release: 1,
            pan: -0.6,
            ..layer(&wav)
        }],
    );
    let (left, right) = run(
        &plugin,
        &[
            On(0, KEY, 1.0),
            Expression(0, KEY, PAN, 0.75),
            Off(1000, KEY),
        ],
    );
    // The layer's balance (1, 0.4) in series with the note's (0.5, 1).
    // 0.5 decodes exactly and every gain is a plain f32 product, so only rounding is left.
    assert!((left[1100] - 0.25).abs() < 1e-6, "{}", left[1100]);
    assert!((right[1100] - 0.2).abs() < 1e-6, "{}", right[1100]);
}

#[test]
fn a_placed_layer_with_a_voice_filter_matches_the_formula_on_the_filtered_render() {
    let dir = temp_dir("placed_filter");
    let path = sines_wav(&dir);
    let filtered = |pan, width| ClapDrumkitLayer {
        filters: [
            ClapDrumkitFilter {
                kind: CLAP_DRUMKIT_FILTER_LP2,
                cutoff_hz: 600.0,
                resonance_db: 0.0,
                gain_db: 0.0,
                veltrack_cents: 0.0,
            },
            ClapDrumkitFilter::default(),
        ],
        ..placed(&path, pan, width)
    };
    let base = play_layer(filtered(0.0, 1.0), &[]);
    for (pan, width) in [(0.6, 0.5), (-0.6, -1.0)] {
        let got = play_layer(filtered(pan, width), &[]);
        // A low-pass near 600 Hz amplifies f32 rounding in its recursion (about 4e-6 seen).
        assert_close(
            &got,
            &placed_by_formula(&base, pan, width),
            1e-5,
            "filtered",
        );
    }
}

#[test]
fn a_stereo_layer_with_width_alone_matches_the_formula() {
    let dir = temp_dir("width_only");
    let path = sines_wav(&dir);
    let base = play(&path, 0.0, 1.0, &[]);
    assert_close(
        &play(&path, 0.0, 0.5, &[]),
        &placed_by_formula(&base, 0.0, 0.5),
        1e-6,
        "width 0.5",
    );
}

/// Each placement has its own pool, so its own `PAD_VOICE_CAPACITY`: a fast roll across layers
/// of different pans can overlap more tails than one shared pool would.
#[test]
fn layers_of_one_file_differing_only_in_pan_each_sound_with_their_own_pan() {
    let dir = temp_dir("two_pans");
    let path = sines_wav(&dir);
    let plugin = kit();
    load(
        &plugin,
        0,
        &[
            ClapDrumkitLayer {
                hivel: 63,
                ..placed(&path, -1.0, 1.0)
            },
            ClapDrumkitLayer {
                lovel: 64,
                ..placed(&path, 1.0, 1.0)
            },
        ],
    );
    let soft = run(&plugin, &[On(0, KEY, 0.2)]);
    run(&plugin, &[Choke(0, KEY)]);
    let loud = run(&plugin, &[On(0, KEY, 1.0)]);
    assert!(soft.0.iter().any(|&s| s != 0.0) && soft.1.iter().all(|&s| s == 0.0));
    assert!(loud.1.iter().any(|&s| s != 0.0) && loud.0.iter().all(|&s| s == 0.0));
}

#[test]
fn one_file_with_three_placements_is_decoded_once() {
    use std::cell::Cell;
    let source = sample_asset::SampleAsset::new(2, 48_000, vec![0.25, -0.5, 0.5, 0.125]);
    let decodes = Cell::new(0);
    let spec = |pan, width| pad::LayerSpec {
        path: "one.wav".to_string(),
        rules: pad::LayerRules(ClapDrumkitLayer {
            pan,
            width,
            ..ClapDrumkitLayer::default()
        }),
    };
    let specs = [spec(0.0, 1.0), spec(0.5, 1.0), spec(0.0, 0.0)];
    let (pad, report) = pad::PadVoice::build(&specs, 48_000.0, |_, _| {
        decodes.set(decodes.get() + 1);
        Ok(source.clone())
    });
    assert!(report.first_missing.is_none());
    assert_eq!(decodes.get(), 1, "one decode for three placements");
    assert_eq!(pad.layer_count(), 3);
    // The plain copy is the neutral layer's, untouched; the others are baked from it.
    assert_eq!(pad.first_sample().unwrap().raw_data(), source.raw_data());
}
