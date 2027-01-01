//! What an oscillator pane's display shows: one cycle of a basic waveform
//! (`StaticTrace`), a stretch of Noise, and for a chaos generator
//! a live phosphor trace (`ChaosScope`) from the same `chaos_osc`
//! generator the plugin plays, at a reference note, slowed down so the
//! orbit is seen being drawn. No audio-thread tap: the panel runs its own
//! copy. It only advances while drawn, by the wall time since its last
//! draw (capped), so a hidden or closed editor costs nothing.

use std::sync::{Arc, Mutex};

use chaos_osc::analog::{AnalogOsc, AnalogSettings};
use chaos_osc::basic::{self, BasicWave};
use chaos_osc::{AnyChaos, ChaosOsc, Kind};
use eframe::egui;

use crate::lock::LockIgnorePoison;
use crate::ui::widgets::PhosphorRing;

/// The note the display plays: A3.
pub(super) const REFERENCE_HZ: f64 = 220.0;
/// The generator's sample rate: the plugin's usual one, so the
/// generator behaves as it does in the synth.
const FS: f64 = 48_000.0;
/// One point kept per this many samples: about 73 points per cycle.
const DECIMATE: u32 = 3;
/// How fast the display plays, in cycles of the reference note per
/// second: slow enough to see the beam draw the orbit.
pub(super) const CYCLES_PER_SECOND: f64 = 3.0;
/// The phosphor's length: about four cycles.
pub(super) const RING_POINTS: usize = 288;
/// The longest step one draw advances: after a pause (the window hidden,
/// or frames slow) the trace resumes instead of racing to catch up. Above
/// the 10 fps frame a busy audio engine asks for (about 0.12 s with the
/// frame's own time), so the trace keeps its speed then.
pub(super) const MAX_STEP_SECS: f64 = 0.15;
/// A fresh generator runs this long before its first points are kept,
/// so its AGC has settled and the trace starts whole.
const WARM_UP_SAMPLES: usize = 4_800;
const SEED: u64 = 0x5C0E_0F7A_11CE_0001;
/// The display gain's rise per draw toward its target (a fall is
/// immediate, so the trace never leaves the screen).
const GAIN_RISE: f32 = 0.05;
/// The share of the screen's half-height the trace's peak fills.
const GAIN_FILL: f32 = 0.95;

/// A chaos generator running for the display, and its phosphor.
pub(super) struct ChaosScope {
    osc: AnyChaos,
    freedom: f32,
    pub(super) ring: PhosphorRing<RING_POINTS>,
    last_time: Option<f64>,
    /// Samples owed, fractional.
    owed: f64,
    since_kept: u32,
    /// Points made since `new`, warm-up and first fill included.
    points_made: u64,
    pub(super) gain: f32,
}

impl ChaosScope {
    pub(super) fn new(kind: Kind, freedom: f32) -> Self {
        let mut osc = AnyChaos::new(kind, FS, freedom as f64, SEED, chaos_osc::prepare());
        osc.set_note(REFERENCE_HZ);
        let mut scope = Self {
            osc,
            freedom,
            ring: PhosphorRing::default(),
            last_time: None,
            owed: 0.0,
            since_kept: 0,
            points_made: 0,
            gain: 1.0,
        };
        for _ in 0..WARM_UP_SAMPLES {
            scope.osc.next();
        }
        scope.run(RING_POINTS * DECIMATE as usize);
        scope.gain = scope.target_gain();
        scope
    }

    pub(super) fn kind(&self) -> Kind {
        self.osc.kind()
    }

    #[cfg(test)]
    pub(super) fn points_made(&self) -> u64 {
        self.points_made
    }

    /// Brings the trace up to `now` (seconds, the input clock) at
    /// `freedom`; returns how many points were added.
    pub(super) fn advance(&mut self, now: f64, freedom: f32) -> usize {
        if freedom != self.freedom {
            self.freedom = freedom;
            self.osc.set_freedom(freedom as f64);
        }
        let elapsed = self
            .last_time
            .map_or(0.0, |then| (now - then).clamp(0.0, MAX_STEP_SECS));
        self.last_time = Some(now);
        self.owed += elapsed * CYCLES_PER_SECOND * FS / REFERENCE_HZ;
        let samples = self.owed.floor();
        self.owed -= samples;
        let added = self.run(samples as usize);
        let target = self.target_gain();
        self.gain = if target < self.gain {
            target
        } else {
            self.gain + (target - self.gain) * GAIN_RISE
        };
        added
    }

    /// Leaves the trace as it is, its last frame drawn still; the next
    /// `advance` starts from its own time, so the trace resumes where it
    /// stopped rather than catching up.
    pub(super) fn hold(&mut self) {
        self.last_time = None;
    }

    fn run(&mut self, samples: usize) -> usize {
        let mut added = 0;
        for _ in 0..samples {
            let point = self.osc.next();
            self.since_kept += 1;
            if self.since_kept == DECIMATE {
                self.since_kept = 0;
                self.ring.push(point);
                added += 1;
                self.points_made += 1;
            }
        }
        added
    }

    fn target_gain(&self) -> f32 {
        GAIN_FILL / self.ring.peak().max(0.2)
    }
}

/// One pane's scope, kept in egui's memory under the pane's id: `None`
/// until a chaos waveform is shown.
pub(super) type ScopeCell = Arc<Mutex<Option<ChaosScope>>>;

/// The pane's scope cell, made on first use (one allocation per pane).
/// Never call it inside another `ctx.memory` closure.
pub(super) fn scope_cell(ctx: &egui::Context, id: egui::Id) -> ScopeCell {
    ctx.data_mut(|d| d.get_temp_mut_or_default::<ScopeCell>(id).clone())
}

/// Brings `cell`'s scope to `kind` (a new generator if it changed, or if
/// the Freedom moved while held) and, when `now` is given, to that time;
/// `None` holds the trace still (see [`ChaosScope::hold`]). Then hands it
/// to `draw`.
pub(super) fn with_chaos_scope<R>(
    cell: &ScopeCell,
    kind: Kind,
    freedom: f32,
    now: Option<f64>,
    draw: impl FnOnce(&ChaosScope) -> R,
) -> R {
    let mut guard = cell.lock_ignore_poison();
    let stale = |s: &ChaosScope| s.kind() != kind || (now.is_none() && s.freedom != freedom);
    if guard.as_ref().is_none_or(stale) {
        *guard = Some(ChaosScope::new(kind, freedom));
    }
    let scope = guard.as_mut().expect("just made");
    match now {
        Some(now) => {
            scope.advance(now, freedom);
        }
        None => scope.hold(),
    }
    draw(scope)
}

/// One cycle of a basic waveform at `chaos`, `points` long: what the
/// display draws for it; for Noise a stretch with its slope.
pub(super) struct StaticTrace {
    pub(super) values: [f32; STATIC_POINTS],
}

impl StaticTrace {
    /// The gain that fits the trace's peak to `GAIN_FILL` of the screen
    /// (an analog Block's pulse reaches past 1 once its DC is out).
    pub(super) fn gain(&self) -> f32 {
        let peak = self.values.iter().fold(0.0_f32, |p, v| p.max(v.abs()));
        GAIN_FILL / peak.max(0.2)
    }
}

/// Points across one cycle of a basic waveform.
pub(super) const STATIC_POINTS: usize = 128;
/// The seed of the note a still analog cycle shows: one fixed note, so the
/// picture holds still.
const STATIC_SEED: u64 = 0x5C09_E000;

impl StaticTrace {
    pub(super) fn basic(waveform: BasicWave, chaos: f32) -> Self {
        let mut values = [0.0; STATIC_POINTS];
        if chaos <= 0.0 {
            // The clean waveform at the same phase step as the Chaos
            // picture, so the knob leaving 0 shows no step in the BLEPs.
            const DT: f64 = 1.0 / (STATIC_POINTS - 1) as f64;
            let clean = AnalogSettings::new(0.0, FS);
            for (i, v) in values.iter_mut().enumerate() {
                let phase = i as f64 / (STATIC_POINTS - 1) as f64;
                *v = clean.nominal_sample(waveform, phase.min(1.0 - 1e-9), DT);
            }
            return Self { values };
        }
        // With Chaos, one note's analog oscillator as the synth plays it
        // (`AnalogOsc`, a fixed seed): its own pulse width, curve and
        // tilt, so a Block's sagging tops and moved edge show, which the
        // nominal shape has none of. Run at REFERENCE_HZ with one cycle
        // across the points (the tilt's time constants at their real
        // length), settled for `SETTLE_CYCLES` first; the L and R mid.
        const SETTLE_CYCLES: usize = 12;
        let steps = STATIC_POINTS - 1;
        let fs = REFERENCE_HZ * steps as f64;
        let dt = 1.0 / steps as f64;
        let settings = AnalogSettings::new(chaos as f64, fs);
        let mut osc = AnalogOsc::start(STATIC_SEED);
        let mut phase = 0.0;
        for _ in 0..SETTLE_CYCLES * steps {
            osc.sample(waveform, phase, dt, &settings, 0.0);
            phase += dt;
        }
        for v in values.iter_mut() {
            let (l, r) = osc.sample(waveform, phase, dt, &settings, 0.0);
            *v = 0.5 * (l + r);
            phase += dt;
        }
        Self { values }
    }

    /// A stretch of noise with `freedom`'s slope (white, pink, brown), made
    /// by the plugin's own code (`basic::ShapeOsc`, the synth's `Shape`) at
    /// 48 kHz once its filter has settled, every `NOISE_STRIDE`th sample:
    /// about 11 ms, long enough for the brown end to wander visibly.
    pub(super) fn noise(freedom: f32) -> Self {
        const NOISE_STRIDE: usize = 4;
        let mut osc = basic::ShapeOsc::new(BasicWave::Noise, freedom as f64, FS);
        let dt = REFERENCE_HZ / FS;
        for _ in 0..FS as usize / 20 {
            osc.next(dt);
        }
        let mut values = [0.0; STATIC_POINTS];
        for v in values.iter_mut() {
            *v = osc.next(dt);
            for _ in 1..NOISE_STRIDE {
                osc.next(dt);
            }
        }
        Self { values }
    }
}
