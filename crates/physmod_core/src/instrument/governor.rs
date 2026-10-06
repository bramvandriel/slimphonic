//! The CPU budget and the measured-time governor (plan 21.1, 26 item 8):
//! what a patch and the instance's network cost, how many voices fit,
//! and the governor that folds measured block times into the load the
//! budget is judged by.

use super::*;

/// The governor's time constant, and the range of its load factor: it
/// tracks a 7x clock swing (plan 26) without one preempted block
/// (a page fault, the OS) throwing it far.
pub(super) const GOVERNOR_S: f64 = 0.2;
pub(super) const LOAD_RANGE: (f64, f64) = (0.5, 8.0);
/// The governor learns only from blocks priced at this share of the
/// budget or more.
pub(super) const GOVERN_MIN_SHARE: f64 = 0.25;
/// Held voices are shed once the measured load passes the budget by this.
pub(super) const OVERLOAD_MARGIN: f64 = 1.25;

impl Instrument {
    /// Test and bench hook: the CPU budget in ns per host sample at 48
    /// kHz, scaled to the host rate (`cost::BUDGET_NS_AT_48K` otherwise;
    /// not a control). New notes steal the oldest voices to stay inside
    /// it; one voice always plays.
    #[doc(hidden)]
    pub fn set_budget_ns_at_48k(&mut self, ns: f64) {
        self.budget_at_48k = ns.max(0.0);
    }

    pub(super) fn budget_ns(&self) -> f64 {
        cost::budget_ns(self.budget_at_48k, self.sample_rate)
    }

    /// The budget in cost.rs prices: the real one over the measured load
    /// (1 without the governor).
    pub(super) fn effective_budget(&self) -> f64 {
        self.budget_ns() / self.load
    }

    /// Turns the measured-time governor on or off (plan 26 item 8). On,
    /// every block's `process` time per sample is compared with what its
    /// voices are priced at, and a slow clock (or a dear patch cost.rs
    /// underprices) shrinks the budget stealing judges by. Its steals
    /// depend on the machine's timing, so a render is no longer
    /// bit-reproducible: the plugin turns it on, offline tests leave it.
    pub fn set_governor(&mut self, on: bool) {
        self.governor = on;
        if !on {
            self.load = 1.0;
        }
    }

    /// Test hook: the governor on, fed only by [`Instrument::govern`] —
    /// `process` measures no real time, so a test's load is exactly what
    /// it feeds, whatever else the machine is doing.
    #[doc(hidden)]
    pub fn set_governor_manual(&mut self) {
        self.governor = true;
        self.manual_clock = true;
    }

    /// Test hook: every `cost.rs` price times `scale` (a table that is
    /// wrong about this machine, which the governor must correct).
    #[doc(hidden)]
    pub fn set_price_scale(&mut self, scale: f64) {
        self.price_scale = scale;
    }

    /// Test hook: the governor's load factor as if measured (a slow clock).
    #[doc(hidden)]
    pub fn set_load_factor(&mut self, load: f64) {
        self.load = load.clamp(LOAD_RANGE.0, LOAD_RANGE.1);
    }

    /// The governor's measured / priced load (1 when off).
    pub fn load_factor(&self) -> f64 {
        self.load
    }

    /// Folds one block's measured time (ns per sample over `frames`) into
    /// the load: an EMA over `GOVERNOR_S`, each block's ratio clamped.
    #[doc(hidden)]
    pub fn govern(&mut self, measured_ns: f64, frames: usize) {
        let priced = self.budget_used() + self.fading_ns();
        // Only voices say much about the clock: the network alone is a
        // few percent of a block, mostly overhead the table can't see.
        let sounding = (0..MAX_VOICES).any(|v| self.engine.voice_active(v));
        // A light block says little: its time is mostly the fixed per-block
        // work cost.rs doesn't scale (a cold first note, the body, the
        // sub-blocks), plus whatever preempted the thread. One voice read
        // 5-7x its price and cut the cap to 5; judge only blocks that load
        // a real share of the budget.
        let light = priced < GOVERN_MIN_SHARE * self.budget_ns();
        if !measured_ns.is_finite() || priced <= 0.0 || frames == 0 || !sounding || light {
            return;
        }
        let ratio = (measured_ns / priced).clamp(LOAD_RANGE.0, LOAD_RANGE.1);
        let a = 1.0 - (-(frames as f64) / (GOVERNOR_S * self.sample_rate)).exp();
        self.load = (self.load + a * (ratio - self.load)).clamp(LOAD_RANGE.0, LOAD_RANGE.1);
        // A sustained overload (held notes on a clock that dropped) sheds
        // the oldest voice, one per block, released ones first; note-ons
        // already steal to stay inside, so this only fires past a margin.
        if self.budget_used() > OVERLOAD_MARGIN * self.effective_budget()
            && self.live_voices().count() > 1
            && !self.degrade_once()
        {
            if let Some(v) = self.steal_candidate() {
                self.engine.fade_voice(v);
                self.readouts.overload_steals += 1;
            }
        }
    }

    /// One rung of the power saver's ladder (plan item 7c), taken before
    /// any voice is stolen: the first voice in steal order (a note still
    /// starting last, then released before held, the quietest first)
    /// still running its second polarisation drops it; else the first
    /// with a unison collapses it to one string. Both fade over
    /// `engine::DEGRADE_FADE_S`, so nothing clicks, and the voice is
    /// priced as it will be. A chord's own notes may collapse too: one
    /// string of a new note beats stealing it (a 10-note Grand chord at
    /// load 5 lost four notes when only older voices could). Whether a
    /// rung was taken.
    pub(super) fn degrade_once(&mut self) -> bool {
        let v = match self.first_to_give(|v| self.engine.can_fade_secondary(v)) {
            Some(v) => {
                self.engine.fade_secondary(v);
                Some(v)
            }
            None => self
                .first_to_give(|v| self.engine.can_fade_extra_strings(v))
                .inspect(|&v| {
                    self.engine.fade_extra_strings(v);
                }),
        };
        if let Some(v) = v {
            let (strings, secondary) = self.engine.voice_shape(v);
            if let Some(key) = self.voices[v].key {
                self.voices[v].cost_ns = self.price_shaped(key, strings, Some(secondary));
            }
            self.readouts.degrades += 1;
            return true;
        }
        false
    }

    /// What one note of the current patch costs (ns per host sample): at
    /// A3 for the readout's voice cap, at `key` for a note-on.
    pub(super) fn patch_price(&self) -> f64 {
        self.price_at(57)
    }

    pub(super) fn price_at(&self, key: u8) -> f64 {
        let strings = if self.strings_mode() {
            1
        } else {
            self.strings_at(key)
        };
        self.price_shaped(key, strings, None)
    }

    /// `key`'s price with `strings` strings and, if given, its second
    /// polarisation on or off (the power saver's rungs, `degrade`).
    pub(super) fn price_shaped(&self, key: u8, strings: usize, secondary: Option<bool>) -> f64 {
        let high = self.high_tier();
        let f0 = units::midi_to_hz(key as f64);
        // The key's own bow (the split bow, `bow_model`).
        let bowing = match self.exciter_kind() {
            ExciterKind::Bow => match self.bow_model(f0) {
                BowModel::ElastoPlastic => cost::Bowing::ElastoPlastic,
                BowModel::Table => cost::Bowing::Table,
            },
            _ => cost::Bowing::None,
        };
        cost::voice_ns(&cost::VoiceShape {
            strings,
            fdtd_points: 0,
            loop_samples: self.sample_rate / f0,
            bowing,
            secondary: secondary.unwrap_or(high && bowing != cost::Bowing::Table),
            terminated: self.params.get(params::TERMINATION).round() as i64 != 0,
        }) * self.price_scale
    }

    /// The instance's fixed cost: the network and its placed sympathetic
    /// strings.
    pub(super) fn network_ns(&self) -> f64 {
        let (strings, modes) = self.background_layout();
        // While the bank retunes, an eighth of it per sub-block.
        let retune = if self.bg_retune_left > 0 {
            (strings * modes) as f64 * cost::BACKGROUND_RETUNE_NS
                / (BG_RETUNE_SUB_BLOCKS * SUB_BLOCK) as f64
        } else {
            0.0
        };
        // A sleeping bank costs a comparison (checkpoint review: charging
        // it let the governor's load sink to its floor over silent tails,
        // then admit the next chord at 2x the budget).
        let bank = if self.background.is_asleep() {
            0.0
        } else {
            (strings * modes) as f64 * cost::BACKGROUND_MODE_NS
        };
        // The body retunes per sub-block while its knobs glide, and runs
        // two banks while a Shape switch crossfades.
        let body = if self.body.is_moving() {
            cost::BODY_RETUNE_NS / SUB_BLOCK as f64
        } else {
            0.0
        } + if self.body.is_fading() {
            cost::BODY_BANK_NS
        } else {
            0.0
        } + {
            let (tables, taps) = self.body.residual_load();
            tables as f64 * (cost::RESIDUAL_NS + taps as f64 * cost::RESIDUAL_TAP_NS)
        };
        // Rattles in play and the creak run every sample while awake.
        let live = self.rattles_live.count_ones() as usize;
        let parked = (0..params::MAX_RATTLES)
            .filter(|&s| self.rattles_live & (1 << s) != 0 && self.rattles[s].is_parked())
            .count();
        let cabinet = (live - parked) as f64 * cost::RATTLE_NS
            + parked as f64 * cost::RATTLE_PARKED_NS
            + if self.creak.is_on() {
                cost::CREAK_NS
            } else {
                0.0
            };
        // The mics; while their scene moves, worked out once a sub-block.
        let mics = cost::MICS_NS
            + if self.mic_moved {
                cost::MIC_MOVE_NS / SUB_BLOCK as f64
            } else {
                0.0
            };
        (cost::NETWORK_NS
            + mics
            + self.sympathetic_count() as f64 * cost::SYMPATHETIC_NS
            + bank
            + retune
            + body
            + cabinet)
            * self.price_scale
    }

    /// How many voices of the current patch the budget holds at this rate
    /// (at least the one that always plays, at most POLYPHONY).
    pub(super) fn voice_cap(&self) -> usize {
        let room = (self.effective_budget() - self.network_ns()) / self.patch_price();
        (room.floor().max(1.0) as usize).min(POLYPHONY)
    }

    pub(super) fn budget_used(&self) -> f64 {
        self.network_ns()
            + self
                .live_voices()
                .map(|v| self.voices[v].cost_ns)
                .sum::<f64>()
    }

    /// What the voices still fading out cost (plan 26 item 10).
    pub(super) fn fading_ns(&self) -> f64 {
        (0..MAX_VOICES)
            .filter(|&v| self.engine.voice_fading(v))
            .map(|v| self.voices[v].cost_ns)
            .sum()
    }
}
