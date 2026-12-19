//! Voices: note-on and note-off, stealing under the Voices cap, the voice
//! modes and glide, and the chaos generators a voice makes when it needs
//! them.
//!
//! Glide: a voice's pitch slides from where it starts to its note in a
//! constant time (the Glide param, off below 1 ms), linear in semitones,
//! landing on the note exactly at the glide time; everything that follows
//! the note follows the slide (the oscillators, unison included, the chaos
//! generators' time, the comb's delay and the filter's keytrack).
//!
//! Voice Mode:
//! - Poly: allocation, Voices and stealing as always. With Glide on, a new
//!   voice starts on the last note played and slides to its own, while any
//!   voice still sounds (a release tail included); once every voice is
//!   silent, the next note starts on its pitch: there is nothing to slide
//!   from.
//! - Mono: one voice. Every note slides from wherever the voice is (or was
//!   last, after it fell silent) and retriggers the envelope from its
//!   level (`Envelope::retrigger`), the cutoff and comb fades from their
//!   start; the velocity moves to the new note's over `STEAL_FADE_SECS`,
//!   so nothing clicks and nothing is stolen.
//! - Legato: one voice. A note while another key is held slides there and
//!   the envelopes run on, the velocity unchanged; a note after every key
//!   is up starts fresh: on its pitch, the envelope retriggered from its
//!   level (so a release tail is picked up, not cut).
//! - Mono and Legato keep the held keys in a stack (last note priority):
//!   letting go of the sounding key slides back to the newest key still
//!   held, without retriggering anything; letting go of the last key
//!   releases the voice. Voices doesn't apply.
//!
//! A change of Voice Mode releases every sounding voice and forgets the
//! held keys, so no voice is left stuck in a mode that no longer owns it.

use analog_character::{Draws, Drift};
use chaos_osc::analog::AnalogOsc;
use chaos_osc::{AnyChaos, Calibrations, ChaosOsc};
use envelope::Envelope;
use note_expression::{Kind as ExpressionKind, NoteExpressions};
use waveshaping::{Adaa, SoftClipCubic};
use xorshift::XorShift64Star;

use crate::comb::CombVoice;
use crate::dsp::{self, CutoffFade, NoiseState};
use crate::lfo::{VoiceLfo, LFO_SEED_SALT};
use crate::params::*;
use crate::render::BlockSettings;
use crate::AudioState;

/// Voice slots: every voice that may sound plus room for as many fading
/// out after a steal, so a steal never has to wait for a slot.
pub(crate) const VOICE_SLOTS: usize = 2 * MAX_VOICES;
/// A stolen voice's fade-out: long enough not to click at any pitch, short
/// enough that the cap holds almost at once.
pub(crate) const STEAL_FADE_SECS: f64 = 0.003;
/// Mixed into a note's seed for its filter's draws.
const FILTER_SEED_SALT: u64 = 0x0046_494C;

#[derive(Clone, Copy, Default)]
pub(crate) struct Voice {
    /// The key it plays (or is gliding to).
    pub(crate) note: u8,
    /// Its pitch now, in semitones (a MIDI note number, fractional while
    /// gliding): exactly `note` when not gliding.
    pub(crate) pitch: f64,
    /// A glide from `glide_from` to `glide_to` over `glide_frames` frames,
    /// `glide_left` of them still to go; `glide_frames` is 0 when none runs.
    pub(crate) glide_from: f64,
    pub(crate) glide_to: f64,
    pub(crate) glide_frames: u32,
    pub(crate) glide_left: u32,
    pub(crate) velocity: f32,
    /// A Mono or Legato retrigger moves `velocity` to `velocity_target` in
    /// `velocity_left` linear steps of `velocity_step`, so it doesn't jump.
    pub(crate) velocity_target: f32,
    pub(crate) velocity_step: f32,
    pub(crate) velocity_left: u32,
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
    /// Per oscillator and unison voice, its analog character's state
    /// (Chaos on a basic waveform; `chaos_osc::analog`), drawn per note.
    pub(crate) analog: [[AnalogOsc; MAX_UNISON]; NUM_OSC],
    /// The voice's shared "temperature": a drift every analog oscillator
    /// of it takes a share of, and its draws.
    pub(crate) temperature: Drift,
    pub(crate) temperature_draws: Draws,
    /// The LFO -> Osc's state for this voice (`lfo.rs`).
    pub(crate) lfo: VoiceLfo,
    /// Filter Chaos's per-note cutoff slop (-1..1) and drift, drawn at
    /// every note-on whatever Filter Chaos is (`filter_chaos.rs`).
    pub(crate) filter_slop: f64,
    pub(crate) filter_drift: Drift,
    pub(crate) filter_draws: Draws,
    /// Drive's clip, one ADAA per channel (`render::DriveFrame`).
    pub(crate) drive_adaa: [Adaa<SoftClipCubic>; 2],
    /// Per unison voice of the one oscillator that stacks (Osc 3), the
    /// slope states of its own copies of Osc 1 and Osc 2 (`mod_phases`).
    pub(crate) mod_noise: [[NoiseState; 2]; MAX_UNISON],
    /// One envelope per oscillator, before the modulation and the filter.
    pub(crate) env: [Envelope; NUM_OSC],
    /// The key is up: the only test of it (set by a note-off, cleared by a note-on or a
    /// retrigger); no code outside `Voice` reads an envelope's stage.
    pub(crate) released: bool,
    /// Which oscillators count for the finish and for `loudness` (`BlockSettings::contributes`);
    /// its one writer is the render, all true before the first block.
    pub(crate) contributes: [bool; NUM_OSC],
    /// The slot is in use: from the note-on until the end of its fade-out. A voice finishes on
    /// the frame its last contributing envelope goes idle after a note-off, which starts the
    /// steal fade (`steal_left`); the fade's end frees the slot. A ring longer than the longest
    /// Release is shortened to it by that 3 ms fade (accepted).
    pub(crate) alive: bool,
    pub(crate) fade: CutoffFade,
    /// The Pitch module's fade, the same type: only its ratio is read.
    pub(crate) pitch_fade: CutoffFade,
    /// Left, right: the LP/HP/BP filter, and a comb's low-pass after it.
    pub(crate) filter: [dsp::Svf; 2],
    /// The second stage of LP/HP/BP twice, and how much of it is heard (0..1,
    /// slewed over `TWICE_SLEW_SECS`); at 0 it is not run.
    pub(crate) filter2: [dsp::Svf; 2],
    pub(crate) filter_twice: f64,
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
    /// The filter's makeup gain (`balance`), slewed toward its type's and
    /// Resonance's through `filter_makeup_follow`
    /// (`render::Voice::slew_filter_makeup`).
    pub(crate) filter_makeup: f64,
    pub(crate) filter_makeup_follow: f64,
    /// Seconds since the note started, for a comb's 5 ms wet-share onset
    /// (`dsp::COMB_ONSET_SECS`).
    pub(crate) comb_onset: f32,
    pub(crate) comb: CombVoice,
    /// The note's own pan, tuning, pressure and brightness (CLAP note expressions), neutral
    /// at its note-on.
    pub(crate) expressions: NoteExpressions,
}

impl Voice {
    /// Slides from `from` to `to` (semitones) over `frames` frames; with
    /// no frames, or nowhere to go, it is at `to` at once.
    pub(crate) fn start_glide(&mut self, from: f64, to: f64, frames: u32) {
        if frames == 0 || from == to {
            self.pitch = to;
            self.glide_frames = 0;
            self.glide_left = 0;
        } else {
            self.pitch = from;
            self.glide_from = from;
            self.glide_to = to;
            self.glide_frames = frames;
            self.glide_left = frames;
        }
    }

    /// One frame of a running glide: the pitch for this frame, linear in
    /// semitones, the target itself from frame `glide_frames` on.
    pub(crate) fn step_glide(&mut self) {
        if self.glide_left == 0 {
            self.pitch = self.glide_to;
            self.glide_frames = 0;
            return;
        }
        let done = (self.glide_frames - self.glide_left) as f64;
        self.pitch =
            self.glide_from + (self.glide_to - self.glide_from) * (done / self.glide_frames as f64);
        self.glide_left -= 1;
    }

    /// Moves the velocity to `target` over `frames` frames.
    pub(crate) fn ramp_velocity(&mut self, target: f32, frames: u32) {
        if target == self.velocity || frames == 0 {
            self.velocity = target;
            self.velocity_left = 0;
            return;
        }
        self.velocity_target = target;
        self.velocity_step = (target - self.velocity) / frames as f32;
        self.velocity_left = frames;
    }

    /// One frame of a velocity ramp.
    pub(crate) fn step_velocity(&mut self) {
        self.velocity_left -= 1;
        self.velocity = if self.velocity_left == 0 {
            self.velocity_target
        } else {
            self.velocity + self.velocity_step
        };
    }

    /// Counts against the Voices cap: sounding and not being stolen.
    pub(crate) fn is_sounding(&self) -> bool {
        self.alive && self.steal_left == 0
    }

    /// How loud it is now, for picking the quietest released voice: the largest of its
    /// contributing envelopes.
    pub(crate) fn loudness(&self) -> f32 {
        let level = (0..NUM_OSC)
            .filter(|&o| self.contributes[o])
            .map(|o| self.env[o].level())
            .fold(0.0, f32::max);
        level * self.velocity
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
                        // An LFO -> Osc Chaos row's offset as its grid point
                        // set it, so a block boundary changes nothing.
                        let offset = self.lfo.chaos_offset(o);
                        generator.set_freedom((block.freedom[o] + offset).clamp(0.0, 1.0));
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

/// The keys held in Mono and Legato, oldest first; each key at most once,
/// so 128 entries always hold them (no allocation).
#[derive(Clone, Copy)]
pub(crate) struct NoteStack {
    keys: [u8; 128],
    len: usize,
}

impl Default for NoteStack {
    fn default() -> Self {
        Self {
            keys: [0; 128],
            len: 0,
        }
    }
}

impl NoteStack {
    /// `key` as the newest held key.
    pub(crate) fn push(&mut self, key: u8) {
        self.remove(key);
        if self.len < self.keys.len() {
            self.keys[self.len] = key;
            self.len += 1;
        }
    }

    /// Forgets `key`, if held.
    pub(crate) fn remove(&mut self, key: u8) {
        if let Some(i) = self.keys[..self.len].iter().position(|&k| k == key) {
            self.keys.copy_within(i + 1..self.len, i);
            self.len -= 1;
        }
    }

    /// The newest key still held.
    pub(crate) fn top(&self) -> Option<u8> {
        self.len.checked_sub(1).map(|i| self.keys[i])
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.len == 0
    }

    pub(crate) fn clear(&mut self) {
        self.len = 0;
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
            .filter(|(_, v)| v.released)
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

    /// Holds the Voices cap after it was lowered (Poly only: Mono and
    /// Legato have their one voice whatever it says).
    pub(crate) fn enforce_voice_limit(&mut self) {
        if !self.voice_mode.is_mono() {
            self.steal_down_to(voice_limit(self.p[PARAM_VOICES]));
        }
    }

    /// Follows the Voice Mode param; a change releases every sounding
    /// voice and forgets the held keys (see the top of this file).
    pub(crate) fn follow_voice_mode(&mut self) {
        let mode = VoiceMode::from_value(self.p[PARAM_VOICE_MODE]);
        if mode == self.voice_mode {
            return;
        }
        self.voice_mode = mode;
        for idx in 0..VOICE_SLOTS {
            if self.voices[idx].is_sounding() {
                self.release_voice(idx);
            }
        }
        self.note_stack.clear();
        self.mono_voice = None;
        self.poly_glide_from = None;
    }

    /// One note expression for the newest voice on `key` (`None`: every sounding voice, a
    /// host's wildcard): not an older one in its release, but a lone releasing voice still
    /// takes it, so a value holds through the release tail. Voices carry a key only (the host
    /// sends no note id).
    pub(crate) fn express(&mut self, key: Option<u8>, kind: ExpressionKind, value: f64) {
        let Some(key) = key else {
            for voice in self.voices.iter_mut().filter(|v| v.alive) {
                voice.expressions.set(kind, value);
            }
            return;
        };
        let newest = self
            .voices
            .iter_mut()
            .filter(|v| v.alive && v.note == key)
            .max_by_key(|v| v.age);
        if let Some(voice) = newest {
            voice.expressions.set(kind, value);
        }
    }

    /// This block's glide in frames (0: none).
    fn glide_frames(&self) -> u32 {
        glide_frames(self.p[PARAM_GLIDE], self.sample_rate_or_default())
    }

    pub(crate) fn note_on(&mut self, key: u8, velocity: f64) {
        match self.voice_mode {
            VoiceMode::Poly => self.poly_note_on(key, velocity),
            mode => self.mono_note_on(mode, key, velocity),
        }
    }

    /// Releases the notes on `key` (`None`: every key). Voices carry a key
    /// only, so a channel or note id in the address is not matched.
    pub(crate) fn note_off(&mut self, key: Option<u8>) {
        if self.voice_mode.is_mono() {
            match key {
                Some(key) => self.mono_note_off(key),
                None => {
                    self.note_stack.clear();
                    if let Some(idx) = self.mono_voice {
                        let v = &self.voices[idx];
                        if v.is_sounding() && !v.released {
                            self.release_voice(idx);
                        }
                    }
                }
            }
            return;
        }
        for idx in 0..VOICE_SLOTS {
            let voice = &self.voices[idx];
            if voice.is_sounding() && key.is_none_or(|k| voice.note == k) {
                self.release_voice(idx);
            }
        }
    }

    /// Ends the notes on `key` (`None`: every key) now, with no release: the
    /// 3 ms steal fade, so it does not click. The synth sends no note-end
    /// events, so there is nothing to report.
    pub(crate) fn choke(&mut self, key: Option<u8>) {
        match key {
            Some(key) => self.note_stack.remove(key),
            None => self.note_stack.clear(),
        }
        for idx in 0..VOICE_SLOTS {
            let voice = &self.voices[idx];
            if voice.is_sounding() && key.is_none_or(|k| voice.note == k) {
                self.steal(idx);
            }
        }
    }

    /// Voice `idx`'s note-off: the envelope and, from wherever they are
    /// now, mid-fade-in or not, the cutoff fade.
    fn release_voice(&mut self, idx: usize) {
        let fade = self.fade_settings();
        let pitch_fade = self.pitch_fade_settings();
        let voice = &mut self.voices[idx];
        voice.env.iter_mut().for_each(Envelope::release);
        voice.released = true;
        voice.fade.release(&fade);
        voice.pitch_fade.release(&pitch_fade);
    }

    /// Poly: a voice per note, under the Voices cap.
    fn poly_note_on(&mut self, key: u8, velocity: f64) {
        // Glide from the last note while anything still sounds.
        let frames = self.glide_frames();
        let anything_sounds = self.voices.iter().any(|v| v.alive);
        let glide_from = self
            .poly_glide_from
            .filter(|_| frames > 0 && anything_sounds)
            .map(|from| (from, frames));
        // One held voice per key (see the top of this file).
        for idx in 0..VOICE_SLOTS {
            let v = &self.voices[idx];
            if v.is_sounding() && v.note == key && !v.released {
                self.steal(idx);
            }
        }
        // Room for this note under the cap.
        self.steal_down_to(voice_limit(self.p[PARAM_VOICES]) - 1);
        self.start_voice(key, velocity, glide_from);
        self.poly_glide_from = Some(key as f64);
    }

    /// Mono and Legato: the one voice (see the top of this file).
    fn mono_note_on(&mut self, mode: VoiceMode, key: u8, velocity: f64) {
        let others_held = !self.note_stack.is_empty();
        self.note_stack.push(key);
        let frames = self.glide_frames();
        match self.mono_voice.filter(|&i| self.voices[i].is_sounding()) {
            Some(idx) => {
                let voice = &mut self.voices[idx];
                let legato = mode == VoiceMode::Legato && others_held && !voice.released;
                let glide = if mode == VoiceMode::Mono || legato {
                    frames
                } else {
                    0
                };
                voice.start_glide(voice.pitch, key as f64, glide);
                voice.note = key;
                // A new note starts neutral, legato or not, by ramps so nothing clicks; its
                // own expressions follow the note-on.
                voice.expressions.ramp_to_neutral();
                if !legato {
                    self.retrigger_voice(idx, velocity);
                }
            }
            None => {
                // Mono slides from where its voice last was, even after it
                // fell silent; Legato starts a detached note on its pitch.
                let glide_from = match mode {
                    VoiceMode::Mono if frames > 0 => {
                        self.mono_voice.map(|i| (self.voices[i].pitch, frames))
                    }
                    _ => None,
                };
                self.mono_voice = Some(self.start_voice(key, velocity, glide_from));
            }
        }
    }

    /// Mono and Legato: back to the newest key still held, or the release.
    fn mono_note_off(&mut self, key: u8) {
        self.note_stack.remove(key);
        let Some(idx) = self.mono_voice else {
            return;
        };
        let voice = &self.voices[idx];
        if !voice.is_sounding() || voice.note != key || voice.released {
            return;
        }
        match self.note_stack.top() {
            Some(top) => {
                let frames = self.glide_frames();
                let voice = &mut self.voices[idx];
                voice.start_glide(voice.pitch, top as f64, frames);
                voice.note = top;
                // Nothing stores a held key's own expressions: it plays neutral.
                voice.expressions.ramp_to_neutral();
            }
            None => self.release_voice(idx),
        }
    }

    /// A Mono or Legato voice's new note on the sounding voice: the
    /// envelope from its level, the fades from their start, the velocity
    /// ramped; phases, generators and combs run on.
    fn retrigger_voice(&mut self, idx: usize, velocity: f64) {
        let fade_from = dsp::fade_octaves(
            self.p[PARAM_FILTER_CUTOFF],
            self.p[PARAM_FILTER_FADE_IN_SEMITONES],
        );
        let fade_raw = self.p[PARAM_FILTER_FADE_IN_SEMITONES] / 12.0;
        let pitch_raw = self.p[PARAM_PITCH_START_SEMITONES] / 12.0;
        let frames = self.steal_frames();
        let voice = &mut self.voices[idx];
        voice.env.iter_mut().for_each(Envelope::retrigger);
        voice.released = false;
        voice.fade.start(fade_from, fade_raw);
        voice.pitch_fade.start(pitch_raw, pitch_raw);
        voice.lfo.restart();
        voice.comb_onset = 0.0;
        voice.ramp_velocity(velocity as f32, frames);
    }

    /// Starts `key` in a free slot (stealing nothing: the caller made the
    /// room), from `glide`'s pitch over its frames if given; returns the
    /// slot.
    fn start_voice(&mut self, key: u8, velocity: f64, glide: Option<(f64, u32)>) -> usize {
        // Nothing sounds, so nothing to glide from: a note on frame 0 starts as one on frame 1.
        if !self.voices.iter().any(|v| v.alive) {
            self.drive.snap(self.drive_target());
        }
        let fade_from = dsp::fade_octaves(
            self.p[PARAM_FILTER_CUTOFF],
            self.p[PARAM_FILTER_FADE_IN_SEMITONES],
        );
        let fade_raw = self.p[PARAM_FILTER_FADE_IN_SEMITONES] / 12.0;
        let pitch_raw = self.p[PARAM_PITCH_START_SEMITONES] / 12.0;
        let filter_mix = filter_mix_fraction(self.p[PARAM_FILTER_MIX]);
        let filter_mode = FilterMode::from_value(self.p[PARAM_FILTER_TYPE]);
        let filter_makeup = self.filter_makeup(filter_mode);
        let comb = self.comb_settings(filter_mode);
        // The first free slot; with every slot busy (more steals than the
        // spare slots within one fade), the fade nearest its end is cut.
        let idx = self
            .voices
            .iter()
            .position(|v| !v.alive)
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
        let rate = self.sample_rate_or_default();
        let voice = &mut self.voices[idx];
        voice.note = key;
        let (from, frames) = glide.unwrap_or((key as f64, 0));
        voice.start_glide(from, key as f64, frames);
        voice.velocity = velocity as f32;
        voice.velocity_left = 0;
        voice.expressions = NoteExpressions::new(rate as f32);
        voice.age = age;
        voice.steal_left = 0;
        voice.contributes = [true; NUM_OSC];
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
        voice.filter2 = Default::default();
        voice.filter_twice = f64::from(matches!(filter_mode, FilterMode::Svf(_, true)));
        voice.drive_adaa = Default::default();
        voice.noise = Default::default();
        voice.mod_noise = Default::default();
        // Every note draws its own analog character, the same on every
        // playback from the same Stop (`notes_started` restarts there).
        let note_seed = analog_character::seed(&[key as u64, idx as u64, age]);
        for (o, oscs) in voice.analog.iter_mut().enumerate() {
            for (k, osc) in oscs.iter_mut().enumerate() {
                *osc = AnalogOsc::start(analog_character::seed(&[note_seed, o as u64, k as u64]));
            }
        }
        voice.temperature_draws = Draws::new(note_seed);
        voice.temperature = Drift::start(&mut voice.temperature_draws);
        voice.lfo = VoiceLfo::start(analog_character::seed(&[note_seed, LFO_SEED_SALT]), age);
        voice.filter_draws = Draws::new(analog_character::seed(&[note_seed, FILTER_SEED_SALT]));
        voice.filter_slop = voice.filter_draws.bipolar();
        voice.filter_drift = Drift::start(&mut voice.filter_draws);
        // A fresh generator per note, made at the voice's next render.
        voice.chaos = [None; NUM_CHAOS_OSC];
        voice.fm_mean = [[1.0; 2]; NUM_CHAOS_OSC];
        voice.env.iter_mut().for_each(Envelope::trigger);
        voice.released = false;
        voice.alive = true;
        voice.fade.start(fade_from, fade_raw);
        voice.pitch_fade.start(pitch_raw, pitch_raw);
        // The filter as it is set, fully in from the start: no switch.
        voice.filter_kind = filter_mode.kind();
        voice.filter_gate = 1.0;
        voice.filter_mix = filter_mix;
        voice.filter_mix_follow = filter_mix;
        voice.filter_makeup = filter_makeup;
        voice.filter_makeup_follow = filter_makeup;
        voice.comb_onset = 0.0;
        if let Some(comb) = comb {
            voice.comb.reset(&mut self.comb_lines.voice_mut(idx), &comb);
        }
        idx
    }
}
