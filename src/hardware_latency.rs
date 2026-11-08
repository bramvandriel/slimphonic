//! Measuring the round trip of a hardware pair (External Hardware plan, section 6): five
//! pings out through an Output Bus, the time each takes to come back through an Input Bus,
//! and the rule that turns the five into one base latency. Pure; the engine writes the pings
//! (`audio/hardware_bus.rs`) and `app_bus_hardware.rs` runs the measurement.

use crate::app_bus_hardware::Signal;

/// Pings per measurement.
pub(crate) const PING_COUNT: usize = 5;
/// Between one ping and the next, in seconds.
const PING_SPACING_S: f64 = 0.3;
/// How long the last ping is listened for, in seconds.
pub(crate) const LAST_REPLY_WINDOW_S: f64 = 1.0;
/// Replies further apart than this are not one stable latency, in ms.
const MAX_SPREAD_MS: f64 = 1.0;
/// Replies needed for a result.
const MIN_REPLIES: usize = 3;
/// The click's length in seconds and its level (-12 dB).
const CLICK_SECONDS: f64 = 0.001;
const CLICK_LEVEL: f32 = 0.251_188_64;
/// How long a MIDI ping's note sounds, in ms.
pub(crate) const NOTE_MS: u64 = 50;
/// The key and velocity of a MIDI ping.
pub(crate) const NOTE_KEY: u8 = 60;
pub(crate) const NOTE_VELOCITY: u8 = 100;
/// Samples either side of a detected onset where the reply's peak is looked for.
const PEAK_BEFORE: usize = 64;
const PEAK_AFTER: usize = 512;

/// Said above the row of a pair never measured, for an audio pair.
pub(crate) const AUDIO_HINT: &str = "Set the unit to dry or bypass";
/// Said above the row of a MIDI Output Bus returning as audio: the onset is the reply.
pub(crate) const ATTACK_HINT: &str = "Use a patch with a fast attack";

/// What a ping is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PingKind {
    Audio,
    Midi,
}

/// What is counted as the reply to a ping.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Count {
    /// The click's own loudest sample, found again in the Input Bus's audio.
    ClickPeak,
    /// The onset of the note's sound in the Input Bus's audio.
    NoteAttack,
    /// The first note-on the Input Bus's device sends.
    NoteOn,
}

/// What an Output Bus of signal `out` sends in a pair returning into an Input Bus of `back`.
/// The pair's four kinds as one table; `count_of` is its other column.
pub(crate) fn send_of(out: Signal, back: Signal) -> PingKind {
    match (out, back) {
        (Signal::Audio, Signal::Audio) | (Signal::Audio, Signal::Midi) => PingKind::Audio,
        (Signal::Midi, Signal::Audio) | (Signal::Midi, Signal::Midi) => PingKind::Midi,
    }
}

/// What is counted as the reply for a pair of Output Bus signal `out` and Input Bus signal `back`.
pub(crate) fn count_of(out: Signal, back: Signal) -> Count {
    match (out, back) {
        (Signal::Audio, Signal::Audio) => Count::ClickPeak,
        (Signal::Midi, Signal::Audio) => Count::NoteAttack,
        (Signal::Audio, Signal::Midi) | (Signal::Midi, Signal::Midi) => Count::NoteOn,
    }
}

/// The hint above the row of a pair never measured (plan, section 6); none when a MIDI
/// device answers.
pub(crate) fn hint_of(out: Signal, back: Signal) -> Option<&'static str> {
    match count_of(out, back) {
        Count::ClickPeak => Some(AUDIO_HINT),
        Count::NoteAttack => Some(ATTACK_HINT),
        Count::NoteOn => None,
    }
}

/// When the five pings leave, as frames of the engine's output frame clock.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct PingPlan {
    pub kind: PingKind,
    pub at_frames: [u64; PING_COUNT],
}

impl PingPlan {
    /// Five pings 300 ms apart, the first at `first_frame`.
    pub(crate) fn new(kind: PingKind, first_frame: u64, sample_rate: u32) -> Self {
        let spacing = (PING_SPACING_S * sample_rate as f64).round() as u64;
        Self {
            kind,
            at_frames: std::array::from_fn(|i| first_frame + spacing * i as u64),
        }
    }

    /// The frame after which the last reply is no longer waited for.
    pub(crate) fn ends_at(&self, sample_rate: u32) -> u64 {
        self.at_frames[PING_COUNT - 1] + (LAST_REPLY_WINDOW_S * sample_rate as f64).round() as u64
    }
}

/// What five replies come to.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Outcome {
    /// The median round trip in ms.
    Base(f64),
    /// The replies spread over this many ms.
    Unstable(f64),
    /// Too few replies came back.
    Nothing,
}

/// The median of the replies that came (round trips in ms), if at least three did and they
/// agree within a millisecond.
pub(crate) fn outcome(replies: &[Option<f64>; PING_COUNT]) -> Outcome {
    let mut seen: Vec<f64> = replies.iter().flatten().copied().collect();
    if seen.len() < MIN_REPLIES {
        return Outcome::Nothing;
    }
    seen.sort_by(f64::total_cmp);
    let spread = seen[seen.len() - 1] - seen[0];
    if spread > MAX_SPREAD_MS {
        return Outcome::Unstable(spread);
    }
    Outcome::Base(seen[seen.len() / 2])
}

/// The audio ping: a 1 ms half-sine burst at -12 dB.
pub(crate) fn click(sample_rate: u32) -> Vec<f32> {
    let len = ((CLICK_SECONDS * sample_rate as f64).round() as usize).max(2);
    (0..len)
        .map(|k| CLICK_LEVEL * (std::f64::consts::PI * k as f64 / len as f64).sin() as f32)
        .collect()
}

/// The index of the loudest sample (the earliest on a tie): the feature of a click that
/// survives the trip, whatever the detector's idea of where an attack starts.
fn peak_index(samples: &[f32]) -> usize {
    let mut best = (0, 0.0f32);
    for (i, s) in samples.iter().enumerate() {
        if s.abs() > best.1 {
            best = (i, s.abs());
        }
    }
    best.0
}

/// The round trip of each audio ping in `mono` (the take that began at output frame
/// `start_frame`), in ms. `started[i]` is the frame ping `i` actually left at. Each ping's
/// reply is the first onset between its click's own peak and the next ping (the last one: a
/// second), moved to the loudest sample around it, compared with the click's own loudest.
pub(crate) fn audio_replies(
    mono: &[f32],
    start_frame: u64,
    started: &[Option<u64>; PING_COUNT],
    click: &[f32],
    sample_rate: u32,
) -> [Option<f64>; PING_COUNT] {
    let onsets = onsets::detect(mono, sample_rate, &onsets::Config::DEFAULT);
    let click_peak = peak_index(click) as i64;
    std::array::from_fn(|i| {
        let sent = started[i]? as i64 - start_frame as i64 + click_peak;
        let until = match started.get(i + 1).copied().flatten() {
            Some(next) => next as i64 - start_frame as i64,
            None => sent + (LAST_REPLY_WINDOW_S * sample_rate as f64) as i64,
        };
        let onset = onsets
            .iter()
            .map(|&o| o as i64)
            .find(|&o| o + PEAK_AFTER as i64 > sent && o < until)?;
        let from = (onset - PEAK_BEFORE as i64).max(0) as usize;
        let to = (onset as usize + PEAK_AFTER).min(mono.len());
        let reply = (from + peak_index(mono.get(from..to)?)) as i64;
        Some((reply - sent) as f64 * 1000.0 / sample_rate as f64)
    })
}

/// The delay of each MIDI ping's note: the first onset in `mono` from the note's due frame
/// (`started[i]`) to the next ping (the last: within a second), in ms. The onset frame itself
/// is the reply, since a note has no click to align against.
pub(crate) fn attack_replies(
    mono: &[f32],
    start_frame: u64,
    started: &[Option<u64>; PING_COUNT],
    sample_rate: u32,
) -> [Option<f64>; PING_COUNT] {
    let onsets = onsets::detect(mono, sample_rate, &onsets::Config::DEFAULT);
    std::array::from_fn(|i| {
        let sent = started[i]? as i64 - start_frame as i64;
        let until = match started.get(i + 1).copied().flatten() {
            Some(next) => next as i64 - start_frame as i64,
            None => sent + (LAST_REPLY_WINDOW_S * sample_rate as f64) as i64,
        };
        let onset = onsets
            .iter()
            .map(|&o| o as i64)
            .find(|&o| o + PEAK_BEFORE as i64 > sent && o < until)?;
        Some((onset - sent) as f64 * 1000.0 / sample_rate as f64)
    })
}

/// The round trip of each MIDI ping: the first note-on after it left and before the next
/// (the last: within a second), in ms. Times are `live_events::now_ns`'s.
pub(crate) fn midi_replies(
    sent_ns: &[Option<u64>; PING_COUNT],
    note_ons_ns: &[u64],
) -> [Option<f64>; PING_COUNT] {
    std::array::from_fn(|i| {
        let sent = sent_ns[i]?;
        let until = sent_ns
            .get(i + 1)
            .copied()
            .flatten()
            .unwrap_or(sent + (LAST_REPLY_WINDOW_S * 1e9) as u64);
        let reply = note_ons_ns
            .iter()
            .copied()
            .find(|&t| t >= sent && t < until)?;
        Some((reply - sent) as f64 / 1e6)
    })
}

/// The Status line for a result on the pair's Input port `port`; `approximate` when the
/// input runs on a clock of its own.
pub(crate) fn outcome_text(outcome: Outcome, port: &str, approximate: bool) -> String {
    match outcome {
        Outcome::Base(ms) if approximate => format!("Latency {ms:.1} ms (approximate)"),
        Outcome::Base(ms) => format!("Latency {ms:.1} ms"),
        Outcome::Unstable(spread) => format!("Unstable (\u{b1}{:.1} ms): try again", spread / 2.0),
        Outcome::Nothing => {
            format!("No signal back on {port}: check the cable and the device's level")
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_median_of_five_becomes_the_base() {
        let replies = [Some(5.2), Some(5.0), Some(5.4), Some(5.1), Some(5.3)];
        assert_eq!(outcome(&replies), Outcome::Base(5.2));
        let with_a_miss = [Some(5.2), None, Some(5.4), Some(5.0), Some(5.3)];
        assert_eq!(outcome(&with_a_miss), Outcome::Base(5.3));
    }

    #[test]
    fn a_spread_over_a_millisecond_is_unstable() {
        let replies = [Some(5.0), Some(6.5), Some(5.1), Some(5.2), Some(5.0)];
        assert_eq!(outcome(&replies), Outcome::Unstable(1.5));
        assert!(outcome_text(outcome(&replies), "In 1", false).starts_with("Unstable"));
    }

    #[test]
    fn fewer_than_three_replies_is_nothing() {
        assert_eq!(
            outcome(&[Some(5.0), None, Some(5.0), None, None]),
            Outcome::Nothing
        );
        assert_eq!(outcome(&[None; PING_COUNT]), Outcome::Nothing);
    }

    #[test]
    fn the_click_is_one_millisecond_at_minus_twelve_db() {
        let click = click(48_000);
        assert_eq!(click.len(), 48);
        let peak = click.iter().fold(0.0f32, |m, s| m.max(s.abs()));
        let db = 20.0 * peak.log10();
        assert!((db + 12.0).abs() < 0.01, "{db} dB");
    }

    #[test]
    fn the_plan_spaces_the_pings_three_hundred_milliseconds() {
        let plan = PingPlan::new(PingKind::Audio, 1000, 48_000);
        assert_eq!(plan.at_frames[1] - plan.at_frames[0], 14_400);
        assert_eq!(plan.at_frames[0], 1000);
    }

    #[test]
    fn a_click_delayed_by_a_known_amount_reads_back_that_delay() {
        let rate = 48_000;
        let click = click(rate);
        let start = 10_000u64;
        let sent: [Option<u64>; PING_COUNT] =
            std::array::from_fn(|i| Some(start + 3000 + i as u64 * 14_400));
        let delay = 777usize;
        let mut mono = vec![0.0f32; 80_000];
        for s in sent.iter().flatten() {
            let at = (*s - start) as usize + delay;
            mono[at..at + click.len()].copy_from_slice(&click);
        }
        let replies = audio_replies(&mono, start, &sent, &click, rate);
        for reply in replies {
            let frames = reply.expect("a reply") * rate as f64 / 1000.0;
            assert!((frames - delay as f64).abs() < 1e-6, "{frames}");
        }
    }

    #[test]
    fn the_four_pair_kinds_map_to_a_send_and_a_count() {
        use Signal::{Audio, Midi};
        let table = [
            (
                Audio,
                Audio,
                PingKind::Audio,
                Count::ClickPeak,
                Some(AUDIO_HINT),
            ),
            (
                Midi,
                Audio,
                PingKind::Midi,
                Count::NoteAttack,
                Some(ATTACK_HINT),
            ),
            (Audio, Midi, PingKind::Audio, Count::NoteOn, None),
            (Midi, Midi, PingKind::Midi, Count::NoteOn, None),
        ];
        for (out, back, send, count, hint) in table {
            assert_eq!(send_of(out, back), send);
            assert_eq!(count_of(out, back), count);
            assert_eq!(hint_of(out, back), hint);
        }
    }

    #[test]
    fn a_note_delayed_by_a_known_amount_reads_back_that_delay_at_its_onset() {
        let rate = 48_000;
        let start = 10_000u64;
        let sent: [Option<u64>; PING_COUNT] =
            std::array::from_fn(|i| Some(start + 3000 + i as u64 * 14_400));
        let delay = 900usize;
        let mut mono = vec![0.0f32; 80_000];
        for s in sent.iter().flatten() {
            let at = (*s - start) as usize + delay;
            for (k, v) in mono[at..at + 2400].iter_mut().enumerate() {
                *v = 0.3 * (k as f32 * 0.2).sin() * (1.0 - k as f32 / 2400.0);
            }
        }
        for reply in attack_replies(&mono, start, &sent, rate) {
            let frames = reply.expect("a reply") * rate as f64 / 1000.0;
            assert!((frames - delay as f64).abs() < 128.0, "{frames}");
        }
    }

    #[test]
    fn midi_replies_pair_each_note_with_its_own_ping() {
        let sent = [Some(1_000_000_000), Some(1_300_000_000), None, None, None];
        let ons = [1_004_000_000, 1_305_000_000];
        let replies = midi_replies(&sent, &ons);
        assert_eq!(replies[0], Some(4.0));
        assert_eq!(replies[1], Some(5.0));
        assert_eq!(replies[2], None);
    }
}
