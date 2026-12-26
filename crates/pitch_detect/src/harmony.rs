//! Where a whole sample holds a single note or a chord, and which. The sample is cut at its
//! onsets; YIN names a cut that holds one pitch, otherwise the energy per semitone, folded onto
//! the twelve pitch classes, is matched against four chord shapes. A cut neither is sure of gives
//! nothing: a wrong name is worse than none.

use crate::{detect_root, note_hz, Detected};
use biquad::{BiquadCascade, BiquadCoeffs, FilterKind, FilterParams, BUTTERWORTH_Q};
use fft::{BandAnalysis, BandPlan};

/// Raised with every change that can alter a result, so a saved one is known to be stale.
pub const DETECTOR_VERSION: u32 = 2;

/// Closer onsets make one area: YIN needs 100 ms at 44.1 kHz (95 at 48) and `ONSET_LEAD_SECS`
/// comes off, while longer would join the sixteenths at 120 bpm.
const MIN_AREA_SECS: f32 = 0.125;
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
/// The most power one note's partials 4 to 6 hold against its partials 2 and 3. Measured: a lone
/// note 0.05 to 0.4 and a very bright one 2.3; with a chord on those partials 4 to 25.
const MAX_UPPER_PARTIALS: f32 = 3.0;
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

/// A stretch of the sample and what sounds there.
#[derive(Clone, Debug, PartialEq)]
pub struct Area {
    /// In seconds, so a saved area holds at whatever rate the sample is decoded next time.
    pub from: f64,
    pub to: f64,
    pub reading: Reading,
    /// The least certain piece's, on a scale per sort of reading, so each needs its own
    /// threshold: a note's is YIN's confidence times the share of it that held the pitch (0.72
    /// to 1), a chord's is how far it beat the next reading (from `MARGIN`, rarely above 0.3).
    pub certainty: f32,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Reading {
    /// A MIDI note (60 is middle C).
    Note(u8),
    /// `root` and `bass` are pitch classes, 0 for C. `bass` is `None` unless a single bass note
    /// is certain, which it seldom is when the chord itself reaches below G3.
    Chord {
        root: u8,
        kind: Kind,
        bass: Option<u8>,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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

/// The areas of `mono` that hold one note or one chord, in order. Offline and
/// allocation-happy: never call it from the audio thread.
pub fn analyse(mono: &[f32], sample_rate: u32) -> Vec<Area> {
    let peak = mono.iter().fold(0.0f32, |m, x| m.max(x.abs()));
    if peak <= 0.0 {
        return Vec::new();
    }
    let quiet = peak * decibel::db_to_gain(QUIET_DB);
    let shortest = (MIN_AREA_SECS * sample_rate as f32) as usize;
    let spectra = Spectra::new(sample_rate);
    let tuning = spectra.tuning(mono);

    let mut areas: Vec<Area> = Vec::new();
    for (from, to) in pieces(mono, sample_rate, shortest, quiet) {
        let Some((reading, certainty)) = spectra.read(&mono[from..to], tuning) else {
            continue;
        };
        let secs = |frame: usize| frame as f64 / sample_rate as f64;
        let (from, to) = (secs(from), secs(to));
        match areas.last_mut() {
            Some(last) if last.reading == reading && from - last.to < f64::from(MIN_AREA_SECS) => {
                last.to = to;
                last.certainty = last.certainty.min(certainty);
            }
            _ => areas.push(Area {
                from,
                to,
                reading,
                certainty,
            }),
        }
    }
    for area in &mut areas {
        if let Reading::Chord { bass, .. } = &mut area.reading {
            let frame = |secs: f64| (secs * sample_rate as f64).round() as usize;
            *bass = spectra.bass(&mono[frame(area.from)..frame(area.to)], tuning);
        }
    }
    areas
}

/// How long each pitch class sounds in `areas`, in seconds (a chord counts for each of its
/// tones), and how many areas there are: what `chords::names_follow_key` judges.
pub fn sounding_time(areas: &[Area]) -> ([f32; 12], usize) {
    let mut secs = [0.0; 12];
    for area in areas {
        let (root, tones) = match area.reading {
            Reading::Note(note) => (note, 1),
            Reading::Chord { root, kind, .. } => {
                let of_kind = KINDS.iter().find(|(k, _)| *k == kind);
                (root, of_kind.map_or(1, |(_, tones)| *tones))
            }
        };
        for step in (0..12).filter(|step| tones >> step & 1 == 1) {
            secs[(root as usize + step) % 12] += (area.to - area.from) as f32;
        }
    }
    (secs, areas.len())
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

    /// How far the sample sits from A = 440 Hz, in semitones (-0.5 to 0.5): the offset, in steps
    /// of 10 cents, at which narrow bands on the semitones catch the most energy.
    fn tuning(&self, mono: &[f32]) -> f32 {
        // The nearest to 0 first, so it wins a tie.
        let offsets = [0, 1, -1, 2, -2, 3, -3, 4, -4, 5, -5].map(|step| step as f32 / 10.0);
        let mut bands = vec![self.whole_band()];
        for offset in offsets {
            bands.extend(CHORD_NOTES.map(|n| band(n as f32 + offset, TUNING_HALF_BAND)));
        }
        let Some(powers) = self.powers(&self.plans, mono, &bands) else {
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
        match self.note(area, tuning) {
            Some((note, certainty, true)) => Some((Reading::Note(note), certainty)),
            _ => self.chord(area, tuning),
        }
    }

    /// The MIDI note at whose period `area` repeats, how certain it is, and whether it sounds
    /// alone. A chord repeats too, at a pitch below its notes that nobody plays (C4 with G4 at
    /// C3's period, C4 E4 G4 at C2's), but a real note sounds its fundamental. When C2 does sound
    /// under that chord, its partials 4 to 6 are stronger than one note's.
    fn note(&self, area: &[f32], tuning: f32) -> Option<(u8, f32, bool)> {
        let found = detect_root(area, self.sample_rate).filter(Detected::is_certain)?;
        let pitch = found.note as f32 + found.cents / 100.0;
        let mut bands = vec![self.whole_band()];
        bands.extend((1..=6).map(|k| band(pitch + 12.0 * (k as f32).log2(), 0.5)));
        let (len, _) = self.plans.iter().find(|(len, _)| *len <= area.len())?;
        let p = self.powers(&self.plans, area, &bands)?;
        let least = FUNDAMENTAL_SHARE * p[0];
        let lowest = MIN_FUNDAMENTAL_BINS * self.sample_rate as f32 / *len as f32;
        if bands[1].0 < lowest || p[1] < least {
            return None;
        }
        // `least` on the right too: a sine's upper partials are rounding noise.
        let alone = p[4] + p[5] + p[6] <= MAX_UPPER_PARTIALS * (p[2] + p[3]) + least;
        let note = (pitch - tuning).round() as u8;
        Some((note, found.confidence * found.agreement, alone))
    }

    /// The pitch class of a certain bass note under a chord, judged by its first 2 s: YIN again,
    /// on what is left below the chord.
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
        let note = self.note(held, tuning)?.0;
        (note_hz(note.into()) < BASS_CEILING_HZ).then_some(note % 12)
    }

    /// The best of the four kinds on the twelve roots, when it clearly beats every other one and
    /// one pitch class alone, which is no chord.
    fn chord(&self, area: &[f32], tuning: f32) -> Option<(Reading, f32)> {
        let bands: Vec<_> = CHORD_NOTES.map(|n| band(n as f32 + tuning, 0.5)).collect();
        let powers = self.powers(&self.plans[..CHORD_LENGTHS], area, &bands)?;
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
        let (root, kind) = fits[0].1.filter(|_| margin >= MARGIN)?;
        let bass = None;
        Some((Reading::Chord { root, kind, bass }, margin))
    }
}

#[cfg(test)]
mod tests;
