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
