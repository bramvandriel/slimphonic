//! Voice ends, fades and fading steals, and the proof that a pool stealing nothing renders bit
//! for bit as before they existed.

use super::*;

const RATE: f32 = 48_000.0;

fn noise(seed: u32, len: usize) -> Vec<f32> {
    let mut seed = seed;
    (0..len)
        .map(|_| {
            seed ^= seed << 13;
            seed ^= seed >> 17;
            seed ^= seed << 5;
            seed as f32 / u32::MAX as f32 * 2.0 - 1.0
        })
        .collect()
}

/// FNV-1a over the output's bits: one number standing for a whole render.
fn fold_bits(hash: &mut u64, samples: &[f32]) {
    for s in samples {
        for b in s.to_bits().to_le_bytes() {
            *hash ^= b as u64;
            *hash = hash.wrapping_mul(0x0100_0000_01b3);
        }
    }
}

/// Every pool feature but ends in one run: ratios above and below 1, start frames, gains,
/// tune, pan, a delay, a filter, gated and ungated note-offs, a fade-out, a retime and finished
/// voices; with `steals` also a lowered limit and steals on a full pool, without them a pool
/// large enough for every voice. Cubic reads a band-limited copy above ratio 1.
fn feature_render(quality: InterpolationQuality, bank: bool, stereo: bool, steals: bool) -> u64 {
    let raw = noise(7, 30_000);
    let right = noise(11, 30_000);
    let limited = band_limited_copy(&raw[..], anti_alias_cutoff_hz(2.3, RATE), RATE);
    let mut pool = VoicePool::new(if steals { 6 } else { 16 }, RATE);
    if bank {
        pool.set_sinc_bank(Some(Arc::new(SincBank::new(8))));
    }
    let short = AdsrParams {
        attack_secs: 0.002,
        decay_secs: 0.01,
        sustain_level: 0.6,
        release_secs: 0.02,
        ..AdsrParams::default()
    };
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    let mut out_l = vec![0.0f32; 64];
    let mut out_r = vec![0.0f32; 64];
    let mut finished = Vec::with_capacity(16);
    for block in 0..240usize {
        match block {
            0 => {
                pool.note_on_at(60, 1, 0.7, short, 100.0, 0.8);
                pool.note_on_at(64, 2, 1.0, AdsrParams::default(), 0.0, 1.0);
                pool.express_newest(64, ExpressionKind::Tuning, 12.0);
                pool.express_newest(64, ExpressionKind::Pan, 0.8);
            }
            3 => {
                pool.note_on_at(67, 3, 1.5, short, 2_000.0, 0.5);
                pool.delay_newest(67, 37);
                let coeffs = BiquadCoeffs::from_params(
                    &FilterParams {
                        kind: FilterKind::LowPass,
                        freq_hz: 3_000.0,
                        gain_db: 0.0,
                        q: biquad::BUTTERWORTH_Q,
                    },
                    RATE,
                );
                pool.filter_newest(67, VoiceFilter::new(&[coeffs]));
            }
            8 => pool.note_off(60, true),
            12 => pool.note_off(64, false),
            20 => {
                for n in 0..7u8 {
                    pool.note_on_at(
                        70 + n,
                        10 + n as i64,
                        0.9 + n as f32 * 0.1,
                        short,
                        50.0,
                        0.3,
                    );
                }
            }
            40 => pool.fade_out(72, 100),
            55 if steals => pool.set_active_limit(3),
            60 => pool.retime(|f, _| f, |f, _| f * 1.25 + 3.0),
            70 => {
                if steals {
                    pool.set_active_limit(6);
                }
                pool.note_on_at(48, 30, 2.3, AdsrParams::default(), 10.0, 0.9);
            }
            90 => pool.note_off_where(true, |n, _| n >= 70),
            _ => {}
        }
        out_l.fill(0.0);
        out_r.fill(0.0);
        let src: &[f32] = if quality == InterpolationQuality::Cubic {
            &limited
        } else {
            &raw
        };
        finished.clear();
        if stereo {
            pool.render_stereo_and_collect_finished(
                src,
                &right[..],
                quality,
                &mut out_l,
                &mut out_r,
                &mut finished,
            );
        } else {
            pool.render_and_collect_finished(src, quality, &mut out_l, &mut finished);
        }
        fold_bits(&mut hash, &out_l);
        fold_bits(&mut hash, &out_r);
        for (n, id) in &finished {
            hash ^= (*n as u64) << 32 | *id as u64;
        }
    }
    hash
}

/// The render's one tuned voice is a note expression of +12 semitones (ratio exactly 2) and
/// its pan 0.6: the hashes below were taken on the code before note expressions moved into
/// `note_expression` (the voice's own `tune_factor` 2.0 and pan gains `(1 - 0.6, 1)`).
///
/// [`feature_render`]'s hashes without steals, pinned on master `82d3243e`, before steals
/// faded in every pool (its plain pool rendered bit for bit as `9b0e25ae`, before voice ends).
const NO_STEAL_RENDERS: [(InterpolationQuality, bool, bool, u64); 5] = [
    (
        InterpolationQuality::Cubic,
        false,
        false,
        0x1a40_56e7_46c7_3d5b,
    ),
    (
        InterpolationQuality::Cubic,
        false,
        true,
        0xe429_39ec_78a2_14a8,
    ),
    (
        InterpolationQuality::Sinc,
        true,
        false,
        0x66f4_0e07_fd72_fb2a,
    ),
    (
        InterpolationQuality::Sinc,
        true,
        true,
        0xc814_e804_2175_1463,
    ),
    (
        InterpolationQuality::Sinc,
        false,
        true,
        0x8360_31c9_3a05_1c3b,
    ),
];

/// [`feature_render`]'s hashes with steals: they moved when every steal and lowered limit
/// began to fade (seven notes on a pool of 6 still holding older voices, the limit lowered to
/// 3).
const STEAL_RENDERS: [(InterpolationQuality, bool, bool, u64); 5] = [
    (
        InterpolationQuality::Cubic,
        false,
        false,
        0x50c5_8d1c_15fe_42b5,
    ),
    (
        InterpolationQuality::Cubic,
        false,
        true,
        0x7e62_ed3f_8ea1_abc5,
    ),
    (
        InterpolationQuality::Sinc,
        true,
        false,
        0x1b18_6f32_a163_2314,
    ),
    (
        InterpolationQuality::Sinc,
        true,
        true,
        0xec07_f289_60ac_6e04,
    ),
    (
        InterpolationQuality::Sinc,
        false,
        true,
        0xaeba_6c8e_f247_967b,
    ),
];

#[test]
fn a_pool_that_steals_nothing_renders_bit_for_bit_as_before_ends_and_fading_steals() {
    for (quality, bank, stereo, pinned) in NO_STEAL_RENDERS {
        let got = feature_render(quality, bank, stereo, false);
        assert_eq!(
            got, pinned,
            "{quality:?} bank {bank} stereo {stereo}: {got:#018x}"
        );
    }
}

#[test]
fn a_pool_with_steals_and_a_lowered_limit_renders_as_pinned() {
    for (quality, bank, stereo, pinned) in STEAL_RENDERS {
        let got = feature_render(quality, bank, stereo, true);
        assert_eq!(
            got, pinned,
            "{quality:?} bank {bank} stereo {stereo}: {got:#018x}"
        );
    }
}

/// Full level once the envelope's shortest attack (a few ms) is over: tests that measure a
/// fade render a warm-up block first.
fn flat() -> AdsrParams {
    AdsrParams {
        delay_secs: 0.0,
        fall: Fall::Linear,
        attack_secs: 0.0,
        hold_secs: 0.0,
        decay_secs: 0.0,
        sustain_level: 1.0,
        release_secs: 0.0,
        ..AdsrParams::default()
    }
}

fn span(start_frame: f64, end_frame: Option<f64>, end_fade_frames: usize) -> VoiceSpan {
    VoiceSpan {
        start_frame,
        end_frame,
        end_fade_frames,
        fade_in_frames: 0,
        tune: 1.0,
    }
}

/// The largest sample-to-sample difference.
fn largest_step(out: &[f32]) -> f32 {
    out.windows(2)
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max)
}

/// 1.0 up to `loud` frames, silence after: a voice started in the silent part adds nothing,
/// so the output is the older voices' fades alone.
fn loud_then_silent(loud: usize, len: usize) -> Vec<f32> {
    (0..len).map(|i| if i < loud { 1.0 } else { 0.0 }).collect()
}

#[test]
fn a_voice_with_an_end_is_silent_at_its_end_frame_and_finished_after_it() {
    let source: Vec<f32> = (0..20_000).map(|i| (i as f32 * 0.05).sin() * 0.8).collect();
    let (start, end, fade, ratio, tune) = (300.0, 2_000.5, 48usize, 1.1f32, 1.2f32);
    let run = |end_frame: Option<f64>| {
        let mut pool = VoicePool::new(2, RATE);
        let mut slice = span(start, end_frame, fade);
        slice.tune = tune;
        pool.note_on_slice(60, 0, ratio, flat(), 1.0, slice);
        let mut out = vec![0.0f32; 2_000];
        pool.render(&source[..], InterpolationQuality::Cubic, &mut out);
        (out, pool.active_voice_count())
    };
    let (open, _) = run(None);
    let (ended, voices) = run(Some(end));
    let speed = (ratio * tune) as f64;
    let silent_from = ((end - start) / speed).ceil() as usize;
    assert!(
        ended[silent_from..].iter().all(|&v| v == 0.0),
        "silent from the end frame on"
    );
    assert_eq!(voices, 0, "finished once it reached its end");
    let fade_from = silent_from - fade - 1;
    assert_eq!(
        ended[..fade_from],
        open[..fade_from],
        "untouched before its fade"
    );
    assert!(ended[silent_from - 1].abs() > 0.0, "sounding up to the end");
    // The fade adds at most its own slope (full level over `fade` frames) to the signal's.
    let bound = largest_step(&open[..silent_from]) + 0.8 / fade as f32 + 1e-6;
    let step = largest_step(&ended[fade_from..=silent_from]);
    assert!(step <= bound, "step {step} over {bound}");
    assert!(step > 0.0);
}

#[test]
fn a_fade_in_ramps_a_new_voice_up_from_silence() {
    let source = [1.0f32; 100];
    let run = |fade_in_frames| {
        let mut pool = VoicePool::new(1, RATE);
        let mut slice = span(0.0, None, 1);
        slice.fade_in_frames = fade_in_frames;
        pool.note_on_slice(60, 0, 1.0, flat(), 1.0, slice);
        let mut out = vec![0.0f32; 6];
        pool.render(&source[..], InterpolationQuality::None, &mut out);
        out
    };
    let (plain, faded) = (run(0), run(4));
    for (i, ramp) in [0.0, 0.25, 0.5, 0.75, 1.0, 1.0].into_iter().enumerate() {
        assert_eq!(faded[i], plain[i] * ramp, "{faded:?} against {plain:?}");
    }
}

#[test]
fn retime_maps_a_voice_end_with_the_playhead() {
    let source = [1.0f32; 2_000];
    let mut pool = VoicePool::new(1, RATE);
    pool.note_on_slice(60, 0, 1.0, flat(), 1.0, span(100.0, Some(150.0), 1));
    pool.retime(|f, _| f, |f, _| f * 2.0);
    let mut out = vec![0.0f32; 120];
    pool.render(&source[..], InterpolationQuality::None, &mut out);
    // Playhead 200, end 300: a hundred frames (the first silent, the retime's fade-in).
    assert!(out[1..100].iter().all(|&v| v > 0.0), "{:?}", &out[95..105]);
    assert!(out[100..].iter().all(|&v| v == 0.0), "{:?}", &out[95..105]);
    assert_eq!(pool.active_voice_count(), 0);
}

/// Two regions that map apart (the forward frames double, the mirror's move to 1000 on): a
/// voice's end goes by the region its playhead is in, even an end on the border of the two.
#[test]
fn retime_maps_a_voice_end_by_the_region_of_its_playhead() {
    let source = [1.0f32; 2_000];
    let mut pool = VoicePool::new(2, RATE);
    pool.note_on_slice(60, 0, 1.0, flat(), 1.0, span(50.0, Some(100.0), 1));
    pool.note_on_slice(61, 1, 1.0, flat(), 1.0, span(150.0, Some(180.0), 1));
    pool.retime(
        |f, _| f,
        |f, here| if here >= 100.0 { 1_000.0 + f } else { f * 2.0 },
    );
    // Forward: playhead 100, end 200 (by its own frame the end would go to 1100). Mirror:
    // playhead 1150, end 1180.
    let mut out = vec![0.0f32; 30];
    pool.render(&source[..], InterpolationQuality::None, &mut out);
    assert_eq!(
        pool.active_voice_count(),
        1,
        "the mirror voice ended at 1180"
    );
    let mut out = vec![0.0f32; 70];
    pool.render(&source[..], InterpolationQuality::None, &mut out);
    assert_eq!(
        pool.active_voice_count(),
        0,
        "the forward voice ended at 200"
    );
}

#[test]
fn fade_out_ends_from_fades_only_slice_voices_at_or_past_the_frame() {
    let source = [1.0f32; 2_000];
    let mut pool = VoicePool::new(3, RATE);
    pool.note_on_slice(60, 0, 1.0, flat(), 1.0, span(50.0, Some(100.0), 1));
    pool.note_on_slice(61, 1, 1.0, flat(), 1.0, span(150.0, Some(180.0), 1));
    pool.note_on_at(62, 2, 1.0, flat(), 160.0, 1.0);
    assert!(pool.any_voice_with_end(true) && pool.any_voice_with_end(false));
    assert!(pool.fade_out_ends_from(100.0, 4));
    let mut out = vec![0.0f32; 40];
    pool.render(&source[..], InterpolationQuality::None, &mut out);
    // The mirror slice fades out in 4 frames; the forward slice and the plain voice play on.
    assert_eq!(pool.active_voice_count(), 2);
    assert!(
        !pool.fade_out_ends_from(100.0, 4),
        "none left past the frame"
    );
    assert!(pool.any_voice_with_end(true), "the forward slice is left");
}

#[test]
fn retarget_ends_stops_a_voice_ahead_of_its_new_end_and_fades_one_past_it() {
    let source = [1.0f32; 2_000];
    let mut pool = VoicePool::new(4, RATE);
    pool.note_on_slice(60, 0, 1.0, flat(), 1.0, span(0.0, Some(1_000.0), 1));
    pool.note_on_slice(61, 1, 1.0, flat(), 1.0, span(0.0, Some(1_000.0), 1));
    pool.note_on_slice(62, 2, 1.0, flat(), 1.0, span(0.0, Some(1_000.0), 1));
    pool.note_on_at(63, 3, 1.0, flat(), 0.0, 1.0);
    let mut out = vec![0.0f32; 200];
    pool.render(&source[..], InterpolationQuality::None, &mut out);
    let new_end = |note| match note {
        60 => Some(300.0),
        61 => Some(100.0),
        _ => Some(50.0),
    };
    // 62 gets no new end; a voice without an end of its own is left alone whatever is asked.
    pool.retarget_ends(|n| if n == 62 { None } else { new_end(n) }, 4);
    pool.render(&source[..], InterpolationQuality::None, &mut out);
    // 60 stopped at 300 and 61 faded out; 62 (no new end) and 63 (no end) play on.
    assert_eq!(pool.active_voice_count(), 2);
    assert!(pool.any_voice_with_end(true) && pool.any_voice_with_end(false));
}

#[test]
fn a_voice_whose_end_retime_puts_behind_its_playhead_ends_silently() {
    let source = [1.0f32; 2_000];
    let mut pool = VoicePool::new(1, RATE);
    pool.note_on_slice(60, 0, 1.0, flat(), 1.0, span(90.0, Some(100.0), 1));
    // A map that moves the end's region below the playhead's.
    pool.retime(|f, _| f, |f, _| if f < 95.0 { f } else { f - 20.0 });
    let mut out = vec![0.0f32; 16];
    pool.render(&source[..], InterpolationQuality::None, &mut out);
    // Every retimed voice starts this render at 0 (its fade-in), so ending here adds no step.
    assert!(out.iter().all(|&v| v == 0.0));
    assert_eq!(pool.active_voice_count(), 0);
}

#[test]
fn fade_out_all_and_fade_out_where_fade_what_they_pick_and_never_lengthen_a_fade() {
    let source = [1.0f32; 1_000];
    let mut pool = VoicePool::new(4, RATE);
    for (note, id) in [(60, 1), (60, 2), (62, 3)] {
        pool.note_on(note, id, 1.0, flat(), 1.0);
    }
    let mut warm = vec![0.0f32; 400];
    pool.render(&source[..], InterpolationQuality::None, &mut warm);
    pool.fade_out_where(|n, _| n == 99, 8);
    assert!(
        pool.voices.iter().all(|v| !v.is_fading_out()),
        "a pick matching none"
    );
    pool.fade_out_where(|n, _| n == 60, 4);
    let fading: Vec<i64> = (pool.voices.iter().filter(|v| v.is_fading_out()))
        .map(|v| v.note_id)
        .collect();
    assert_eq!(fading, [1, 2], "a pick matching several");
    pool.fade_out_all(100);
    let mut out = vec![0.0f32; 6];
    pool.render(&source[..], InterpolationQuality::None, &mut out);
    // Voices 1 and 2 keep their 4-frame fade; 3 takes the 100-frame one.
    let expected = [3.0, 1.5 + 0.99, 1.0 + 0.98, 0.5 + 0.97, 0.96, 0.95];
    for (got, want) in out.iter().zip(expected) {
        assert!((got - want).abs() < 1e-6, "{out:?}");
    }
    assert_eq!(pool.active_voice_count(), 1);
}

/// [`STEAL_FADE_SECS`] at [`RATE`].
fn steal_fade() -> usize {
    (STEAL_FADE_SECS * RATE).round() as usize
}

/// Two voices of 0.5 on a pool of 2, heard, then a third note: the oldest fades out over the
/// steal fade, where a cut would drop its whole 0.5 in one step.
#[test]
fn a_steal_at_full_level_fades_where_a_cut_would_step() {
    let source = loud_then_silent(5_000, 10_000);
    let mut pool = VoicePool::new(2, RATE);
    pool.note_on(60, 0, 1.0, flat(), 0.5);
    pool.note_on(61, 1, 1.0, flat(), 0.5);
    let mut warm = vec![0.0f32; 400];
    pool.render(&source[..], InterpolationQuality::None, &mut warm);
    let mut out = vec![0.0f32; 64];
    pool.render(&source[..], InterpolationQuality::None, &mut out);
    // Starts in the silence: the output is what the steal does to the older voices.
    pool.note_on_at(62, 2, 1.0, flat(), 6_000.0, 1.0);
    let mut after = vec![0.0f32; 2 * steal_fade()];
    pool.render(&source[..], InterpolationQuality::None, &mut after);
    let mut joined = out;
    joined.extend_from_slice(&after);
    let step = largest_step(&joined);
    let cut = 0.5;
    assert!(step <= cut / steal_fade() as f32 + 1e-6, "step {step}");
    assert!(step < cut / 50.0, "step {step} against a cut's {cut}");
    assert_eq!(
        (*joined.last().unwrap(), pool.active_voice_count()),
        (0.5, 2),
        "the oldest faded out, the newer one kept"
    );
}

/// Bursts of note-ons between renders of every length up to past a fade: after each note-on at
/// most the limit sounds and at most twice it is stored, and nothing allocates.
#[test]
fn a_note_burst_never_stores_more_than_the_polyphony_and_its_fading_room() {
    let source = [0.5f32; 4_000];
    let mut pool = VoicePool::new(4, RATE);
    let mut out = vec![0.0f32; 200];
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    let mut id = 0;
    for round in 0..60usize {
        for _ in 0..round % 7 {
            pool.note_on(60, id, 1.0, flat(), 0.25);
            id += 1;
            assert!(
                pool.sounding_count() <= 4,
                "{} sounding",
                pool.sounding_count()
            );
            assert!(pool.voices.len() <= 8, "{} stored", pool.voices.len());
        }
        let frames = round * 17 % 200;
        pool.render(&source[..], InterpolationQuality::None, &mut out[..frames]);
    }
    assert_eq!(events(), before, "no allocation or free");
}

/// Plays a 128-note chord whose voices read the silence of [`loud_then_silent`].
fn silent_chord(pool: &mut VoicePool, id_base: i64, check: &mut impl FnMut(&VoicePool)) {
    for k in 0..128u8 {
        pool.note_on_at(k, id_base + k as i64, 1.0, flat(), 6_000.0, 1.0);
        check(pool);
    }
}

#[test]
fn three_128_note_chords_on_one_frame_allocate_nothing_and_cut_no_heard_voice() {
    let source = loud_then_silent(5_000, 10_000);
    let mut pool = VoicePool::new(128, RATE);
    assert_eq!(steal_fade(), 96);
    let storage = pool.voices.as_ptr();
    let room = pool.voices.capacity();
    let mut worst_sounding = 0;
    let mut worst_len = 0;
    let mut check = |p: &VoicePool| {
        worst_sounding = worst_sounding.max(p.sounding_count());
        worst_len = worst_len.max(p.voices.len());
    };
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    // A chord heard for a block, its voices summing to 1.0.
    for k in 0..128u8 {
        pool.note_on(k, k as i64, 1.0, flat(), 1.0 / 128.0);
    }
    let mut warm = [0.0f32; 400];
    pool.render(&source[..], InterpolationQuality::None, &mut warm);
    let mut first = [0.0f32; 64];
    pool.render(&source[..], InterpolationQuality::None, &mut first);
    // Two more chords on one frame: the second fades the heard one, the third replaces the
    // second, which nobody heard.
    silent_chord(&mut pool, 1_000, &mut check);
    silent_chord(&mut pool, 2_000, &mut check);
    let mut after = [0.0f32; 128];
    pool.render(&source[..], InterpolationQuality::None, &mut after);
    assert_eq!(events(), before, "no allocation or free");
    assert_eq!(
        (pool.voices.as_ptr(), pool.voices.capacity()),
        (storage, room)
    );
    assert!(worst_sounding <= 128, "{worst_sounding} sounding");
    assert!(worst_len <= room, "{worst_len} stored");
    let ids = |range: std::ops::Range<i64>| {
        (pool.voices.iter())
            .filter(|v| range.contains(&v.note_id))
            .count()
    };
    assert_eq!(ids(2_000..3_000), 128, "the last chord sounds");
    assert_eq!(ids(1_000..2_000), 0, "the unheard chord was replaced");
    // The heard chord faded out (96 frames) rather than being cut.
    let mut joined = first.to_vec();
    joined.extend_from_slice(&after);
    let step = largest_step(&joined);
    assert!(step <= 1.0 / 96.0 + 1e-5, "step {step}");
    assert!(after[90] > 0.0 && after[96..].iter().all(|v| v.abs() < 1e-6));
    assert_eq!(pool.active_voice_count(), 128);
}

#[test]
fn a_lowered_limit_fades_the_excess() {
    let source = [1.0f32; 2_000];
    let mut pool = VoicePool::new(6, RATE);
    for n in 0..6u8 {
        pool.note_on(60 + n, n as i64, 1.0, flat(), 1.0);
    }
    let mut warm = vec![0.0f32; 400];
    pool.render(&source[..], InterpolationQuality::None, &mut warm);
    let mut out = vec![0.0f32; 4];
    pool.render(&source[..], InterpolationQuality::None, &mut out);
    pool.set_active_limit(2);
    let fading: Vec<i64> = (pool.voices.iter().filter(|v| v.is_fading_out()))
        .map(|v| v.note_id)
        .collect();
    assert_eq!(fading, [0, 1, 2, 3], "the oldest four fade");
    let mut faded = vec![0.0f32; steal_fade() + 4];
    pool.render(&source[..], InterpolationQuality::None, &mut faded);
    out.extend_from_slice(&faded);
    assert!(
        largest_step(&out) <= 4.0 / steal_fade() as f32 + 1e-5,
        "{out:?}"
    );
    assert_eq!(pool.active_voice_count(), 2);
    pool.set_active_limit(100);
    assert_eq!(
        pool.active_limit(),
        6,
        "never above the polyphony it was built for"
    );
}

#[test]
fn a_full_storage_cuts_the_oldest_fading_voice() {
    let source = [1.0f32; 2_000];
    let mut out = vec![0.0f32; 4];
    // Room for two sounding and two fading voices; renders of 4 frames keep them in their fade.
    let mut pool = VoicePool::new(2, RATE);
    for id in 0..4 {
        pool.note_on(60, id, 1.0, flat(), 1.0);
        pool.render(&source[..], InterpolationQuality::None, &mut out);
    }
    pool.note_on(60, 4, 1.0, flat(), 1.0);
    let held: Vec<(i64, bool)> = (pool.voices.iter())
        .map(|v| (v.note_id, v.is_fading_out()))
        .collect();
    assert_eq!(held, [(1, true), (2, true), (3, false), (4, false)]);
    // The oldest fading voice goes, not the oldest voice: here a picked fade left voice 0
    // sounding and the newer 1..3 fading.
    let mut picked = VoicePool::new(2, RATE);
    picked.note_on(60, 0, 1.0, flat(), 1.0);
    for id in 1..4 {
        picked.note_on(60, id, 1.0, flat(), 1.0);
        picked.render(&source[..], InterpolationQuality::None, &mut out);
        picked.fade_out_where(|_, i| i == id, 1_000);
    }
    picked.note_on(60, 4, 1.0, flat(), 1.0);
    let ids: Vec<i64> = picked.voices.iter().map(|v| v.note_id).collect();
    assert_eq!(ids, [0, 2, 3, 4]);
}

/// The worst block a slice pool meets: a 128-note chord heard, then two more on one frame, all
/// inside one 256-frame block (note-ons and render).
#[test]
#[ignore = "benchmark: run in release"]
fn bench_three_128_note_chords_on_one_frame() {
    let source = noise(9, 96_000);
    let mut pool = VoicePool::new(128, RATE);
    pool.set_sinc_bank(Some(Arc::new(SincBank::new(8))));
    let mut out = vec![0.0f32; 256];
    let mut times = Vec::with_capacity(200);
    let mut note_ons = Vec::with_capacity(200);
    for round in 0..200 {
        pool.reset();
        for k in 0..128u8 {
            pool.note_on(k, k as i64, 1.0, flat(), 1.0 / 128.0);
        }
        pool.render(&source[..], InterpolationQuality::Sinc, &mut out);
        let started = std::time::Instant::now();
        for chord in 1..3i64 {
            for k in 0..128u8 {
                let id = chord * 1_000 + k as i64;
                pool.note_on_slice(k, id, 1.0, flat(), 0.5, span(round as f64, Some(9e4), 96));
            }
        }
        note_ons.push(started.elapsed().as_secs_f64() * 1e6);
        pool.render(&source[..], InterpolationQuality::Sinc, &mut out);
        times.push(started.elapsed().as_secs_f64() * 1e6);
        std::hint::black_box(&out);
    }
    times.sort_by(f64::total_cmp);
    note_ons.sort_by(f64::total_cmp);
    println!(
        "[bench] three 128-note chords on one frame, sinc: median {:.1} us, \
         worst {:.1} us (256 note-ons and one 256-frame block of 256 voices); the note-ons \
         alone: median {:.1} us, worst {:.1} us",
        times[times.len() / 2],
        times[times.len() - 1],
        note_ons[note_ons.len() / 2],
        note_ons[note_ons.len() - 1]
    );
}
