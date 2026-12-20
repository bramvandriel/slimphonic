use super::*;

const RATE: u32 = 48_000;
const HALF: f64 = 0.5;

/// Loops over `0..loop_len` while held; once released, plays straight on from the anchor's
/// wrapped place. Every frame reads as its own wrapped index, so a test sees where it was.
struct UntilRelease {
    loop_len: i64,
}

impl PlaybackSource for UntilRelease {
    fn len(&self) -> usize {
        i64::MAX as usize
    }

    fn read(&self, i: i64, release_anchor: Option<i64>) -> f32 {
        let at = match release_anchor {
            None => i.rem_euclid(self.loop_len),
            Some(anchor) => i - (anchor - anchor.rem_euclid(self.loop_len)),
        };
        at as f32
    }
}

fn held() -> AdsrParams {
    AdsrParams {
        delay_secs: 0.0,
        fall: Fall::Linear,
        attack_secs: 0.0,
        decay_secs: 0.0,
        sustain_level: 1.0,
        release_secs: 0.0,
        ..Default::default()
    }
}

fn render(pool: &mut VoicePool, source: &UntilRelease, frames: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
    let mut done = 0;
    while done < frames {
        let n = (frames - done).min(256);
        pool.render_voices_stereo(
            source,
            source,
            InterpolationQuality::None,
            &mut l[done..done + n],
            &mut r[done..done + n],
        );
        done += n;
    }
    l
}

fn keep_tempo_pool(rate: u32) -> VoicePool {
    let mut pool = VoicePool::new(16, rate as f32);
    pool.enable_keep_tempo(rate, 16);
    pool
}

#[test]
fn until_release_with_keys_keep_tempo_matches_the_plain_voice_delayed() {
    let source = UntilRelease { loop_len: 100 };
    let mut kt = keep_tempo_pool(RATE);
    let lead = kt.keep_tempo_lead();
    // Pitch 1: unstretched, so it must equal a plain voice `lead` frames late. The key goes
    // up after the lead has begun, so the playhead wraps the loop several times while the
    // anchor is still ahead of it.
    let off_at = lead + 700;
    let total = lead + off_at + 2_000;
    kt.note_on_keep_tempo(60, 0, HALF as f32, held(), 0.0, 1.0, HALF as f32);
    let mut got = render(&mut kt, &source, off_at);
    kt.note_off(60, true);
    got.extend(render(&mut kt, &source, total - off_at));

    let mut plain = VoicePool::new(1, RATE as f32);
    plain.note_on_at(60, 0, HALF as f32, held(), 0.0, 1.0);
    let mut want = render(&mut plain, &source, off_at);
    plain.note_off(60, true);
    want.extend(render(&mut plain, &source, total - lead - off_at));

    assert!(want.iter().any(|&x| x > 0.0));
    assert_eq!(got[lead..], want[..]);
}

#[test]
fn a_second_note_off_does_not_move_the_anchor() {
    let source = UntilRelease { loop_len: 100 };
    let run = |second_off_at: Option<usize>| {
        let mut pool = keep_tempo_pool(RATE);
        pool.note_on_keep_tempo(60, 0, HALF as f32, held(), 0.0, 1.0, HALF as f32);
        let mut out = render(&mut pool, &source, 1_000);
        pool.note_off(60, true);
        for step in 0..8 {
            if second_off_at == Some(step) {
                pool.note_off(60, true);
            }
            out.extend(render(&mut pool, &source, 700));
        }
        out
    };
    let once = run(None);
    // While the anchor is pending, and again after it has landed.
    assert_eq!(run(Some(1)), once);
    assert_eq!(run(Some(7)), once);
}

#[test]
fn a_retime_inside_the_lead_across_a_loop_wrap_releases_at_the_mapped_place() {
    // A rate with a short lead keeps the numbers small.
    let rate = 1_000;
    let mut pool = keep_tempo_pool(rate);
    let lead = pool.keep_tempo_lead();
    let before = UntilRelease { loop_len: 100 };
    pool.note_on_keep_tempo(60, 0, 1.0, held(), 250.0, 1.0, 1.0);
    render(&mut pool, &before, lead + 30);
    pool.note_off(60, true);
    render(&mut pool, &before, 10);
    let ahead = pool.voices[0].release_ahead.expect("pending");
    let head = pool.voices[0].playhead();
    assert!(head > 250.0 && ahead > 10.0, "{head} {ahead}");

    // The source doubles in length; the playhead, wrapped on the way, lands at the mapped
    // frame and the anchor stays `ahead` frames (doubled) in front of it.
    pool.retime(|raw, _| raw.rem_euclid(100.0), |f, _| f * 2.0);
    let mapped = (head.rem_euclid(100.0) * 2.0).round();
    assert_eq!(pool.voices[0].playhead(), mapped);
    let after = UntilRelease { loop_len: 200 };
    render(&mut pool, &after, (2.0 * ahead) as usize + 20);
    let anchor = pool.voices[0].release_started_at().expect("released");
    let want = (mapped + 2.0 * ahead).round() as i64;
    assert!((anchor - want).abs() <= 1, "{anchor} vs {want}");
}

#[test]
fn a_thirteenth_kept_tempo_key_steals_the_oldest() {
    let source = UntilRelease { loop_len: 100 };
    let mut pool = keep_tempo_pool(RATE);
    // A fifth up: stretchable, so each key takes a stretcher.
    for note in 0..KEEP_TEMPO_VOICES as u8 {
        pool.note_on_keep_tempo(40 + note, note as i64, 1.5, held(), 0.0, 1.0, 1.0);
    }
    render(&mut pool, &source, 256);
    assert_eq!(pool.active_voice_count(), KEEP_TEMPO_VOICES);
    assert!(pool.kt.as_ref().is_some_and(|k| k.spares.is_empty()));

    pool.note_on_keep_tempo(80, 99, 1.5, held(), 0.0, 1.0, 1.0);
    render(&mut pool, &source, 256);
    let notes: Vec<u8> = pool.voices.iter().map(|v| v.note).collect();
    assert_eq!(notes.len(), KEEP_TEMPO_VOICES, "{notes:?}");
    assert!(
        !notes.contains(&40),
        "the oldest key's stretcher was taken: {notes:?}"
    );
    assert!(notes.contains(&80));
    assert!(pool.voices.iter().all(|v| v.is_stretching()));
}

/// A constant source: a steady sum from the stretched voices, so a cut shows as one step.
struct Level(f32);

impl PlaybackSource for Level {
    fn len(&self) -> usize {
        i64::MAX as usize
    }

    fn read(&self, _: i64, _: Option<i64>) -> f32 {
        self.0
    }
}

/// Twelve stretched keys, settled; the pool for a thirteenth to steal from.
fn twelve_settled_stretched_keys() -> VoicePool {
    let slow_attack = AdsrParams {
        attack_secs: 0.05,
        ..held()
    };
    let mut pool = keep_tempo_pool(RATE);
    for note in 0..KEEP_TEMPO_VOICES as u8 {
        pool.note_on_keep_tempo(40 + note, note as i64, 1.5, slow_attack, 0.0, 1.0, 1.0);
    }
    render_level(&mut pool, 8_000);
    assert!(pool.kt.as_ref().is_some_and(|k| k.spares.is_empty()));
    pool
}

/// The left channel of `frames` frames in blocks of 256, the thirteenth key's slow attack too.
fn render_level(pool: &mut VoicePool, frames: usize) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
    for (l, r) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
        pool.render_stereo(&Level(0.5), &Level(0.5), InterpolationQuality::None, l, r);
    }
    l
}

fn thirteenth_key(pool: &mut VoicePool) {
    let slow_attack = AdsrParams {
        attack_secs: 0.05,
        ..held()
    };
    pool.note_on_keep_tempo(80, 99, 1.5, slow_attack, 0.0, 1.0, 1.0);
}

#[test]
fn a_stretcher_stolen_for_a_thirteenth_key_fades_its_voice_out_without_a_step() {
    // The same pool twice, one without the thirteenth key: the difference is that key's own
    // attack and the stolen voice's loss, free of the stretchers' steady ripple.
    let run = |thirteenth: bool| {
        let mut pool = twelve_settled_stretched_keys();
        let mut out = render_level(&mut pool, 256);
        if thirteenth {
            thirteenth_key(&mut pool);
        }
        out.extend(render_level(&mut pool, 2_048));
        out
    };
    let (with, without) = (run(true), run(false));
    let diff: Vec<f32> = with.iter().zip(&without).map(|(a, b)| a - b).collect();
    let jump = (diff.windows(2).map(|w| (w[1] - w[0]).abs())).fold(0.0, f32::max);
    // A cut drops the stolen voice's whole level in one frame; the fade spreads it over about
    // a hundred (the voices' level is whatever the stretchers settle at: measured).
    let voice = without[255] / KEEP_TEMPO_VOICES as f32;
    assert!(voice > 0.01, "the voices sound: {voice}");
    assert!(
        jump < voice / 10.0,
        "largest step {jump}, a cut's is {voice}"
    );
}

#[test]
fn a_stretcher_shortage_never_has_more_than_twelve_stretchers_in_use() {
    let mut pool = twelve_settled_stretched_keys();
    thirteenth_key(&mut pool);
    for note in 0..3 {
        pool.note_on_keep_tempo(90 + note, 100 + note as i64, 1.5, held(), 0.0, 1.0, 1.0);
    }
    for _ in 0..40 {
        render_level(&mut pool, 64);
        let held = pool.voices.iter().filter(|v| v.is_stretching()).count();
        let spare = pool.kt.as_ref().map_or(0, |k| k.spares.len());
        assert_eq!(held + spare, KEEP_TEMPO_VOICES);
    }
    assert!(pool.voices.iter().filter(|v| v.is_stretching()).count() <= KEEP_TEMPO_VOICES);
}

#[test]
fn the_key_waiting_for_a_stolen_stretcher_sounds_within_the_fade() {
    let fade = (STEAL_FADE_SECS * RATE as f32).round() as usize;
    let mut pool = twelve_settled_stretched_keys();
    thirteenth_key(&mut pool);
    let newest_stretches = |pool: &VoicePool| {
        pool.voices
            .iter()
            .any(|v| v.note == 80 && v.is_stretching())
    };
    // Inside the fade it waits; the block that runs past the fade hands it the stretcher.
    render_level(&mut pool, fade - 8);
    assert!(!newest_stretches(&pool));
    let mut pool = twelve_settled_stretched_keys();
    thirteenth_key(&mut pool);
    render_level(&mut pool, fade + 8);
    assert!(newest_stretches(&pool));
}

#[test]
fn a_stretcher_shortage_allocates_nothing() {
    let mut pool = twelve_settled_stretched_keys();
    let events = || alloc_counter::thread_alloc_count() + alloc_counter::thread_free_count();
    let before = events();
    thirteenth_key(&mut pool);
    render_level_in_place(&mut pool);
    assert_eq!(events(), before, "no allocation or free");
}

/// Blocks into buffers made once, so the count sees the pool only.
fn render_level_in_place(pool: &mut VoicePool) {
    let (mut l, mut r) = ([0.0f32; 256], [0.0f32; 256]);
    for _ in 0..8 {
        pool.render_stereo(
            &Level(0.5),
            &Level(0.5),
            InterpolationQuality::None,
            &mut l,
            &mut r,
        );
    }
}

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

/// `frames` of `pool` over `source`, in blocks of `cut` frames, also cut at each frame in `at`
/// (a host cuts at its events); `act` runs at the start of each block with its frame.
fn render_cut<S: PlaybackSource + ?Sized>(
    pool: &mut VoicePool,
    source: &S,
    frames: usize,
    cut: usize,
    at: &[usize],
    mut act: impl FnMut(&mut VoicePool, usize),
) -> (Vec<f32>, Vec<f32>) {
    let mut points: Vec<usize> = (0..frames).step_by(cut.min(frames)).collect();
    points.extend(at.iter().copied().filter(|&p| p < frames));
    points.push(frames);
    points.sort_unstable();
    points.dedup();
    let (mut l, mut r) = (vec![0.0; frames], vec![0.0; frames]);
    for w in points.windows(2) {
        act(pool, w[0]);
        pool.render_stereo(
            source,
            source,
            InterpolationQuality::None,
            &mut l[w[0]..w[1]],
            &mut r[w[0]..w[1]],
        );
    }
    (l, r)
}

/// Every cut of the render gives the whole render's bits, and the whole render sounds.
fn assert_cut_independent(run: impl Fn(usize) -> (Vec<f32>, Vec<f32>)) {
    let bits = |(l, r): (Vec<f32>, Vec<f32>)| -> Vec<u32> {
        l.into_iter().chain(r).map(f32::to_bits).collect()
    };
    let whole = run(usize::MAX);
    assert!(whole.0.iter().any(|v| v.abs() > 0.01), "the render sounds");
    let whole = bits(whole);
    for cut in [53, 1, 97, 700] {
        assert!(bits(run(cut)) == whole, "cut every {cut} frames");
    }
}

const FRAMES: usize = 16_000;

fn stretched_note(pitch: f32) -> VoicePool {
    let mut pool = keep_tempo_pool(RATE);
    pool.note_on_keep_tempo(60, 0, pitch, held(), 0.0, 0.8, 1.0);
    pool
}

#[test]
fn a_stretched_key_renders_the_same_bits_whatever_the_block_cuts() {
    let source = noise(11, 40_000);
    for pitch in [0.75, 1.5] {
        assert_cut_independent(|cut| {
            let mut pool = stretched_note(pitch);
            render_cut(&mut pool, source.as_slice(), FRAMES, cut, &[], |_, _| {})
        });
    }
}

/// Loops while held, and once released ends at `end`, as a Fwd + release loop ends at Play End.
struct EndsAfterRelease {
    end: usize,
}

impl PlaybackSource for EndsAfterRelease {
    fn len(&self) -> usize {
        i64::MAX as usize
    }

    fn len_after_release(&self, _: i64) -> usize {
        self.end
    }

    fn read(&self, i: i64, _: Option<i64>) -> f32 {
        (i.rem_euclid(100) as f32 + 1.0) / 100.0
    }
}

#[test]
fn a_released_key_ends_at_the_sources_end_after_release_even_with_the_envelope_off() {
    let source = EndsAfterRelease { end: 3_000 };
    for pitch in [1.0, 1.5] {
        let mut pool = stretched_note(pitch);
        let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
        for block in 0..80 {
            if block == 4 {
                // The Envelope switch off: the key ends nothing but the loop.
                pool.note_off(60, false);
            }
            pool.render_stereo(&source, &source, InterpolationQuality::None, &mut l, &mut r);
        }
        assert_eq!(pool.active_voice_count(), 0, "pitch {pitch}");
    }
}

#[test]
fn a_delayed_key_waits_silent_then_plays_the_undelayed_bits_whatever_the_block_cuts() {
    const DELAY: usize = 700;
    let source = noise(13, 40_000);
    for pitch in [0.75, 1.0, 1.5] {
        let plain = render_cut(
            &mut stretched_note(pitch),
            source.as_slice(),
            FRAMES,
            usize::MAX,
            &[],
            |_, _| {},
        )
        .0;
        for cut in [usize::MAX, 53, 1, 97] {
            let mut pool = stretched_note(pitch);
            pool.delay_newest(60, DELAY);
            let delayed = render_cut(&mut pool, source.as_slice(), FRAMES, cut, &[], |_, _| {}).0;
            assert!(delayed[..DELAY].iter().all(|&v| v == 0.0), "{pitch} {cut}");
            let same = delayed[DELAY..]
                .iter()
                .zip(&plain)
                .all(|(a, b)| a.to_bits() == b.to_bits());
            assert!(same, "pitch {pitch}, cut {cut}");
        }
    }
}

#[test]
fn mid_note_tunings_and_a_slice_tune_render_the_same_bits_whatever_the_block_cuts() {
    let source = noise(12, 60_000);
    let steps = [
        (0, 2.0),
        (5_000, 4.0),
        (5_001, -3.0),
        (9_500, 0.0),
        (12_345, 7.0),
    ];
    let at: Vec<usize> = steps.iter().map(|s| s.0).collect();
    for slice_tune in [1.0, 1.2] {
        assert_cut_independent(|cut| {
            let mut pool = stretched_note(1.5);
            pool.voices[0].slice_tune = slice_tune;
            let act = |pool: &mut VoicePool, frame: usize| {
                for &(_, value) in steps.iter().filter(|s| s.0 == frame) {
                    pool.express_newest(60, ExpressionKind::Tuning, value);
                }
            };
            render_cut(&mut pool, source.as_slice(), FRAMES, cut, &at, act)
        });
    }
}

#[test]
fn a_released_loop_and_a_retime_render_the_same_bits_whatever_the_block_cuts() {
    let source = UntilRelease { loop_len: 100 };
    let (off_at, retime_at) = (5_000, 9_000);
    assert_cut_independent(|cut| {
        let mut pool = stretched_note(1.5);
        let act = |pool: &mut VoicePool, frame: usize| {
            if frame == off_at {
                pool.note_off(60, true);
            }
            if frame == retime_at {
                pool.retime(|raw, _| raw.rem_euclid(100.0), |f, _| f * 2.0);
            }
        };
        let (l, r) = render_cut(&mut pool, &source, FRAMES, cut, &[off_at, retime_at], act);
        // The anchor landed, and where it did is part of the bits compared.
        assert!(pool.voices.iter().all(|v| v.release_started_at().is_some()));
        (l, r)
    });
}

#[test]
fn a_source_end_and_the_stretcher_drain_stop_on_the_same_frame_whatever_the_block_cuts() {
    // Not a multiple of any cut, so the end falls inside a block.
    let source = noise(13, 6_007);
    let run = |cut: usize| {
        let mut pool = stretched_note(1.5);
        let out = render_cut(&mut pool, source.as_slice(), FRAMES, cut, &[], |_, _| {});
        assert_eq!(pool.active_voice_count(), 0, "cut {cut}: the voice drained");
        out
    };
    let last_sound = |(l, _): &(Vec<f32>, Vec<f32>)| l.iter().rposition(|&v| v != 0.0);
    let whole = run(usize::MAX);
    assert!(last_sound(&whole).is_some_and(|i| i > 6_000 && i < FRAMES - 100));
    for cut in [53, 1, 97, 700] {
        let got = run(cut);
        assert_eq!(last_sound(&got), last_sound(&whole), "cut {cut}");
        assert!(got == whole, "cut {cut}");
    }
}

#[test]
fn a_thirteenth_key_steal_renders_the_same_bits_whatever_the_block_cuts() {
    assert_cut_independent(|cut| {
        let slow_attack = AdsrParams {
            attack_secs: 0.05,
            ..held()
        };
        let mut pool = keep_tempo_pool(RATE);
        for note in 0..KEEP_TEMPO_VOICES as u8 {
            pool.note_on_keep_tempo(40 + note, note as i64, 1.5, slow_attack, 0.0, 1.0, 1.0);
        }
        let source = Level(0.5);
        render_cut(&mut pool, &source, 4_000, cut, &[], |_, _| {});
        let act = |pool: &mut VoicePool, frame: usize| {
            if frame == 0 {
                pool.note_on_keep_tempo(80, 99, 1.5, slow_attack, 0.0, 1.0, 1.0);
            }
        };
        render_cut(&mut pool, &source, 6_000, cut, &[], act)
    });
}

#[test]
fn pan_pressure_and_brightness_in_flight_with_a_tuning_render_the_same_bits_whatever_the_block_cuts(
) {
    let source = noise(14, 60_000);
    let events = [
        (3_000, ExpressionKind::Pan, 0.1),
        (6_500, ExpressionKind::Tuning, 3.0),
        (6_500, ExpressionKind::Pressure, 0.9),
        (6_501, ExpressionKind::Brightness, 0.9),
        (11_111, ExpressionKind::Pan, 0.8),
        (11_111, ExpressionKind::Brightness, 0.2),
    ];
    let at: Vec<usize> = events.iter().map(|e| e.0).collect();
    assert_cut_independent(|cut| {
        let mut pool = stretched_note(1.5);
        let act = |pool: &mut VoicePool, frame: usize| {
            for &(_, kind, value) in events.iter().filter(|e| e.0 == frame) {
                pool.express_newest(60, kind, value);
            }
        };
        render_cut(&mut pool, source.as_slice(), FRAMES, cut, &at, act)
    });
}

#[test]
fn tunings_past_both_pitch_clamps_and_on_a_chunk_boundary_render_the_same_bits_whatever_the_block_cuts(
) {
    let source = noise(15, 90_000);
    // Frame 4096 is a multiple of the 256-frame chunk; the big steps pass the clamps (0.25, 4).
    let steps = [
        (2_000, -36.0),
        (4_096, 0.0),
        (6_000, 30.0),
        (8_192, -2.0),
        (10_001, 40.0),
    ];
    let at: Vec<usize> = steps.iter().map(|s| s.0).collect();
    for pitch in [0.75, 1.5] {
        assert_cut_independent(|cut| {
            let mut pool = stretched_note(pitch);
            let act = |pool: &mut VoicePool, frame: usize| {
                for &(_, value) in steps.iter().filter(|s| s.0 == frame) {
                    pool.express_newest(60, ExpressionKind::Tuning, value);
                }
            };
            render_cut(&mut pool, source.as_slice(), FRAMES, cut, &at, act)
        });
    }
}

/// How far below the note's peak the loudest sample is that a normal render misses after its
/// voice drained: the same note over the source with silence appended keeps running, and its
/// output after the drain frame is what the drain cut off.
fn drain_loss_db(pitch: f32, tuning: Option<(usize, f64)>) -> f64 {
    let sound = noise(13, 6_007);
    let mut padded = sound.clone();
    padded.resize(60_000, 0.0);
    let run = |source: &[f32]| {
        let mut pool = stretched_note(pitch);
        let mut drained = None;
        let act = |pool: &mut VoicePool, frame: usize| {
            if let Some((_, value)) = tuning.filter(|t| t.0 == frame) {
                pool.express_newest(60, ExpressionKind::Tuning, value);
            }
            if pool.active_voice_count() == 0 {
                drained.get_or_insert(frame);
            }
        };
        let out = render_cut(&mut pool, source, FRAMES, 1, &[], act);
        (out, drained)
    };
    let (short, drained) = run(&sound);
    let (long, _) = run(&padded);
    let drained = drained.expect("the voice drained");
    assert!(drained > 6_000 && drained < FRAMES, "drained at {drained}");
    let peak = short
        .0
        .iter()
        .chain(&short.1)
        .fold(0.0f32, |m, v| m.max(v.abs()));
    assert!(
        short.0[..drained] == long.0[..drained],
        "before the drain they agree"
    );
    let missed = long.0[drained..]
        .iter()
        .chain(&long.1[drained..])
        .fold(0.0f32, |m, v| m.max(v.abs()));
    20.0 * (missed.max(1e-12) as f64 / peak as f64).log10()
}

#[test]
fn the_drain_cuts_nothing_audible_off_the_stretcher_tail() {
    // A tuning at 2000 takes a 1.5 key (and a 0.75 one) past the low clamp.
    for (pitch, tuning) in [(0.75, None), (1.5, None), (1.5, Some((2_000, -36.0)))] {
        let db = drain_loss_db(pitch, tuning);
        println!("drain loss at pitch {pitch} {tuning:?}: {db:.1} dB");
        assert!(db < -90.0, "pitch {pitch} {tuning:?}: {db} dB");
    }
}
