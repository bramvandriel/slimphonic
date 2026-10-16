//! Voices: note-on and note-off, stealing under the Voices cap, and the
//! chaos generators a voice makes when it needs them.

use chaos_osc::{AnyChaos, Calibrations, ChaosOsc};
use envelope::{Envelope, Stage};
use xorshift::XorShift64Star;

use crate::comb::CombVoice;
use crate::dsp::{self, CutoffFade, MixFade, NoiseState, MIX_FADE_SEMITONES};
use crate::params::*;
use crate::render::BlockSettings;
use crate::AudioState;

/// Voice slots: every voice that may sound plus room for as many fading
/// out after a steal, so a steal never has to wait for a slot.
pub(crate) const VOICE_SLOTS: usize = 2 * MAX_VOICES;
/// A stolen voice's fade-out: long enough not to click at any pitch, short
/// enough that the cap holds almost at once.
pub(crate) const STEAL_FADE_SECS: f64 = 0.003;

#[derive(Clone, Copy, Default)]
pub(crate) struct Voice {
    pub(crate) note: u8,
    pub(crate) velocity: f32,
    /// Its note-on's place in `AudioState::notes_started`: the lower, the
    /// older.
    pub(crate) age: u64,
    /// Frames of its steal fade-out left (`steal_frames` long); 0 while
    /// it isn't being stolen.
    pub(crate) steal_left: u32,
    /// Per oscillator, per unison voice, in cycles (not wrapped).
    pub(crate) phases: [[f64; MAX_UNISON]; NUM_OSC],
    /// Per target oscillator and unison voice, the phases of its own
    /// detuned copies of Osc 1 and Osc 2 (index 0, 1), for cross-mod into
    /// a stack (see the top of this file).
    pub(crate) mod_phases: [[[f64; 2]; MAX_UNISON]; NUM_OSC],
    /// Per oscillator playing a chaos waveform (Osc 1 and 2 only), its
    /// generator (see the top of this file).
    pub(crate) chaos: [Option<AnyChaos>; NUM_CHAOS_OSC],
    /// Per chaos oscillator, the two one-poles following the mean of its
    /// FM bend (`render::Voice::chaos_osc_sample`), 1 at note-on.
    pub(crate) fm_mean: [[f64; 2]; NUM_CHAOS_OSC],
    /// Per oscillator, Noise's slope-filter state.
    pub(crate) noise: [NoiseState; NUM_OSC],
    /// Per unison voice of the one oscillator that stacks (Osc 3), the
    /// slope states of its own copies of Osc 1 and Osc 2 (`mod_phases`).
    pub(crate) mod_noise: [[NoiseState; 2]; MAX_UNISON],
    pub(crate) env: Envelope,
    pub(crate) fade: CutoffFade,
    /// Left, right: the LP/HP/BP filter, and a comb's low-pass after it.
    pub(crate) filter: [dsp::Svf; 2],
    /// The filter this voice runs. It follows Filter Type at once between
    /// Off, LP, HP and BP; a switch to or from a comb waits for `filter_gate`
    /// to close (`render::Voice::step_filter_gate`).
    pub(crate) filter_kind: FilterKind,
    /// How much of the filter is heard, along an S-curve: 1 but while a
    /// switch to or from a comb fades out the old filter and in the new
    /// (below 0, the new one runs unheard while it settles).
    pub(crate) filter_gate: f64,
    /// The Filter Mix (0..1), slewed toward the param through
    /// `filter_mix_follow` so a jump doesn't click
    /// (`render::Voice::slew_filter_mix`).
    pub(crate) filter_mix: f64,
    pub(crate) filter_mix_follow: f64,
    /// A comb's wet/dry fade (the comb types' Fade In and Fade Out).
    pub(crate) mix_fade: MixFade,
    pub(crate) comb: CombVoice,
}

impl Voice {
    /// Counts against the Voices cap: sounding and not being stolen.
    pub(crate) fn is_sounding(&self) -> bool {
        !self.env.is_idle() && self.steal_left == 0
    }

    /// How loud it is now, for picking the quietest released voice.
    pub(crate) fn loudness(&self) -> f32 {
        self.env.level() * self.velocity
    }

    /// Makes the chaos generators this block needs that the voice doesn't
    /// have yet (after its note-on, or a waveform change), seeded from
    /// `rng` in voice order: a copy of a stored start (a tenth of a
    /// microsecond) at its Freedom, which picks Duffing's start. A kept one
    /// takes the block's Freedom; one for an oscillator no longer on chaos
    /// goes. Without `calibrations` (before `activate`) none is made.
    pub(crate) fn ensure_generators(
        &mut self,
        block: &BlockSettings,
        rng: &mut XorShift64Star,
        calibrations: Option<&'static Calibrations>,
    ) {
        for (o, slot) in self.chaos.iter_mut().enumerate() {
            match block.chaos[o] {
                Some(kind) if block.chaos_needed[o] => match slot {
                    Some(generator) if generator.kind() == kind => {
                        generator.set_freedom(block.freedom[o]);
                    }
                    slot => {
                        if let Some(calibrations) = calibrations {
                            let seed = rng.next_u64();
                            *slot = Some(AnyChaos::new(
                                kind,
                                block.sample_rate(),
                                block.freedom[o],
                                seed,
                                calibrations,
                            ));
                        }
                    }
                },
                Some(_) => {}
                None => *slot = None,
            }
        }
    }
}

impl AudioState {
    /// A steal's fade-out in frames, at least one.
    pub(crate) fn steal_frames(&self) -> u32 {
        (STEAL_FADE_SECS * self.sample_rate_or_default())
            .round()
            .max(1.0) as u32
    }

    /// Voices that count against the Voices cap: sounding and not being
    /// stolen.
    pub(crate) fn sounding(&self) -> usize {
        self.voices.iter().filter(|v| v.is_sounding()).count()
    }

    /// Which sounding voice a steal takes: the quietest released one (the
    /// older on a tie), else the oldest held one.
    pub(crate) fn steal_candidate(&self) -> Option<usize> {
        let sounding = || {
            self.voices
                .iter()
                .enumerate()
                .filter(|(_, v)| v.is_sounding())
        };
        let released = sounding()
            .filter(|(_, v)| v.env.stage() == Stage::Release)
            .min_by(|(_, a), (_, b)| {
                a.loudness()
                    .total_cmp(&b.loudness())
                    .then(a.age.cmp(&b.age))
            });
        released
            .or_else(|| sounding().min_by_key(|(_, v)| v.age))
            .map(|(i, _)| i)
    }

    /// Starts voice `idx`'s steal fade-out.
    pub(crate) fn steal(&mut self, idx: usize) {
        let frames = self.steal_frames();
        self.voices[idx].steal_left = frames;
    }

    /// Steals until at most `limit` voices sound.
    pub(crate) fn steal_down_to(&mut self, limit: usize) {
        let mut sounding = self.sounding();
        while sounding > limit {
            match self.steal_candidate() {
                Some(idx) => self.steal(idx),
                None => break,
            }
            sounding -= 1;
        }
    }

    /// Holds the Voices cap after it was lowered.
    pub(crate) fn enforce_voice_limit(&mut self) {
        self.steal_down_to(voice_limit(self.p[PARAM_VOICES]));
    }

    pub(crate) fn note_on(&mut self, key: i16, velocity: f64) {
        let fade_from = dsp::fade_target_hz(
            self.p[PARAM_FILTER_CUTOFF],
            self.p[PARAM_FILTER_FADE_IN_SEMITONES],
        );
        let mix_fade_from = self.p[PARAM_FILTER_FADE_IN_SEMITONES] / MIX_FADE_SEMITONES;
        let filter_mix = filter_mix_fraction(self.p[PARAM_FILTER_MIX]);
        let filter_mode = FilterMode::from_value(self.p[PARAM_FILTER_TYPE]);
        let comb = self.comb_settings(filter_mode);
        // One held voice per key (see the top of this file).
        for idx in 0..VOICE_SLOTS {
            let v = &self.voices[idx];
            if v.is_sounding() && v.note == key as u8 && v.env.stage() != Stage::Release {
                self.steal(idx);
            }
        }
        // Room for this note under the cap.
        self.steal_down_to(voice_limit(self.p[PARAM_VOICES]) - 1);
        // The first free slot; with every slot busy (more steals than the
        // spare slots within one fade), the fade nearest its end is cut.
        let idx = self
            .voices
            .iter()
            .position(|v| v.env.is_idle())
            .or_else(|| {
                (0..VOICE_SLOTS)
                    .filter(|&i| self.voices[i].steal_left > 0)
                    .min_by_key(|&i| self.voices[i].steal_left)
            })
            .unwrap_or(0);
        self.notes_started += 1;
        let age = self.notes_started;
        let ratio: [f64; NUM_OSC] = std::array::from_fn(|o| self.osc_ratio(o));
        let stacked: [bool; NUM_OSC] = std::array::from_fn(|o| self.unison_count(o) > 1);
        let voice = &mut self.voices[idx];
        voice.note = key as u8;
        voice.velocity = velocity as f32;
        voice.age = age;
        voice.steal_left = 0;
        // A lone voice starts at phase 0 (silent, click-free); every voice
        // of a stack starts at random. Voices past the count get a random
        // phase too, in case Voices is raised during the note.
        for o in 0..NUM_OSC {
            let stacked = stacked[o];
            for k in 0..MAX_UNISON {
                let random = self.rng.next_f32() as f64;
                let start = if stacked || k > 0 { random } else { 0.0 };
                voice.phases[o][k] = start;
                // The modulators start where the one-voice patch has them
                // at the moment this voice's carrier reaches `start`.
                voice.mod_phases[o][k] = [start * ratio[0] / ratio[o], start * ratio[1] / ratio[o]];
            }
        }
        voice.filter = Default::default();
        voice.noise = Default::default();
        voice.mod_noise = Default::default();
        // A fresh generator per note, made at the voice's next render.
        voice.chaos = [None; NUM_CHAOS_OSC];
        voice.fm_mean = [[1.0; 2]; NUM_CHAOS_OSC];
        voice.env.trigger();
        voice.fade.start(fade_from);
        // The filter as it is set, fully in from the start: no switch.
        voice.filter_kind = filter_mode.kind();
        voice.filter_gate = 1.0;
        voice.filter_mix = filter_mix;
        voice.filter_mix_follow = filter_mix;
        voice.mix_fade.start(mix_fade_from);
        if let Some(comb) = comb {
            voice.comb.reset(&mut self.comb_lines.voice_mut(idx), &comb);
        }
    }

    pub(crate) fn note_off(&mut self, key: i16) {
        let fade = self.fade_settings();
        let mix_fade = self.mix_fade_settings();
        for voice in &mut self.voices {
            if voice.note == key as u8 && voice.is_sounding() {
                voice.env.release();
                // From wherever the cutoff (or a comb's mix) is now,
                // mid-fade-in or not.
                voice.fade.release(&fade);
                voice.mix_fade.release(&mix_fade);
            }
        }
    }
}
