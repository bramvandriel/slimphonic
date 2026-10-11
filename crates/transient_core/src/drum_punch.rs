//! One-knob drum transient control over `TransientShaper`, for a drum bus (the Drum Kit's
//! "Transients" knob). It is a preset mapping over the same engine, not a second shaper.
//!
//! `amount` is 0..1 and 0.5 is neutral: every stage then asks for 0 dB, so the output is the
//! input delayed by `latency_samples()` and run through the crossover's all-pass (flat
//! magnitude, a phase turn around 150 Hz). Above 0.5 hits get sharper and
//! clearer (attack up, tails dried, quiet ghost notes lifted); below it they get rounder and
//! fewer (attack down, the body kept so the kit does not vanish).
//!
//! Where it goes: on the stereo bus output once per block, after Glue and before Warmth, so
//! the shaped hits feed the warmth stage. The host must be told the delay through
//! `clap.latency` (`latency_samples()`, 72 at 48 kHz), or the kit lands late against the
//! other tracks.

use crate::{ShaperParams, TransientShaper};

/// The transient lengths the old Sharp and Medium speeds had: the far-up end of the knob and
/// the far-down end.
const SHARP_MS: f32 = 3.0;
const MEDIUM_MS: f32 = 8.0;

/// The fixed settings every amount shares; Attack, Sustain, Detail and Attack curve are the
/// ones the knob moves. Split 150 Hz keeps a kick's fundamental out of the shaping and Low 60
/// lets its click still take most of it; Drive stays 0 because the kit has its own Warmth.
const BASE: ShaperParams = ShaperParams {
    attack_pct: 0.0,
    sustain_pct: 0.0,
    detail_pct: 0.0,
    transient_ms: SHARP_MS,
    release_ms: 150.0,
    attack_curve: 0.0,
    release_curve: 0.0,
    split_hz: 150.0,
    low_pct: 60.0,
    drive_pct: 0.0,
    mix_pct: 100.0,
    output_db: 0.0,
    link: true,
    clip: false,
};

/// The knob clamped to 0..1; a NaN counts as neutral.
fn sane_amount(amount: f32) -> f32 {
    if amount.is_nan() {
        0.5
    } else {
        amount.clamp(0.0, 1.0)
    }
}

/// The shaper settings for a knob position: a two-segment linear map over `t = 2·amount − 1`.
pub fn drum_punch_params(amount: f32) -> ShaperParams {
    let t = 2.0 * sane_amount(amount) - 1.0;
    if t >= 0.0 {
        ShaperParams {
            attack_pct: 100.0 * t,
            sustain_pct: -40.0 * t,
            detail_pct: 60.0 * t,
            attack_curve: -30.0 * t,
            ..BASE
        }
    } else {
        let s = -t;
        ShaperParams {
            attack_pct: -100.0 * s,
            sustain_pct: 25.0 * s,
            attack_curve: 40.0 * s,
            // 150 ms at neutral, 250 ms at the far end.
            release_ms: 150.0 + 100.0 * s,
            transient_ms: SHARP_MS + (MEDIUM_MS - SHARP_MS) * s,
            ..BASE
        }
    }
}

/// The drum bus stage: a `TransientShaper` driven by one knob.
pub struct DrumPunch {
    shaper: TransientShaper,
    amount: f32,
}

impl DrumPunch {
    /// Neutral (amount 0.5) with the fixed drum settings.
    pub fn new(sample_rate: f32) -> Self {
        let mut shaper = TransientShaper::new(sample_rate);
        shaper.set_params(&drum_punch_params(0.5));
        Self {
            shaper,
            amount: 0.5,
        }
    }

    /// Rebuilds for a new rate (allocates: call at activate) and keeps the amount.
    pub fn set_sample_rate(&mut self, sample_rate: f32) {
        self.shaper.set_sample_rate(sample_rate);
    }

    /// Cheap: the settings are only re-derived when the amount changed.
    pub fn set_amount(&mut self, amount: f32) {
        let amount = sane_amount(amount);
        if amount != self.amount {
            self.amount = amount;
            self.shaper.set_params(&drum_punch_params(amount));
        }
    }

    pub fn reset(&mut self) {
        self.shaper.reset();
    }

    /// Shapes a stereo block in place; any length.
    pub fn process_stereo(&mut self, l: &mut [f32], r: &mut [f32]) {
        self.shaper.process_stereo(l, r);
    }

    /// The delay to report through `clap.latency`.
    pub fn latency_samples(&self) -> u32 {
        self.shaper.latency_samples()
    }

    /// The high band's shaping gain of largest magnitude since the last call, without
    /// Link's compensation, for a meter.
    pub fn take_shaping_peak_db(&mut self) -> f32 {
        self.shaper.take_shaping_peak_db()
    }

    /// The high band's applied gain at the last hop in dB, for a meter.
    pub fn last_gain_db(&self) -> f32 {
        self.shaper.last_gain_db()
    }
}
