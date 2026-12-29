//! Where a whole sample holds a single note or a chord, and which. The sample is cut at its
//! onsets; YIN names a cut that holds one pitch, otherwise the energy per semitone, folded onto
//! the twelve pitch classes, is matched against four chord shapes. A cut neither is sure of is
//! `Unclear` when it is pitched and gives nothing when it is not: a wrong name is worse than none.
//!
//! Known limits:
//! - At 48 kHz a lone note at C2 or below needs 0.17 s, C1 0.34 s, a bass at C2 or below a piece of
//!   0.27 s and at C1 or B0 0.44 s.
//! - At 48 kHz, not at 44.1, a chord of 0.17 to 0.34 s that repeats as slowly as C1 or B0 is
//!   `Unclear`: a major one on B2 or C3, or its first inversion with the root on B3 or C4 (E3 G3 C4).
//! - A change without an attack inside a cut under 0.8 s is not split. A piece that ends in another
//!   note this way can read `Unclear`.
//! - So can a note with strong inharmonic partials: a bell, a mallet, FM.
//! - A hollow triad (odd partials only) below D3 can read as the chord a third up: C3 E3 G3 as
//!   E minor.
//! - A bass whose third partial is foreign to the chord can pull the name: E2 under C major as
//!   E minor.
//! - A chord two or three octaves above its own root in the bass can read as that bass note alone:
//!   when it is quieter than the bass (from 6 to 10 dB on), or the octave between sounds too.
//! - A chord over any much louder bass can read as that bass or `Unclear`: C4 E4 G4 as sawtooths
//!   over an A1 12 dB louder as A1. So can a note with a second one less than 14 dB below it.
//! - Notes with a strong formant, sounding together, can read as their overtones' chord: E2 B2 E3
//!   as E major.
//! - One low note can read as a major chord over itself: an organ key with the 16' and the top
//!   drawbars (partials 1, 10, 12, 16, none of 7, 9, 11), a bass through a resonant filter that
//!   peaks near partial 5, a low sung "oh".
//! - A dominant seventh can lose its name, taken for noise: in any register over a bass without
//!   overtones from about 4 dB louder, and near C3 a short one under drums from 6 dB below it.
//! - A drum or another foreign low peak under a power chord gives "?" or nothing, also when the
//!   root is much louder.
//! - Rumble (noise mostly below 60 Hz) reads as a major or minor chord in 1 or 2 of 100 short
//!   pieces.
//! - A distorted low fifth can read as the note an octave below it, its difference tone.

use crate::{detect_root, note_hz, Detected};
use biquad::{BiquadCascade, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use fft::{BandAnalysis, BandPlan};

/// Raised with every change that can alter a result, so a saved one is known to be stale.
pub const DETECTOR_VERSION: u32 = 6;

/// Closer onsets make one area: YIN needs 100 ms at 44.1 kHz (95 at 48) and `ONSET_LEAD_SECS`
/// comes off, while longer would join sixteenths at 120 bpm (0.125 s) found a little early.
const MIN_AREA_SECS: f32 = 0.121;
/// A longer cut is read in pieces of at least this, or a change without an attack (a legato pad)
/// would go by unseen: shorter pieces find it closer, but leave less to tell semitones apart.
const PIECE_SECS: f32 = 0.4;
/// An area stops this long before the next onset, which may be found a little after its sound
/// begins: a few loud samples there would hide the silence between two notes.
const ONSET_LEAD_SECS: f32 = 0.02;
/// Quieter than this below the sample's peak counts as silence: a decayed tail, hum in a gap.
const QUIET_DB: f32 = -40.0;
/// The FFT lengths at 44.1 and 48 kHz (doubled per octave of sample rate), the longest that fits
/// is used. 16,384 samples (0.34 s) tell semitones apart from about D3, 8192 from about D4; twice
/// as long would smear quick chord changes. 4096 only checks a short note's partials.
const FFT_LENGTHS: [usize; 3] = [16_384, 8192, 4096];
/// How many of `FFT_LENGTHS` are fine enough to read a chord.
const CHORD_LENGTHS: usize = 2;
/// The semitones a chord is read from, D3 to B6: below, one runs into the next.
const CHORD_NOTES: std::ops::RangeInclusive<u8> = 50..=95;
/// The semitones below those, from C1.
const LOW_NOTES: std::ops::Range<u8> = 24..50;
/// Half the band, in semitones, the tuning is judged by: narrow enough that energy between two
/// semitones is missed.
const TUNING_HALF_BAND: f32 = 0.2;
/// The share of the energy that must lie from D3 up for the tuning to be judged at all.
const TUNING_SHARE: f32 = 0.01;
/// A note's fundamental holds at least this share of the power (-40 dB): lower takes a chord for
/// the note its period suggests, higher misses a bass note that is nearly all overtones.
const FUNDAMENTAL_SHARE: f32 = 1e-4;
/// A fundamental lower than this many FFT bins cannot be checked: a tone an octave up leaks more
/// than `FUNDAMENTAL_SHARE` into its band, so a short low power chord would read as a note.
const MIN_FUNDAMENTAL_BINS: f32 = 5.5;
/// Where a major chord sits on the partials of its own low root, two octaves up and three: its
/// partials, those below, those between that it leaves empty, and the most power one note holds
/// in the first against the second. Measured: a lone note 0.05 to 0.4 and up to 0.07, with a
/// chord as loud as it 4 to 28 and 3 to 20.
const CHORD_PARTIALS: [([&[usize]; 3], f32); 2] = [
    ([&[4, 5, 6], &[2, 3], &[7]], 3.0),
    ([&[8, 10, 12], &[2, 3, 4, 5, 6], &[7, 9, 11]], 1.0),
];
/// More than this between a chord's partials, against them, and it may be one bright note: a sung
/// or brassy one measured 0.06 to 0.2, a chord 0.01.
const MAX_BETWEEN: f32 = 0.02;
/// A note is not alone with more than this share of the power in tones below its partial 12 that
/// are none of its partials: a second note 14 dB down. With less, the note before it ringing on
/// costs a note its name; with more, more chords read as their loud bass.
const FOREIGN_SHARE: f32 = 0.04;
/// From C#1 to C#3 a semitone louder than both neighbours counts as a note under a power chord
/// from this share of the strongest one from D3 up: less is leakage.
const LOW_SHARE: f32 = 0.1;
/// The bass under a chord is looked for below this (G3 is the highest).
const BASS_CEILING_HZ: f32 = 200.0;
/// Not looked at for the bass: a kick there would pass for the fundamental of the low note the
/// chord's period suggests. Longer leaves more short chords without a bass.
const KICK_SECS: f32 = 0.1;
/// Level compression, `ln(1 + COMPRESSION * power)` with the strongest semitone at 1: higher
/// hears a chord's quiet tones, and its overtones as tones too.
const COMPRESSION: f32 = 20.0;
/// Every tone of a chord holds at least this share of the loudest pitch class, after the
/// compression: without it B D F, a diminished chord, reads as G7.
const TONE_SHARE: f32 = 0.35;
/// How far the best chord must beat the next reading (both fits are 0 to 1): lower names more
/// areas and more of them wrongly.
const MARGIN: f32 = 0.06;
/// Sound without a name or a clear period is pitched (`Unclear`) when more than this share of its
/// power is in semitones that stand apart; a dominant seventh needs that for its name too. The one
/// to tune on real samples: lower marks more sounds, noise and drums in the end. Measured on made
/// ones: low noise up to 0.25, drums and clicks 0, chords alone mostly from 0.6.
const PITCHED_SHARE: f32 = 0.3;
/// A semitone stands apart with this many times the power of each neighbour: a tone does, noise
/// and a drum's falling pitch spread out.
const APART: f32 = 4.0;

/// A stretch of the sample and what sounds there.
#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Area {
    /// In seconds, so a saved area holds at whatever rate the sample is decoded next time.
    pub from: f64,
    pub to: f64,
    pub reading: Reading,
    /// The least certain piece's, on a scale per sort of reading, so each needs its own
    /// threshold: a note's is YIN's confidence times the share of it that held the pitch (0.72
    /// to 1), a chord's is how far it beat the next reading (from `MARGIN`, rarely above 0.3), an
    /// unclear area's 0.
    #[serde(skip)]
    pub certainty: f32,
}

#[derive(Clone, Debug, PartialEq, serde::Serialize, serde::Deserialize)]
pub enum Reading {
    /// A MIDI note (60 is middle C).
    Note(u8),
    /// `root` and `bass` are pitch classes, 0 for C. One piece with a certain bass names it for the
    /// whole area, unless another is certain of a different one; `None` is usual when the chord
    /// itself reaches below G3.
    Chord {
        root: u8,
        kind: Kind,
        bass: Option<u8>,
    },
    /// Pitched, but no name is certain.
    Unclear,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum Kind {
    Major,
    Minor,
    Power,
    Dominant7,
}

/// Each kind with its tones as a 12-bit mask above the root.
const KINDS: [(Kind, chords::Mask); 4] = [
    (Kind::Major, chords::Kind::Major.shape().tones),
    (Kind::Minor, chords::Kind::Minor.shape().tones),
    (Kind::Power, chords::Kind::Power.shape().tones),
    (Kind::Dominant7, chords::Kind::Dominant7.shape().tones),
];

/// The areas of `mono` that hold one note, one chord or an unclear pitch, in order; `None` once
/// `keep_going`, asked before each piece, says stop. Offline and allocation-happy: never call it
/// from the audio thread.
pub fn analyse(mono: &[f32], sample_rate: u32, keep_going: &dyn Fn() -> bool) -> Option<Vec<Area>> {
    let peak = mono.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if peak <= 0.0 {
        return Some(Vec::new());
    }
    let quiet = peak * decibel::db_to_gain(QUIET_DB);
    let shortest = (MIN_AREA_SECS * sample_rate as f32) as usize;
    let spectra = Spectra::new(sample_rate);
    let tuning = spectra.tuning(mono);

    // Each with the pitch classes its pieces have in the bass.
    let mut areas: Vec<(Area, chords::Mask)> = Vec::new();
    for (from, to) in pieces(mono, sample_rate, shortest, quiet) {
        if !keep_going() {
            return None;
        }
        let piece = &mono[from..to];
        let Some((reading, certainty)) = spectra.read(piece, tuning) else {
            continue;
        };
        let bass = match reading {
            Reading::Chord { .. } => spectra.bass(piece, tuning).map_or(0, |bass| 1 << bass),
            Reading::Note(_) | Reading::Unclear => 0,
        };
        let secs = |frame: usize| frame as f64 / sample_rate as f64;
        let (from, to) = (secs(from), secs(to));
        match areas.last_mut() {
            Some((last, basses))
                if last.reading == reading && from - last.to < f64::from(MIN_AREA_SECS) =>
            {
                last.to = to;
                last.certainty = last.certainty.min(certainty);
                *basses |= bass;
            }
            _ => {
                let area = Area {
                    from,
                    to,
                    reading,
                    certainty,
                };
                areas.push((area, bass));
            }
        }
    }
    for (area, basses) in &mut areas {
        if let Reading::Chord { bass, .. } = &mut area.reading {
            *bass = (basses.count_ones() == 1).then(|| basses.trailing_zeros() as u8);
        }
    }
    Some(areas.into_iter().map(|(area, _)| area).collect())
}

/// How long each pitch class sounds in `areas`, in seconds (a chord counts for each of its
/// tones), and how many areas are named; an unclear one is in neither. What
/// `chords::names_follow_key` judges.
pub fn sounding_time(areas: &[Area]) -> ([f32; 12], usize) {
    let mut secs = [0.0; 12];
    let mut named = 0;
    for area in areas {
        let (root, tones) = match area.reading {
            Reading::Note(note) => (note, 1),
            Reading::Chord { root, kind, .. } => {
                let of_kind = KINDS.iter().find(|(k, _)| *k == kind);
                (root, of_kind.map_or(1, |(_, tones)| *tones))
            }
            Reading::Unclear => continue,
        };
        named += 1;
        for step in (0..12).filter(|step| tones >> step & 1 == 1) {
            secs[(root as usize + step) % 12] += (area.to - area.from) as f32;
        }
    }
    (secs, named)
}

/// The stretches to read: the sample cut at its onsets, none closer than `shortest` to the one
/// before, each cut without the silence at its ends and a long one in equal pieces.
fn pieces(mono: &[f32], sample_rate: u32, shortest: usize, quiet: f32) -> Vec<(usize, usize)> {
    let lead = (ONSET_LEAD_SECS * sample_rate as f32) as usize;
    let piece = ((PIECE_SECS * sample_rate as f32) as usize).max(1);
    let mut cuts = vec![0];
    for onset in onsets::detect(mono, sample_rate, &onsets::Config::DEFAULT) {
        if onset - cuts[cuts.len() - 1] >= shortest && mono.len() - onset >= shortest {
            cuts.push(onset);
        }
    }
    cuts.push(mono.len() + lead);
    let mut pieces = Vec::new();
    for cut in cuts.windows(2) {
        if let Some((from, to)) = sounding(mono, cut[0], cut[1] - lead, quiet) {
            let count = ((to - from) / piece).max(1);
            let at = |i: usize| from + (to - from) * i / count;
            pieces.extend((0..count).map(|i| (at(i), at(i + 1))));
        }
    }
    pieces
}

/// `from..to` without the silence at its ends.
fn sounding(mono: &[f32], from: usize, to: usize, quiet: f32) -> Option<(usize, usize)> {
    let loud = |x: &f32| x.abs() >= quiet;
    let first = mono[from..to].iter().position(loud)?;
    let last = mono[from..to].iter().rposition(loud)?;
    Some((from + first, from + last + 1))
}

/// The band around a fractional MIDI note, `half` semitones either way, in Hz.
fn band(note: f32, half: f32) -> (f32, f32) {
    let hz = |note: f32| 440.0 * ((note - 69.0) / 12.0).exp2();
    (hz(note - half), hz(note + half))
}

/// What repeats at the period of a note.
enum Period {
    /// The note, alone.
    Note,
    /// The note, with a chord on its partials.
    NoteUnderChord,
    /// The note, with others or its own bright partials.
    BrightNote,
    /// Something above it: the note itself does not sound.
    Unplayed,
    /// The note is too low to see whether it sounds.
    Unchecked,
}

/// The FFT plans of one sample rate, longest first.
struct Spectra {
    plans: [(usize, BandPlan); 3],
    sample_rate: u32,
}

impl Spectra {
    fn new(sample_rate: u32) -> Self {
        // Halvings from eight times the length, which 384 kHz takes: three at 44.1 and 48 kHz.
        let halvings = (384_000 / sample_rate.max(1)).clamp(1, 32).ilog2();
        Self {
            plans: FFT_LENGTHS.map(|len| {
                let len = (len * 8) >> halvings;
                (len, BandPlan::new(len, len))
            }),
            sample_rate,
        }
    }

    /// The power in each band over all of `samples`, by the first of `plans` that fits; `None`
    /// when none does. Only the ratios mean anything.
    fn powers(
        &self,
        plans: &[(usize, BandPlan)],
        samples: &[f32],
        bands: &[(f32, f32)],
    ) -> Option<Vec<f32>> {
        let (len, plan) = plans.iter().find(|(len, _)| *len <= samples.len())?;
        let mut sums = vec![0.0; bands.len()];
        for end in (*len..=samples.len()).step_by(len / 2) {
            let frame = BandAnalysis::new(plan, samples, end, self.sample_rate as f32)?;
            for (sum, &(lo, hi)) in sums.iter_mut().zip(bands) {
                *sum += frame.power_between(lo, hi);
            }
        }
        Some(sums)
    }

    fn whole_band(&self) -> (f32, f32) {
        (note_hz(12), self.sample_rate as f32 / 2.0)
    }

    /// How far the sample sits from A = 440 Hz, in semitones (-0.4 to 0.5): the offset, in steps
    /// of 10 cents, at which narrow bands on the semitones catch the most energy. 0 for a sample
    /// too short for the longest FFT.
    fn tuning(&self, mono: &[f32]) -> f32 {
        // The nearest to 0 first, so it wins a tie.
        let offsets = [0, 1, -1, 2, -2, 3, -3, 4, -4, 5].map(|step| step as f32 / 10.0);
        let mut bands = vec![self.whole_band()];
        for offset in offsets {
            bands.extend(CHORD_NOTES.map(|n| band(n as f32 + offset, TUNING_HALF_BAND)));
        }
        let Some(powers) = self.powers(&self.plans[..1], mono, &bands) else {
            return 0.0;
        };
        let mut best = (0.0, powers[0] * TUNING_SHARE);
        for (offset, notes) in offsets.iter().zip(powers[1..].chunks(CHORD_NOTES.len())) {
            let caught = notes.iter().sum();
            if caught > best.1 {
                best = (*offset, caught);
            }
        }
        best.0
    }

    fn read(&self, area: &[f32], tuning: f32) -> Option<(Reading, f32)> {
        let unclear = Some((Reading::Unclear, 0.0));
        match self.note(area, tuning) {
            Some((note, certainty, Period::Note)) => Some((Reading::Note(note), certainty)),
            Some((_, _, Period::BrightNote | Period::Unchecked)) => unclear,
            Some((_, _, Period::NoteUnderChord | Period::Unplayed)) => {
                self.chord(area, tuning).or(unclear)
            }
            None => self.chord(area, tuning),
        }
    }

    /// The MIDI note at whose period `area` repeats, how certain it is, and what repeats there.
    /// A chord repeats too, at a pitch below its notes that nobody plays (C4 with G4 at C3's
    /// period, C4 E4 G4 at C2's), but a real note sounds its fundamental. When C2 does sound
    /// under that chord, the chord shows in `CHORD_PARTIALS`.
    fn note(&self, area: &[f32], tuning: f32) -> Option<(u8, f32, Period)> {
        let found = detect_root(area, self.sample_rate).filter(Detected::is_certain)?;
        let pitch = found.note as f32 + found.cents / 100.0;
        // The whole band, the partials 1 to 12, then every semitone.
        let mut bands = vec![self.whole_band()];
        let partials: [f32; 12] = std::array::from_fn(|k| pitch + 12.0 * (k as f32 + 1.0).log2());
        let semitones = LOW_NOTES.chain(CHORD_NOTES).map(|n| n as f32 + tuning);
        let semitones: Vec<f32> = semitones.collect();
        bands.extend(partials.iter().chain(&semitones).map(|n| band(*n, 0.5)));
        let (len, _) = self.plans.iter().find(|(len, _)| *len <= area.len())?;
        let p = self.powers(&self.plans, area, &bands)?;
        let least = FUNDAMENTAL_SHARE * p[0];
        let lowest = MIN_FUNDAMENTAL_BINS * self.sample_rate as f32 / *len as f32;
        let sum = |partials: &[usize]| partials.iter().map(|k| p[*k]).sum::<f32>();
        // Higher partials lie about a semitone apart: up there a tone may be the note's own.
        let foreign = p[13..].windows(3).zip(&semitones[1..]).filter(|(p, n)| {
            let off = **n < partials[11] && partials.iter().all(|k| (*n - k).abs() >= 0.5);
            off && p[1] > APART * p[0].max(p[2])
        });
        let alone = foreign.map(|(p, _)| p[1]).sum::<f32>() <= FOREIGN_SHARE * p[0];
        // Not alone is no reason to ask `chord`: it would name the louder note's overtones.
        let mut period = if alone {
            Period::Note
        } else {
            Period::BrightNote
        };
        for ([chord, below, between], most) in CHORD_PARTIALS {
            // `least` on the right too: a sine's upper partials are rounding noise.
            if sum(chord) > most * sum(below) + least {
                if sum(between) > MAX_BETWEEN * sum(chord) {
                    period = Period::BrightNote;
                    break;
                }
                period = Period::NoteUnderChord;
            }
        }
        if bands[1].0 < lowest {
            period = Period::Unchecked;
        } else if p[1] < least {
            period = Period::Unplayed;
        }
        let note = (pitch - tuning).round() as u8;
        Some((note, found.confidence * found.agreement, period))
    }

    /// The pitch class of a certain bass note under a chord: YIN again, on what is left below the
    /// chord.
    fn bass(&self, area: &[f32], tuning: f32) -> Option<u8> {
        let params = FilterParams {
            kind: FilterKind::LowPass,
            freq_hz: BASS_CEILING_HZ,
            gain_db: 0.0,
            q: BUTTERWORTH_Q,
        };
        let coeffs = BiquadCoeffs::from_params(&params, self.sample_rate as f32);
        let mut low_pass = BiquadCascade::new(coeffs, 2);
        let low: Vec<f32> = area.iter().map(|x| low_pass.process(*x)).collect();
        let held = low.get((KICK_SECS * self.sample_rate as f32) as usize..)?;
        let (note, _, period) = self.note(held, tuning)?;
        let sounds = !matches!(period, Period::Unplayed | Period::Unchecked);
        (sounds && note_hz(note.into()) < BASS_CEILING_HZ).then_some(note % 12)
    }

    /// The best of the four kinds on the twelve roots, when it clearly beats every other one and
    /// one pitch class alone, which is no chord. `Unclear` for other pitched sound.
    fn chord(&self, area: &[f32], tuning: f32) -> Option<(Reading, f32)> {
        let notes = LOW_NOTES.chain(CHORD_NOTES);
        let mut bands: Vec<_> = notes.map(|n| band(n as f32 + tuning, 0.5)).collect();
        bands.push(self.whole_band());
        let mut all = self.powers(&self.plans[..CHORD_LENGTHS], area, &bands)?;
        let whole = all.pop()?;
        let around = all[LOW_NOTES.len() - 1..].windows(3);
        let apart = around.filter(|p| p[1] > APART * p[0].max(p[2]));
        let pitched = apart.map(|p| p[1]).sum::<f32>() > PITCHED_SHARE * whole;
        let unnamed = pitched.then_some((Reading::Unclear, 0.0));
        let powers = &all[LOW_NOTES.len()..];
        let strongest = powers.iter().copied().fold(f32::MIN_POSITIVE, f32::max);
        let mut chroma = [0.0f32; 12];
        for (note, power) in CHORD_NOTES.zip(powers) {
            chroma[note as usize % 12] += (COMPRESSION * power / strongest).ln_1p();
        }
        let length = chroma.iter().map(|c| c * c).sum::<f32>().sqrt();
        let loudest = chroma.iter().copied().fold(0.0, f32::max);
        // The cosine between the pitch classes and a shape, 0 when one of its tones is missing.
        let fit = |root: usize, tones: chords::Mask| {
            let on = (0..12).filter(|i| tones >> i & 1 == 1);
            let levels = on.map(|i| chroma[(root + i) % 12]);
            if levels.clone().any(|level| level < TONE_SHARE * loudest) {
                return 0.0;
            }
            levels.sum::<f32>() / (length * (tones.count_ones() as f32).sqrt())
        };
        let mut fits = Vec::new();
        for root in 0..12 {
            fits.push((fit(root, 1), None));
            fits.extend(KINDS.map(|(kind, tones)| (fit(root, tones), Some((root as u8, kind)))));
        }
        fits.sort_by(|a, b| b.0.total_cmp(&a.0));
        let margin = fits[0].0 - fits[1].0;
        let Some((root, kind)) = fits[0].1.filter(|_| margin >= MARGIN) else {
            return unnamed;
        };
        // C2 with a louder G2 leaves G and D, that one's overtones, from D3 up: G power, were it
        // not for the C. C1 has no neighbour below it here, so it is not checked.
        let low = all[..=LOW_NOTES.len()].windows(3);
        let foreign = low.zip(LOW_NOTES.skip(1)).any(|(p, note)| {
            let in_chord = [0, 7].contains(&((note + 12 - root) % 12));
            !in_chord && p[1] > p[0].max(p[2]).max(LOW_SHARE * strongest)
        });
        // Smeared noise fits four tones by chance. It fits the other kinds only as rumble, and
        // there this rule would cost real chords their names.
        if (kind == Kind::Dominant7 && !pitched) || (kind == Kind::Power && foreign) {
            return unnamed;
        }
        Some((
            Reading::Chord {
                root,
                kind,
                bass: None,
            },
            margin,
        ))
    }
}

#[cfg(test)]
mod tests;
