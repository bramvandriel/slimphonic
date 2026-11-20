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
