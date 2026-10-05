//! The placed sympathetic strings (plan 6.1): their targets (Root or the
//! lowest held note), specs, glides and re-placements per sub-block.

use super::*;

/// A placed sympathetic string glides to targets within this ratio of
/// the pitch it was placed at; past it, it is re-placed (review R1).
pub(super) const SYM_REACH: (f64, f64) = (0.5, 1.8);
/// A sympathetic string whose excited string is being played (Strings
/// voice mode) is held quiet: it rings this long.
pub(super) const MUTED_SYMPATHETIC_T60_S: f64 = 0.05;
/// A sympathetic string never comes nearer the played note than one
/// segment sample allows (plan 5: 8 cm at 48 kHz).
pub(super) const MIN_COUPLING_M: f64 = 0.08;

impl Instrument {
    /// How many sympathetic strings are placed.
    pub fn sympathetic_count(&self) -> usize {
        (self.params.get(params::SYMPATHETIC_COUNT).round() as usize).min(MAX_SYMPATHETIC)
    }

    /// Times the *Tuned to = Played* base has moved since `activate` (test
    /// 16: a chord retunes once).
    #[doc(hidden)]
    pub fn follow_retunes(&self) -> u32 {
        self.follow_retunes
    }

    /// Sympathetic string `i`'s coupling run to the main node (m), as last
    /// handed to the engine.
    pub fn sympathetic_distance(&self, i: usize) -> Option<f64> {
        self.sym_applied
            .get(i)
            .copied()
            .flatten()
            .map(|s| s.distance_m)
    }

    /// Whether sympathetic string `i` is held quiet (Strings mode: its
    /// excited string is being played).
    pub fn sympathetic_muted(&self, i: usize) -> bool {
        self.sym_applied
            .get(i)
            .copied()
            .flatten()
            .is_some_and(|s| s.string.t60 == MUTED_SYMPATHETIC_T60_S)
    }

    /// Sympathetic strings re-placed so far (review R1).
    pub fn sympathetic_replacements(&self) -> u32 {
        self.sym_replacements
    }

    /// Sympathetic string `i`'s current pitch (Hz), if placed: where its
    /// glide is, which the string now always reaches (re-placed past
    /// `SYM_REACH`, review R1).
    pub fn sympathetic_pitch(&self, i: usize) -> Option<f64> {
        self.sym.get(i).filter(|g| g.active).map(|g| g.log_f.exp())
    }

    /// Where sympathetic string `i` should play now (Hz): its ratio over the
    /// Root or the lowest held note, blended toward tempered.
    pub(super) fn sympathetic_target(&self, i: usize) -> f64 {
        let p = &self.params;
        let get = |offset: u32| p.get(params::sym_param(i, offset));
        let tuning = params::tuning(p, 0);
        let root = units::midi_to_hz(p.get(params::ROOT).round() + tuning);
        let base = if p.get(params::TUNED_TO) >= 0.5 {
            self.follow_base.unwrap_or(root)
        } else {
            root
        };
        let ratio = sympathetic::ratio(
            get(sym::RATIO).round() as usize,
            get(sym::OCTAVE).round() as usize,
            get(sym::P),
            get(sym::Q),
        );
        (sympathetic::blended(base, ratio, params::just_blend(p), tuning)
            * self.age_other_drift(i as i64, 3))
        .clamp(units::MIN_F0_HZ, 0.2 * self.sample_rate)
    }

    /// Sympathetic string `i`'s spec at pitch `f0`: its own Damping,
    /// Brightness, Coupling and distance; the first excited string's scale
    /// and Stiffness (plan 6.1).
    pub(super) fn sympathetic_spec(&self, i: usize, f0: f64) -> SympatheticSpec {
        let p = &self.params;
        let get = |offset: u32| p.get(params::sym_param(i, offset));
        // Strings mode (plan 19.13): the sympathetic string matching an
        // excited one is quiet while that one is played.
        let muted = self.strings_mode() && i < self.string_count() && self.slot_played(i);
        SympatheticSpec {
            string: StringParams {
                f0,
                tension: defaults::TENSION_N,
                length_a4: defaults::LENGTH_A4_M,
                stiffness: units::stiffness_at(
                    f0,
                    params::stiffness_from_knob(p.get(params::STIFFNESS)),
                    self.template().stiffness_slope(),
                ),
                t60: if muted {
                    MUTED_SYMPATHETIC_T60_S
                } else {
                    get(sym::DAMPING) * self.age_t60()
                },
                brightness: get(sym::BRIGHTNESS) * self.age_brightness(),
                bend_range: defaults::BEND_RANGE_ST,
            },
            // Placed across the board on the treble side of the A4 spot
            // (its place, scaled by the board's Size); the latest note's
            // own place (Key spread) sets how far the coupling runs (plan
            // 19.13).
            distance_m: (canvas::sym_offset_m(
                self.outline(),
                get(sym::PLACE),
                p.get(params::SIZE),
            ) - self.last_x)
                .abs()
                .max(MIN_COUPLING_M),
            // The pane's Resonance scales every string's own Coupling,
            // inside the range the node was tuned and tested for.
            coupling: (get(sym::COUPLING) * p.get(params::SYM_RESONANCE)).clamp(0.25, 4.0),
        }
    }

    /// The lowest note held (a sustained one counts), if any.
    pub(super) fn lowest_held(&self) -> Option<u8> {
        let sustaining = self.sustaining();
        (0..MAX_VOICES)
            .filter(|&v| {
                self.engine.voice_active(v)
                    && !self.engine.voice_fading(v)
                    && (!self.engine.voice_released(v) || sustaining)
            })
            .filter_map(|v| self.voices[v].key)
            .min()
    }

    /// Places, removes, retunes and updates the sympathetic strings (per
    /// sub-block).
    pub(super) fn update_sympathetic(&mut self) {
        let settle = (sympathetic::FOLLOW_SETTLE_S * self.sample_rate) as u64;
        if self.follow_pending && self.clock >= self.last_note_event + settle {
            self.follow_pending = false;
            if let Some(key) = self.lowest_held() {
                let tuning = params::tuning(&self.params, 0);
                let base = units::midi_to_hz(key as f64 + tuning);
                if self.follow_base != Some(base) {
                    self.follow_base = Some(base);
                    self.follow_retunes += 1;
                }
            }
        }
        let count = self.sympathetic_count();
        let glide = (sympathetic::GLIDE_S * self.sample_rate / SUB_BLOCK as f64).ceil() as u32;
        for i in 0..MAX_SYMPATHETIC {
            if i >= count {
                if self.sym[i].active {
                    self.engine.set_sympathetic(i, None);
                    self.sym[i] = Glide::default();
                    self.sym_applied[i] = None;
                }
                continue;
            }
            let target = self.sympathetic_target(i);
            if !self.sym[i].active {
                let spec = self.sympathetic_spec(i, target);
                self.engine.set_sympathetic(i, Some(spec));
                self.sym[i] = Glide::start(target);
                self.sym_applied[i] = Some(spec);
                continue;
            }
            let reach = target / self.sym[i].base_f0;
            if !(SYM_REACH.0..=SYM_REACH.1).contains(&reach) {
                // Beyond what its nut-side read can retune (review R1: it
                // stuck near x1.8): a new string at the target, the old
                // one fading out beside it. A second jump within the
                // last one's 20 ms fade waits for it (checkpoint review
                // #2: re-placing then cut the fading twin, a click).
                if self.engine.sympathetic_twin_fading(i) {
                    continue;
                }
                let spec = self.sympathetic_spec(i, target);
                self.engine.replace_sympathetic(i, spec);
                self.sym[i] = Glide::start(target);
                self.sym_applied[i] = Some(spec);
                self.sym_replacements += 1;
                continue;
            }
            self.sym[i].aim(target, glide);
            if let Some(ratio) = self.sym[i].advance() {
                self.engine.set_sympathetic_pitch(i, ratio);
            }
            let spec = self.sympathetic_spec(i, self.sym[i].base_f0);
            if self.sym_applied[i] != Some(spec) {
                self.engine.set_sympathetic(i, Some(spec));
                self.sym_applied[i] = Some(spec);
            }
        }
    }
}
