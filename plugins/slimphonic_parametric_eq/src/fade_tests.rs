//! The Channel fade and the block cuts: how long each fade is and what it
//! blends, an Off band coming on, a restored state, and the output not
//! depending on where processing is cut. Every test runs the real plugin
//! (`Rig` past the C ABI where a rate other than 48 kHz is wanted); none
//! writes a file.

use super::mid_side_tests::*;
use super::param_tests::{band_settings, channel_id};
use super::*;
use clap_abi::ClapPlugin;
use std::sync::atomic::Ordering;

/// An instance at any rate, driven by `render_block` with no host in between, so
/// a band may sit above the range the host is offered (the 2x path at 192 kHz).
struct Rig {
    plugin: *const ClapPlugin,
}

impl Rig {
    fn new(rate: f64) -> Self {
        let plugin = clap_abi::into_guarded_plugin(new_plugin(std::ptr::null(), std::ptr::null()));
        // SAFETY: the plugin is live until `drop` and nothing else touches it.
        assert!(unsafe { plugin_activate(plugin, rate, 1, MAX_BLOCK_FRAMES as u32) });
        Self { plugin }
    }

    /// Writes `values` into the atomics, as a state load does.
    fn set(&mut self, values: &[(u32, f64)]) {
        // SAFETY: this is the only thread and no other reference is alive.
        let shared = unsafe { Plugin::shared_of(self.plugin) };
        for &(id, value) in values {
            shared.set_value(id, value);
        }
        shared.after_flush_or_load();
    }

    /// `input` through one block with `events` (frame, id, value, sorted).
    fn render(&mut self, input: &Stereo, events: &[(usize, u32, f64)]) -> Stereo {
        // SAFETY: as in `set`.
        let (shared, inst) = unsafe {
            (
                Plugin::shared_of(self.plugin),
                Plugin::audio_of(self.plugin),
            )
        };
        inst.events.clear();
        let reapplied = if shared.derived_dirty.swap(false, Ordering::AcqRel) {
            inst.push_reapply(shared)
        } else {
            0
        };
        for &(frame, id, value) in events {
            inst.events.push((frame as u32, id, value));
        }
        inst.events.sort();
        let frames = input.0.len();
        let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        inst.render_block(shared, (&input.0, &input.1), (&mut l, &mut r), reapplied);
        (l, r)
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        // SAFETY: `destroy` frees the instance once, and `self` never uses it again.
        unsafe { Plugin::destroy(self.plugin) }
    }
}

fn kind(kind: FilterKind) -> f64 {
    BandType::Filter(kind).to_param_value()
}

#[test]
fn a_gliding_band_renders_the_same_bits_whatever_the_cuts() {
    let frames = 8_192;
    let input = stereo_signal(frames);
    let warm = (vec![0.0f32; 20_000], vec![0.0f32; 20_000]);
    let glide = vec![
        (0, band_param_id(2, SLOT_GAIN), 6.0),
        (0, band_param_id(3, SLOT_FREQ), 1_600.0),
    ];
    let mut fading = glide.clone();
    fading.extend([(3_000, channel_id(3), MID), (3_100, channel_id(2), SIDE)]);
    // Band 7 crosses the threshold and back twice inside one path crossfade: the second
    // switch waits for the fade's last frame, wherever the cuts fall.
    let mut crossing = glide.clone();
    let freq6 = band_param_id(6, SLOT_FREQ);
    crossing.extend([
        (3_000, freq6, 15_000.0),
        (3_200, freq6, 3_000.0),
        (3_400, freq6, 15_000.0),
    ]);
    for (label, high, events) in [
        ("1x", 3_000.0, glide.clone()),
        ("2x", 15_000.0, glide),
        ("1x, a Channel fade in flight", 3_000.0, fading),
        ("1x, two crossings inside one path fade", 3_000.0, crossing),
    ] {
        let render = |cut: usize| {
            let plugin = plugin();
            plugin.flush_values(&band_settings());
            plugin.flush_values(&[(band_param_id(6, SLOT_FREQ), high)]);
            run(&plugin, &warm, &[], 20_000);
            run(&plugin, &input, &events, cut)
        };
        let whole = render(frames);
        assert!(peak(&whole.0) > 0.0);
        for cut in [1, 53, 700] {
            assert!(render(cut) == whole, "{label}: cut every {cut} frames");
        }
    }
}

/// The band-free reference: `input` through one steady band at `channel`.
fn steady(input: &Stereo, setup: &[(usize, FilterKind, f64, f64, f64, f64)]) -> Stereo {
    let plugin = plugin();
    plugin.flush_values(&only(setup));
    run(&plugin, input, &[], 256)
}

#[test]
fn a_channel_change_during_a_path_crossfade_blends_each_path_at_its_own_channel() {
    // Band 3, a bell, goes Mid -> Side while the shelf's move to 14 kHz crossfades
    // the 1x path into the 2x one. Both paths fade the band in the same frames; the
    // 2x path is late by its latency, so the output is the old path's fade
    // blended into the new path's, which is the same fade delayed.
    let input = stereo_tones(6_000);
    let shelf = (5, FilterKind::HighShelf, 3_000.0, 0.0, 0.7, STEREO);
    let (from_mid, to_side) = (
        steady(&input, &[bell(3, MID), shelf]),
        steady(&input, &[bell(3, SIDE), shelf]),
    );
    let (start, switch) = (3_000, 3_100);
    let plugin = plugin();
    plugin.flush_values(&only(&[bell(3, MID), shelf]));
    let out = run(
        &plugin,
        &input,
        &[
            (start, band_param_id(5, SLOT_FREQ), 14_000.0),
            (switch, channel_id(3), SIDE),
        ],
        256,
    );
    let len = (CHANNEL_FADE_MS / 1000.0 * SR) as usize;
    let late = OVERSAMPLE_LATENCY_SAMPLES as usize;
    let fade = |i: usize, lane: &[f32], mid: &[f32], side: &[f32]| {
        let (w, band) = match i {
            i if i < switch => (1.0, mid[i]),
            i if i < switch + len => ((switch + len - i) as f32 / len as f32, mid[i]),
            i if i < switch + 2 * len => ((i - switch - len) as f32 / len as f32, side[i]),
            _ => (1.0, side[i]),
        };
        lane[i] + w * (band - lane[i])
    };
    let reference = |i: usize, lane: &[f32], mid: &[f32], side: &[f32]| {
        let t = ((i - start) as f32 / len as f32).min(1.0);
        let (old, new) = (fade(i, lane, mid, side), fade(i - late, lane, mid, side));
        old + t * (new - old)
    };
    let effect = max_diff(&from_mid.0, &to_side.0).max(max_diff(&from_mid.1, &to_side.1));
    let (mut error, mut at_once) = (0.0f32, 0.0f32);
    for i in start..switch + 2 * len + 100 {
        let want_l = reference(i, &input.0, &from_mid.0, &to_side.0);
        let want_r = reference(i, &input.1, &from_mid.1, &to_side.1);
        error = error
            .max((out.0[i] - want_l).abs())
            .max((out.1[i] - want_r).abs());
        // The wrong answer: the new Channel at once in both paths.
        if i < switch + len {
            at_once = at_once.max((out.0[i] - to_side.0[i - late]).abs());
        }
    }
    println!("error {error:.4}, effect {effect:.4}, against the new Channel at once {at_once:.4}");
    assert!(
        error < 0.15 * effect,
        "error {error} against effect {effect}"
    );
    assert!(
        at_once > 0.4 * effect,
        "the check cannot tell the two apart"
    );
}

#[test]
fn the_channel_fade_is_five_ms_each_side_at_any_rate_on_both_paths() {
    const FADE_AT: usize = 6_000;
    for rate in [44_100.0, 192_000.0] {
        let len = (CHANNEL_FADE_MS / 1000.0 * rate) as usize;
        for oversampled in [false, true] {
            // A mono DC through a low shelf: Mid gains it, Side leaves it alone,
            // so the output is `in * (1 + w * (gain - 1))` and `w` reads off it.
            let at = |from: f64, to: f64| {
                let mut rig = Rig::new(rate);
                let mut setup = only(&[(3, FilterKind::LowShelf, 5_000.0, 12.0, 0.7, from)]);
                if oversampled {
                    setup.extend([
                        (band_param_id(6, SLOT_TYPE), kind(FilterKind::Peaking)),
                        (band_param_id(6, SLOT_FREQ), 0.4 * rate),
                    ]);
                }
                rig.set(&setup);
                let input = (
                    vec![0.25f32; FADE_AT + 4 * len],
                    vec![0.25f32; FADE_AT + 4 * len],
                );
                let out = rig.render(&input, &[(FADE_AT, channel_id(3), to)]).0;
                // The first frame at which the output crosses `share` of the way
                // from the level it had to the level it ends at, in frames after the event.
                let (first, last) = (out[FADE_AT - 1], out[out.len() - 1]);
                let crossing = |share: f32| {
                    let level = first + share * (last - first);
                    (FADE_AT..out.len())
                        .find(|&i| (out[i] - level) * (last - first).signum() >= 0.0)
                        .expect("crosses") as i64
                        - FADE_AT as i64
                };
                (crossing(0.25), crossing(0.75))
            };
            let tol = 2 + if oversampled {
                OVERSAMPLE_LATENCY_SAMPLES as i64
            } else {
                0
            };
            let len = len as i64;
            // Mid -> Side: the band leaves over one fade, from the event on.
            let (a, b) = at(MID, SIDE);
            println!("{rate} Hz, 2x {oversampled}: Mid -> Side {a}..{b} of {len}");
            assert!((a - len / 4).abs() <= tol && (b - 3 * len / 4).abs() <= tol);
            // Side -> Mid: nothing for one fade (Side missed nothing), then in over another.
            let (a, b) = at(SIDE, MID);
            println!("{rate} Hz, 2x {oversampled}: Side -> Mid {a}..{b} of {len}");
            assert!((a - (len + len / 4)).abs() <= tol && (b - (len + 3 * len / 4)).abs() <= tol);
        }
    }
}

#[test]
fn a_channel_changed_while_a_band_is_off_is_the_channel_it_comes_on_at_fading_in() {
    let input = stereo_tones(8_000);
    let want = steady(&input, &[bell(3, SIDE)]);
    let plugin = plugin();
    plugin.flush_values(&only(&[bell(3, MID)]));
    let out = run(
        &plugin,
        &input,
        &[
            (500, band_param_id(3, SLOT_TYPE), 0.0),
            (800, channel_id(3), SIDE),
            (
                3_000,
                band_param_id(3, SLOT_TYPE),
                kind(FilterKind::Peaking),
            ),
        ],
        256,
    );
    assert_eq!(out.0[1_000..3_000], input.0[1_000..3_000], "Off is bypass");
    assert_eq!(out.0[3_000], input.0[3_000], "it comes on from bypass");
    let effect = max_diff(&want.0[3_000..], &input.0[3_000..]);
    let early = max_diff(&out.0[3_000..3_060], &input.0[3_000..3_060]);
    let late = max_diff(&out.0[4_000..], &want.0[4_000..]);
    println!("effect {effect:.4}, first 60 frames {early:.4}, settled error {late:.2e}");
    assert!(early < 0.35 * effect, "it fades in");
    assert!(db(late / effect) < -100.0, "at the new Channel");
}

#[test]
fn a_band_switched_off_mid_fade_comes_back_fading_in_at_its_channel() {
    let input = stereo_tones(6_000);
    let want = steady(&input, &[bell(3, MID)]);
    let plugin = plugin();
    plugin.flush_values(&only(&[bell(3, STEREO)]));
    let out = run(
        &plugin,
        &input,
        &[
            (1_000, channel_id(3), MID),
            (1_100, band_param_id(3, SLOT_TYPE), 0.0),
            (
                1_500,
                band_param_id(3, SLOT_TYPE),
                kind(FilterKind::Peaking),
            ),
        ],
        256,
    );
    assert_eq!(out.0[1_100..1_500], input.0[1_100..1_500], "Off is bypass");
    assert_eq!(out.0[1_500], input.0[1_500], "it comes on from bypass");
    let effect = max_diff(&want.0[1_500..], &input.0[1_500..]);
    let late = max_diff(&out.0[3_000..], &want.0[3_000..]);
    println!("settled error {:.1} dB", db(late / effect));
    assert!(db(late / effect) < -100.0);
}

#[test]
fn a_type_or_slope_change_mid_fade_still_ends_at_the_new_filter_and_channel() {
    let input = stereo_tones(6_000);
    for (label, setup, events, want_setup, want_slope) in [
        (
            "Type",
            bell(3, STEREO),
            vec![
                (1_000, channel_id(3), MID),
                (
                    1_100,
                    band_param_id(3, SLOT_TYPE),
                    kind(FilterKind::HighShelf),
                ),
            ],
            (3, FilterKind::HighShelf, 1_000.0, 12.0, 1.0, MID),
            None,
        ),
        (
            "Slope",
            (3, FilterKind::HighPass, 1_000.0, 0.0, 0.707, STEREO),
            vec![
                (1_000, channel_id(3), SIDE),
                (1_100, band_param_id(3, SLOT_SLOPE), 3.0),
            ],
            (3, FilterKind::HighPass, 1_000.0, 0.0, 0.707, SIDE),
            Some(3.0),
        ),
    ] {
        let plugin = plugin();
        plugin.flush_values(&only(&[setup]));
        let out = run(&plugin, &input, &events, 256);
        let direct = self::plugin();
        direct.flush_values(&only(&[want_setup]));
        if let Some(stages) = want_slope {
            direct.flush_values(&[(band_param_id(3, SLOT_SLOPE), stages)]);
        }
        let want = run(&direct, &input, &[], 256);
        let late = max_diff(&out.0[3_000..], &want.0[3_000..]);
        println!("{label}: settled error {late:.2e}");
        assert!(out.0.iter().chain(&out.1).all(|s| s.is_finite()));
        assert!(db(late / 0.3) < -100.0, "{label}");
    }
}

#[test]
fn a_gain_back_at_zero_skips_the_stage_and_renders_the_untouched_bits() {
    let input = stereo_signal(30_000);
    let bands = [bell(3, STEREO)];
    let never = plugin();
    never.flush_values(&only(&bands));
    let untouched = run(&never, &input, &[], 256);
    let moved = plugin();
    moved.flush_values(&only(&bands));
    let out = run(
        &moved,
        &input,
        &[
            (2_000, PARAM_MID_GAIN, 6.0),
            (3_000, PARAM_SIDE_GAIN, -5.0),
            (9_000, PARAM_MID_GAIN, 0.0),
            (9_000, PARAM_SIDE_GAIN, 0.0),
        ],
        256,
    );
    assert!(
        max_diff(&out.0[4_000..9_000], &untouched.0[4_000..9_000]) > 0.01,
        "the gains act"
    );
    // The smoothers close on 1.0 well inside 20,000 frames (the stage then stops).
    assert!(
        out.0[20_000..] == untouched.0[20_000..],
        "left, after the settle"
    );
    assert!(
        out.1[20_000..] == untouched.1[20_000..],
        "right, after the settle"
    );
}

#[test]
fn a_state_restored_after_activate_plays_at_its_channel_from_the_first_frame() {
    // A bell on the Side lane leaves a mono signal alone: any frame that sounds
    // different was still on the default Stereo band, fading out of it.
    let configured = plugin();
    configured.flush_values(&only(&[bell(3, SIDE)]));
    let saved = configured.save().expect("save");
    let mono = {
        let t = tone(4_800, 1_000.0, 0.5, 0.0);
        (t.clone(), t)
    };
    for warmed in [false, true] {
        let restored = plugin();
        if warmed {
            // What the host does at activation: a silent block, then a reset.
            run(&restored, &(vec![0.0; 256], vec![0.0; 256]), &[], 256);
            restored.reset();
        }
        assert!(restored.load(&saved));
        let out = run(&restored, &mono, &[], 512);
        let diff = max_diff(&out.0, &mono.0).max(max_diff(&out.1, &mono.1));
        println!(
            "warmed {warmed}: restored against the input {:.1} dB",
            db(diff / 0.5)
        );
        assert!(db(diff / 0.5) < -120.0, "warmed {warmed}");
    }
}

/// FNV-1a over the bit patterns: any one-ulp change moves it.
fn bits_hash(blocks: &[&[f32]]) -> u64 {
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for &x in blocks.iter().flat_map(|b| b.iter()) {
        hash = (hash ^ u64::from(x.to_bits())).wrapping_mul(0x0000_0100_0000_01b3);
    }
    hash
}

#[test]
fn the_oversampled_eq_renders_the_same_bits() {
    // Noise then a sweep to Nyquist, through a band at 0.4 of the rate so the 2x path
    // is the active one; any change to the halfband taps or arithmetic moves the hash.
    let mut hashes = Vec::new();
    for rate in [44_100.0, 192_000.0] {
        let frames = 4096usize;
        let mut sweep_phase = 0.0f64;
        let sweep: Vec<f32> = (0..frames)
            .map(|i| {
                sweep_phase += std::f64::consts::PI * (i as f64 / frames as f64) * 0.9;
                (0.5 * sweep_phase.sin()) as f32
            })
            .collect();
        let mut left = noise(frames, 7, 0.4);
        left[frames / 2..].copy_from_slice(&sweep[frames / 2..]);
        let right = noise(frames, 11, 0.4);
        let mut rig = Rig::new(rate);
        rig.set(&only(&[
            (3, FilterKind::LowShelf, 5_000.0, 12.0, 0.7, MID),
            (6, FilterKind::Peaking, 0.4 * rate, 9.0, 1.2, MID),
            (5, FilterKind::HighShelf, 0.3 * rate, -6.0, 0.7, SIDE),
        ]));
        let (mut out_l, mut out_r) = (Vec::new(), Vec::new());
        for start in (0..frames).step_by(256) {
            let end = (start + 256).min(frames);
            let (l, r) = rig.render(
                &(left[start..end].to_vec(), right[start..end].to_vec()),
                &[],
            );
            out_l.extend(l);
            out_r.extend(r);
        }
        hashes.push(bits_hash(&[&out_l, &out_r]));
    }
    // Recorded at 7bdc931e (15-tap halfband) and re-pinned when the 2x path moved to the
    // 63-tap Blackman pair, which alone changes these bits.
    assert_eq!(hashes, [0xd994c8bae8dfc62a, 0xd6e98b4e88835b3b]);
}

/// The gain in dB a sine at `hz` gets through an instance at `rate` with `bands` set, and the
/// curve the mini curve would draw there (`mini_curve::response_db`).
fn rendered_and_drawn_db(
    rate: f64,
    bands: &[(usize, FilterKind, f64, f64, f64, f64)],
    hz: f64,
) -> (f32, f32) {
    let sine: Vec<f32> = (0..4096)
        .map(|i| (0.3 * (std::f64::consts::TAU * hz * i as f64 / rate).sin()) as f32)
        .collect();
    let mut rig = Rig::new(rate);
    rig.set(&only(bands));
    let (out, _) = rig.render(&(sine.clone(), sine.clone()), &[]);
    // SAFETY: as in `Rig::set`.
    let shared = unsafe { Plugin::shared_of(rig.plugin) };
    let drawn = mini_curve::response_db(shared, &[hz as f32])[0];
    (db(rms(&out[2048..]) / rms(&sine[2048..])), drawn)
}

#[test]
fn a_flat_band_above_the_threshold_leaves_the_top_of_the_spectrum_alone() {
    for rate in [44_100.0, 48_000.0] {
        for (hz, within) in [
            (1e3, 0.1),
            (10e3, 0.1),
            (14e3, 0.1),
            (16e3, 0.1),
            (18e3, 0.1),
            (20e3, 1.2),
        ] {
            let flat = [(2, FilterKind::Peaking, 14_000.0, 0.0, 1.0, STEREO)];
            let (heard, _) = rendered_and_drawn_db(rate, &flat, hz);
            assert!(heard.abs() < within, "{rate} Hz rate, {hz} Hz: {heard} dB");
        }
    }
}

#[test]
fn the_drawn_curve_is_what_the_2x_path_renders() {
    let bell = (2, FilterKind::Peaking, 14_000.0, 10.0, 1.0, STEREO);
    let shelf = (2, FilterKind::HighShelf, 13_000.0, 10.0, 0.7, STEREO);
    for rate in [44_100.0, 48_000.0] {
        for band in [bell, shelf] {
            for hz in [2e3, 6e3, 10e3, 12e3, 14e3, 16e3, 18e3] {
                let (heard, drawn) = rendered_and_drawn_db(rate, &[band], hz);
                assert!(
                    (heard - drawn).abs() < 0.2,
                    "{band:?} at {rate} Hz, {hz} Hz: heard {heard}, drawn {drawn}"
                );
            }
        }
    }
}
