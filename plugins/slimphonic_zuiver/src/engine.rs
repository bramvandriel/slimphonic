//! The audio half of Zuiver: the pitch tracker, the shifter of the chosen Mode, the
//! correction ring and their scratch, all allocated in `Engine::new` (called from
//! `activate`, never from the callback).
//!
//! One chunk is: mono sum -> tracker -> each estimate through `Follow` (the note) and
//! `Correction` (the glide) into the ring ->
//! shifter with a lookup over the ring. The caller cuts a block into chunks of at most
//! [`Engine::chunk`] frames (at most [`CHUNK`], and under the tracker's `max_call_frames`),
//! so the outputs never depend on the host's block size.

use crate::correction::{
    high_fade, ratio_of, Correction, CorrectionParams, FAST_MAX_CENTS, FAST_MAX_CENTS_PER_S,
    HIGH_ZONE_ENTER_HZ, HIGH_ZONE_LEAVE_HZ, PRECISE_MAX_CENTS, PRECISE_MAX_CENTS_PER_S,
};
use crate::midi_targets::MidiTargets;
use crate::ring::EstimateRing;
use pitch_detect::{Follow, PitchTracker, CEILING_MARGIN};
use stretch::pitch::PitchShifter;

/// The most frames a tracker + shifter call takes.
pub const CHUNK: usize = 1024;
/// The detector's range: Fast's floor is G#2 (plan D-F), Precise's goes lower.
const FAST_FLOOR_HZ: f32 = 100.0;
const PRECISE_FLOOR_HZ: f32 = 70.0;
const CEILING_HZ: f32 = 1000.0;
/// The highest pitch the tracker reports; the Fast shifter is built for it, so no period the
/// tracker voices is clamped.
const TRACKER_EDGE_HZ: f32 = CEILING_HZ * CEILING_MARGIN;
/// The largest host block the ring is sized for besides the shifters' reach (8192 frames at
/// 96 kHz). The chunking means a block never has to fit, so this is margin.
const LARGEST_HOST_BLOCK: usize = 8192;

/// Which shifter runs. A change restarts the plugin (`Shared::mode`, `plugin_process`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mode {
    Fast,
    Precise,
}

impl Mode {
    pub fn from_value(value: f64) -> Self {
        if value.round() >= 1.0 {
            Mode::Precise
        } else {
            Mode::Fast
        }
    }

    fn index(self) -> usize {
        self as usize
    }
}

/// The shifter of the active Mode: one arm each.
enum Shifter {
    Fast(Box<psola::Shifter>),
    Precise(Box<PitchShifter>),
}

/// What the panel's readout shows at the end of a chunk: the estimate covering the audio the
/// user hears at that moment, the stream position less the Mode's latency. The newest estimate
/// is made `latency - lag` earlier than the sound it will shape (about 85 ms in Precise), so
/// the triangles would lead the voice they follow; looking the ring up at the latency keeps
/// them in step.
#[derive(Clone, Copy, Debug, PartialEq, Default)]
pub struct Heard {
    /// The pitch of the voice; 0 while no voice is detected.
    pub heard_hz: f32,
    /// The pitch the audio is being moved to (heard x the ratio applied); 0 while there is no
    /// note to pull to (unvoiced, or an empty set).
    pub output_hz: f32,
    pub voiced: bool,
}

pub struct Engine {
    mode: Mode,
    tracker: PitchTracker,
    follow: Follow,
    correction: Correction,
    /// The voice is above the high zone's entry and has not come back under its exit.
    high: bool,
    midi: MidiTargets,
    sample_rate: f32,
    shifter: Shifter,
    ring: EstimateRing,
    /// The most frames one chunk takes: [`CHUNK`], or the tracker's call limit when lower.
    chunk: usize,
    mono: Box<[f32]>,
    in_l: Box<[f32]>,
    in_r: Box<[f32]>,
    /// The frames `stage_input` last staged.
    staged: usize,
    /// Each Mode's latency at this rate, indexed by `Mode::index`.
    latencies: [u32; 2],
}

pub(crate) fn fast_config(sample_rate: u32, tracker: &PitchTracker) -> psola::Config {
    psola::Config {
        sample_rate,
        floor_hz: FAST_FLOOR_HZ,
        ceiling_hz: TRACKER_EDGE_HZ,
        hop_frames: tracker.hop_frames(),
        decimation: tracker.decimation(),
        estimate_lag_frames: tracker.estimate_lag_frames(),
        decimated_lag_samples: tracker.decimated_lag_samples(),
        max_call_frames: tracker.max_call_frames(),
    }
}

/// The scrubbed copy of a channel: a non-finite sample is silence, so no shifter ever sees
/// one (the host's guard silences an effect whose block holds a NaN).
fn scrub(from: &[f32], to: &mut [f32]) {
    for (t, &f) in to.iter_mut().zip(from) {
        *t = if f.is_finite() { f } else { 0.0 };
    }
}

impl Engine {
    pub fn new(sample_rate: u32, mode: Mode) -> Self {
        let fast_tracker = PitchTracker::new(sample_rate, FAST_FLOOR_HZ, CEILING_HZ);
        let fast_config = fast_config(sample_rate, &fast_tracker);
        let latencies = [
            psola::latency_frames(&fast_config) as u32,
            stretch::pitch::latency_frames(sample_rate) as u32,
        ];
        let (tracker, shifter) = match mode {
            Mode::Fast => {
                let shifter = Shifter::Fast(Box::new(psola::Shifter::new(fast_config)));
                (fast_tracker, shifter)
            }
            Mode::Precise => (
                PitchTracker::new(sample_rate, PRECISE_FLOOR_HZ, CEILING_HZ),
                Shifter::Precise(Box::new(PitchShifter::new(sample_rate))),
            ),
        };
        // Below 44.1 kHz the tracker's call limit is under CHUNK (957 frames at 32 kHz).
        let chunk = CHUNK.min(tracker.max_call_frames());
        let reach = latencies.into_iter().max().unwrap_or(0) as usize
            + LARGEST_HOST_BLOCK
            + tracker.estimate_lag_frames();
        let ring = EstimateRing::new(reach / tracker.hop_frames() + 8);
        Self {
            mode,
            tracker,
            follow: Follow::new(),
            correction: Correction::default(),
            high: false,
            midi: MidiTargets::new(f64::from(sample_rate)),
            sample_rate: sample_rate as f32,
            shifter,
            ring,
            chunk,
            mono: vec![0.0; chunk].into_boxed_slice(),
            in_l: vec![0.0; chunk].into_boxed_slice(),
            in_r: vec![0.0; chunk].into_boxed_slice(),
            staged: 0,
            latencies,
        }
    }

    /// The most frames [`Engine::stage_input`] takes at once; the caller cuts a block to this.
    pub fn chunk(&self) -> usize {
        self.chunk
    }

    /// The MIDI targets the played notes drive (see `midi_targets`).
    pub fn midi(&mut self) -> &mut MidiTargets {
        &mut self.midi
    }

    /// The latency the plugin has in `mode` at this engine's rate.
    pub fn latency_in(&self, mode: Mode) -> u32 {
        self.latencies[mode.index()]
    }

    #[cfg(test)]
    pub fn ring_capacity(&self) -> usize {
        self.ring.capacity()
    }

    #[cfg(test)]
    pub fn ring(&self) -> &EstimateRing {
        &self.ring
    }

    /// Tracker, shifter and ring back to a new engine's state, frames from 0.
    pub fn reset(&mut self) {
        self.tracker.reset();
        self.follow.reset();
        self.correction.reset();
        self.high = false;
        self.midi.reset();
        match &mut self.shifter {
            Shifter::Fast(s) => s.reset(),
            Shifter::Precise(s) => s.reset(),
        }
        self.ring.clear();
        self.staged = 0;
    }

    /// Copies the next chunk's input (at most [`Engine::chunk`] frames; `None` is silence) into the
    /// engine, scrubbed, before any output slice exists: a host may hand us one buffer for
    /// input and output.
    pub fn stage_input(&mut self, input: Option<(&[f32], &[f32])>, len: usize) {
        let n = len.min(self.chunk);
        self.staged = n;
        let (in_l, in_r) = (&mut self.in_l[..n], &mut self.in_r[..n]);
        match input {
            Some((l, r)) => {
                scrub(&l[..n], in_l);
                scrub(&r[..n], in_r);
            }
            None => {
                in_l.fill(0.0);
                in_r.fill(0.0);
            }
        }
    }

    /// Runs the staged chunk into `out_l`/`out_r` (the staged length each). Returns what the
    /// panel shows at the chunk's end.
    pub fn process_staged(
        &mut self,
        out_l: &mut [f32],
        out_r: &mut [f32],
        params: &CorrectionParams,
        voice_st: f32,
    ) -> Heard {
        let n = self.staged;
        assert!(
            out_l.len() == n && out_r.len() == n,
            "the outputs are the staged length"
        );
        let (in_l, in_r) = (&self.in_l[..n], &self.in_r[..n]);
        let mono = &mut self.mono[..n];
        for ((m, &l), &r) in mono.iter_mut().zip(in_l.iter()).zip(in_r.iter()) {
            *m = 0.5 * (l + r);
        }

        let (max_cents, max_cents_per_s) = match self.mode {
            Mode::Fast => (FAST_MAX_CENTS, FAST_MAX_CENTS_PER_S),
            Mode::Precise => (PRECISE_MAX_CENTS, PRECISE_MAX_CENTS_PER_S),
        };
        let fast_voice = self.mode == Mode::Fast && voice_st != 0.0;
        let ring = &mut self.ring;
        let (follow, correction, high, sample_rate) = (
            &mut self.follow,
            &mut self.correction,
            &mut self.high,
            self.sample_rate,
        );
        let (midi, lag) = (&self.midi, self.tracker.estimate_lag_frames() as u64);
        self.tracker.process(mono, |e| {
            // A voiced estimate decides the zone; an unvoiced one (the tracker flipping at its
            // own edge among them) leaves it alone.
            if e.voiced {
                if e.f0_hz > HIGH_ZONE_ENTER_HZ {
                    *high = true;
                } else if e.f0_hz < HIGH_ZONE_LEAVE_HZ {
                    *high = false;
                }
            }
            if *high {
                // The shifter's exact dry path, and a correction that starts again from
                // nothing on the way out (its glide from 0, the note chosen afresh).
                follow.reset();
                correction.reset();
                ring.push(e.frame, 1.0, e.f0_hz, false, e.voiced, false);
                return;
            }
            // An estimate is made the moment the newest sample it needed arrived, `lag`
            // frames after the frame it describes: the notes played up to that moment
            // choose its target (a later note cannot be known), so a note-on changes the
            // audio heard `latency - lag` after it was played.
            let ahead = (e.frame + lag) as i64 - midi.frame() as i64;
            let (attract, keep) = midi.masks_at(ahead).unwrap_or((params.notes, params.notes)); // None: MIDI Off;
            let followed = follow.step(&e, attract, keep, params.hold);
            let applied = correction.step(
                e.frame,
                sample_rate,
                &followed,
                params,
                max_cents,
                max_cents_per_s,
            );
            // No note is no correction: the shifter takes its exact-identity path, except
            // that a voice with Voice moved stays voiced at ratio 1, so Voice alone colours it
            // (an unvoiced grain stream is hoarse).
            let targeted = followed.current_note.is_some();
            let voiced = targeted || (fast_voice && e.voiced && e.f0_hz > FAST_FLOOR_HZ + 0.05);
            ring.push(
                e.frame,
                ratio_of(applied * high_fade(e.f0_hz)),
                e.f0_hz,
                voiced,
                e.voiced,
                targeted,
            );
        });
        let latency = u64::from(self.latencies[self.mode.index()]);
        let shown = ring.shown((midi.frame() + n as u64).saturating_sub(latency));
        let heard = Heard {
            heard_hz: shown.map_or(0.0, |(heard, _)| heard),
            output_hz: shown.and_then(|(_, output)| output).unwrap_or(0.0),
            voiced: shown.is_some(),
        };

        let lookup = |frame: u64| ring.lookup(frame);
        match &mut self.shifter {
            Shifter::Fast(s) => {
                let (decimated, newest) = self.tracker.decimated_history();
                s.process(
                    &psola::Input {
                        left: in_l,
                        right: in_r,
                        decimated,
                        decimated_newest_frame: newest,
                        character_st: voice_st,
                    },
                    &lookup,
                    out_l,
                    out_r,
                );
            }
            Shifter::Precise(s) => s.process(
                &stretch::pitch::Input {
                    left: in_l,
                    right: in_r,
                    character_st: voice_st,
                },
                &lookup,
                out_l,
                out_r,
            ),
        }
        self.midi.advance(n);
        heard
    }
}
