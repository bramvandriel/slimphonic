//! Aligns a source note's onset to the pre-roll and trims it to the kept length.

use onsets::Config;

/// Silence kept before the strike, so a decoder's start-up never touches it.
pub const PRE_ROLL_SECS: f32 = 0.002;
/// The level is measured over this long after the onset.
const LEVEL_SECS: f32 = 0.2;
/// With no flux peak, the strike is the first sample this share of the loudest.
const ATTACK_SHARE: f32 = 0.1;

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Length {
    Short,
    Medium,
    Long,
}

pub fn pre_roll_frames(rate: u32) -> usize {
    (PRE_ROLL_SECS * rate as f32).round() as usize
}

/// Seconds of real decay kept after the strike at the root `midi`: seven register groups of
/// 12 semitones from A0 (the last, A6-C8, is 15).
pub fn kept_seconds(length: Length, midi: u8) -> f32 {
    const TABLE: [[f32; 7]; 3] = [
        [4.0, 3.0, 2.5, 2.0, 1.5, 1.2, 0.8],
        [8.0, 6.0, 5.0, 4.0, 3.0, 2.0, 1.2],
        [12.0, 10.0, 8.0, 6.0, 4.0, 3.0, 2.0],
    ];
    let group = (usize::from(midi.saturating_sub(21)) / 12).min(6);
    TABLE[length as usize][group]
}

/// The frame where the first strike starts: the first sample at `share` of the loudest when a
/// source asks for that (a pluck the piano's flux detector places late), else the flux peak, or
/// with none the first sample at `ATTACK_SHARE`.
pub fn onset_frame(
    interleaved: &[f32],
    channels: usize,
    rate: u32,
    share: Option<f32>,
) -> Option<usize> {
    let mono = onsets::mono_of(interleaved, channels);
    if share.is_none() {
        if let Some(&frame) = onsets::detect(&mono, rate, &Config::DEFAULT).first() {
            return Some(frame);
        }
    }
    let peak = mono.iter().fold(0.0f32, |m, s| m.max(s.abs()));
    if peak == 0.0 {
        return None;
    }
    let share = share.unwrap_or(ATTACK_SHARE);
    mono.iter().position(|s| s.abs() >= peak * share)
}

/// The note with its onset on the pre-roll, cut to the kept length (or what the source has).
pub fn cut(
    interleaved: &[f32],
    channels: u16,
    rate: u32,
    length: Length,
    midi: u8,
    share: Option<f32>,
) -> Result<Vec<f32>, String> {
    let ch = usize::from(channels);
    let onset =
        onset_frame(interleaved, ch, rate, share).ok_or("no onset found: the note is silent")?;
    let pre = pre_roll_frames(rate);
    let wanted = pre + (kept_seconds(length, midi) * rate as f32).round() as usize;
    let (pad, start) = (pre.saturating_sub(onset), onset.saturating_sub(pre));
    let available = interleaved.len() / ch - start;
    let copied = (wanted - pad).min(available);
    let mut out = vec![0.0; pad * ch];
    out.extend_from_slice(&interleaved[start * ch..(start + copied) * ch]);
    Ok(out)
}

/// RMS in dB of the first 200 ms from the onset, all channels together.
pub fn level_db(
    interleaved: &[f32],
    channels: u16,
    rate: u32,
    share: Option<f32>,
) -> Result<f32, String> {
    let ch = usize::from(channels);
    let onset =
        onset_frame(interleaved, ch, rate, share).ok_or("no onset found: the note is silent")?;
    let end = (onset + (LEVEL_SECS * rate as f32) as usize).min(interleaved.len() / ch);
    let window = &interleaved[onset * ch..end * ch];
    let mean = window.iter().map(|s| f64::from(*s).powi(2)).sum::<f64>() / window.len() as f64;
    Ok((10.0 * mean.log10()) as f32)
}
