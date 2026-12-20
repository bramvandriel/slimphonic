//! The softest layer's tail. The source's author equalised every layer's strike to one level,
//! which also raises the softest layer's noise and rumble: at some roots its tail, relative to
//! its own strike, is far louder and duller than the next layer's, and a soft note that keeps
//! that tail steps in level and tone against the layer above it for as long as it is held.

use crate::cut::onset_frame;

/// A layer's tail is noise where it sits more than this many dB above the next layer's.
pub const TAIL_EXCESS_DB: f32 = 2.0;
/// The level match against the next layer's recording is read over the 0.1 s before the fade.
const MATCH_FROM_SECS: f32 = 0.3;
/// The fade from the strike's recording to the next layer's runs over this stretch after the
/// onset: late enough that the strike and its first decay stay the softest layer's.
const FADE_FROM_SECS: f32 = 0.4;
const FADE_TO_SECS: f32 = 0.7;

/// The level 1.0-1.5 s after the onset relative to the first 200 ms, in dB, all channels
/// together: how much a note's tail still holds of its strike. `None` when the file ends before
/// the window or the note is silent.
pub fn tail_db(interleaved: &[f32], channels: u16, rate: u32) -> Option<f32> {
    let ch = usize::from(channels);
    let onset = onset_frame(interleaved, ch, rate, None)?;
    let at = |secs: f32| onset + (secs * rate as f32) as usize;
    if at(1.5) > interleaved.len() / ch {
        return None;
    }
    let (attack, tail) = (
        power(interleaved, ch, onset, at(0.2)),
        power(interleaved, ch, at(1.0), at(1.5)),
    );
    (attack > 0.0 && tail > 0.0).then(|| (10.0 * (tail / attack).log10()) as f32)
}

/// Mean power of the frames `from..to`, all channels together.
fn power(interleaved: &[f32], ch: usize, from: usize, to: usize) -> f64 {
    let w = &interleaved[from * ch..to * ch];
    w.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / w.len().max(1) as f64
}

/// Replaces `soft`'s tail with the recording `next` of the same key one layer up: the strike
/// stays `soft`'s, `next` (aligned on the two onsets and scaled to `soft`'s level over the 0.1 s
/// before the fade) takes over in an equal-power fade, the two being unrelated takes. `soft` ends
/// where `next` does if that is earlier. False, `soft` untouched, when either is silent there or
/// too short for the fade.
pub fn splice_tail(
    soft: &mut Vec<f32>,
    soft_onset: usize,
    next: &[f32],
    next_onset: usize,
    ch: usize,
    rate: u32,
) -> bool {
    let at = |secs: f32| soft_onset + (secs * rate as f32) as usize;
    let offset = soft_onset as i64 - next_onset as i64;
    let end = (soft.len() / ch).min((next.len() as i64 / ch as i64 + offset).max(0) as usize);
    let (from, fade_from, fade_to) = (at(MATCH_FROM_SECS), at(FADE_FROM_SECS), at(FADE_TO_SECS));
    let in_next = |j: usize| (j as i64 - offset) as usize;
    if end <= fade_to || offset > from as i64 {
        return false;
    }
    let (p_soft, p_next) = (
        power(soft, ch, from, fade_from),
        power(next, ch, in_next(from), in_next(fade_from)),
    );
    if !(p_soft > 0.0 && p_next > 0.0) {
        return false;
    }
    let gain = (p_soft / p_next).sqrt() as f32;
    for j in fade_from..end {
        let w = ((j - fade_from) as f32 / (fade_to - fade_from) as f32).min(1.0);
        let (keep, take) = (
            (w * std::f32::consts::FRAC_PI_2).cos(),
            (w * std::f32::consts::FRAC_PI_2).sin() * gain,
        );
        for c in 0..ch {
            soft[j * ch + c] = keep * soft[j * ch + c] + take * next[in_next(j) * ch + c];
        }
    }
    soft.truncate(end * ch);
    true
}
