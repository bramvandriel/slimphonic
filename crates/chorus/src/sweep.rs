//! The delay sweep: the layers, their cells, the phases and the frame-counted ramps that
//! [`Chorus`](crate::Chorus) renders through.

use crate::{ChorusSettings, Shape, DEPTH_GLIDE_MS, MAX_LAYERS, MAX_TAPS, SHIMMER_HZ, SWITCH_MS};
use delay_line::{DelayLine, Lfo};

/// Delays in samples (a read position, so `1` is the sample just written): per side, per tap.
type Delays = [[f32; MAX_TAPS]; 2];

/// A value that moves in a straight line to a target over `len` steps, counted as integers so
/// block cuts and `advance` stay bit-exact: the mix, a layer's gain, the depth glide.
#[derive(Clone, Copy)]
pub(crate) struct Ramp {
    from: f32,
    pub(crate) to: f32,
    pos: u32,
    pub(crate) len: u32,
}

impl Ramp {
    pub(crate) fn settled(value: f32, len: u32) -> Self {
        Self {
            from: value,
            to: value,
            pos: len,
            len,
        }
    }

    /// Exactly the target once the ramp has run.
    pub(crate) fn now(&self) -> f32 {
        if self.pos >= self.len {
            self.to
        } else {
            self.from + (self.to - self.from) * (self.pos as f32 / self.len as f32)
        }
    }

    pub(crate) fn done(&self) -> bool {
        self.pos >= self.len
    }

    pub(crate) fn step(&mut self) {
        self.pos = (self.pos + 1).min(self.len);
    }

    pub(crate) fn advance(&mut self, frames: u64) {
        self.pos = (self.pos as u64 + frames).min(self.len as u64) as u32;
    }

    /// Heads for `to` from where the ramp is now (nothing happens when it already does).
    pub(crate) fn retarget(&mut self, to: f32) {
        if to != self.to {
            self.from = self.now();
            self.to = to;
            self.pos = 0;
        }
    }
}

/// The clocks every layer reads in one cell: the main sweep's phase and the shimmer's, in cycles,
/// and the piano's `Lfo` pair.
struct Clocks {
    cycles: f64,
    shimmer: f64,
    sin_a: f32,
    cos_a: f32,
}

/// One voicing's share of the sweep: its settings, its gain in the wet, the delays of its taps.
/// A chorus holds up to [`MAX_LAYERS`]; all read the same lines and clocks.
struct Layer {
    settings: ChorusSettings,
    live: bool,
    /// The delays below hold real cells (a layer started mid-cell waits for the next one).
    ready: bool,
    fade: Ramp,
    /// The depth in ms as the cells see it (stepped once per cell). Unknown until the first
    /// cell is read, which snaps.
    glide: Ramp,
    glide_known: bool,
    /// Delays at the start of this cell and of the next, and the per-frame step between them.
    from: Delays,
    to: Delays,
    step: Delays,
}

impl Layer {
    pub(crate) fn new(
        settings: ChorusSettings,
        gain: f32,
        fade_len: u32,
        glide_cells: u32,
    ) -> Self {
        Self {
            settings,
            live: true,
            ready: false,
            fade: Ramp::settled(gain, fade_len),
            glide: Ramp::settled(0.0, glide_cells),
            glide_known: false,
            from: [[0.0; MAX_TAPS]; 2],
            to: [[0.0; MAX_TAPS]; 2],
            step: [[0.0; MAX_TAPS]; 2],
        }
    }

    /// The depth for this cell: `target`, reached in a straight line from where the last
    /// change found it (the first reading snaps).
    fn glided_depth(&mut self, target: f32) -> f32 {
        if self.glide_known {
            self.glide.retarget(target);
            self.glide.step();
        } else {
            self.glide = Ramp::settled(target, self.glide.len);
            self.glide_known = true;
        }
        self.glide.now()
    }

    /// The delays of one cell at `k`.
    fn read(&mut self, k: &Clocks, rate_hz: f32, sample_rate: f32) -> Delays {
        let s = self.settings;
        let v = &s.voicing;
        let to_samples = sample_rate * 0.001;
        let mut out = [[0.0; MAX_TAPS]; 2];
        if v.is_plain_sine() {
            let depth = self.glided_depth(s.depth_ms) * to_samples;
            let base = s.base_delay_ms * to_samples;
            let (sin_p, cos_p) = s.stereo_phase_deg.to_radians().sin_cos();
            // A read of 1 is the sample just written, so a delay of `d` reads `d + 1`.
            out[0][0] = 1.0 + base + depth * k.sin_a;
            out[1][0] = 1.0 + base + depth * (k.sin_a * cos_p + k.cos_a * sin_p);
        } else {
            // A fast rate must not swing the pitch by semitones; the scale rides the glide, so
            // a rate that jumps moves the depth in `DEPTH_GLIDE_MS`, not in one cell.
            let depth = self.glided_depth(s.depth_ms * (2.0 / rate_hz).min(1.0)) * to_samples;
            let shimmer = v.shimmer_ms * to_samples;
            let right = s.stereo_phase_deg as f64 / 360.0;
            for (i, tap) in v.taps[..v.tap_count].iter().enumerate() {
                let base = (s.base_delay_ms + tap.offset_ms) * to_samples;
                let phase = tap.phase_deg as f64 / 360.0;
                let fast = shimmer * Shape::Sine.wave(k.shimmer + phase);
                out[0][i] = 1.0 + base + fast + depth * v.shape.wave(k.cycles + phase);
                out[1][i] = 1.0 + base + fast + depth * v.shape.wave(k.cycles + phase + right);
            }
        }
        out
    }

    fn push_cell(&mut self, next: Delays) {
        if !self.ready {
            self.to = next;
            self.ready = true;
        }
        self.from = self.to;
        self.to = next;
        for ch in 0..2 {
            for t in 0..MAX_TAPS {
                self.step[ch][t] = (self.to[ch][t] - self.from[ch][t]) / CELL as f32;
            }
        }
    }

    /// The layer's wet at `pos` frames into the cell: the taps summed, the cross-feed, the trim.
    pub(crate) fn wet(&self, lines: &[DelayLine; 2], pos: u32) -> [f32; 2] {
        let v = &self.settings.voicing;
        let taps = v.tap_count;
        let p = pos as f32;
        let mut wet = [0.0f32; 2];
        for (ch, w) in wet.iter_mut().enumerate() {
            let at = |t: usize| self.from[ch][t] + self.step[ch][t] * p;
            // Four-point interpolation keeps the gliding delay from also sweeping a
            // low-pass (`DelayLine::read` is linear, which does).
            *w = lines[ch].read_lagrange3(at(0));
            for t in 1..taps {
                *w += lines[ch].read_lagrange3(at(t));
            }
            if taps > 1 {
                *w *= 1.0 / (taps as f32).sqrt();
            }
        }
        if v.cross_feed != 0.0 {
            wet = [
                wet[0] - v.cross_feed * wet[1],
                wet[1] - v.cross_feed * wet[0],
            ];
        }
        [wet[0] * v.trim, wet[1] * v.trim]
    }
}

/// The delay sweep. The LFOs are read once per [`CELL`] frames and the delay moves in a
/// straight line between those readings: a sweep at a chorus's rate is smooth far past that
/// grid, and it costs a few `sin` calls per cell instead of per frame. One set of clocks and
/// one cell read serve every layer.
///
/// The LFOs run `2 * CELL - pos` frames ahead of the delay being applied (the cell after the
/// next is already read); that lead is what `skip` and a re-prime account for.
pub(crate) struct Sweep {
    sample_rate: f32,
    /// Sine and cosine of the left LFO's phase (the piano's one-tap path); the right channel
    /// is their rotation by the stereo phase, so changing it never jumps.
    sin_lfo: Lfo,
    cos_lfo: Lfo,
    /// The phase in cycles every other voicing sweeps from, and the shimmer's, which runs at
    /// [`SHIMMER_HZ`] whatever the rate.
    phase: f64,
    shimmer: f64,
    layers: [Layer; MAX_LAYERS],
    /// The layer `set` edits and the rate is read from; the one fading to gain 1.
    selected: usize,
    /// Frames into the cell.
    pos: u32,
    primed: bool,
    /// A switch is under way: more than one layer lives, or the selected one is not at gain 1.
    /// Otherwise the one layer renders alone and no gain is stepped.
    fading: bool,
    switch_frames: u32,
    glide_cells: u32,
}

const CELL: u32 = 16;

impl Sweep {
    pub(crate) fn new(sample_rate: f32, settings: ChorusSettings) -> Self {
        let switch_frames = ((SWITCH_MS * 0.001 * sample_rate).round() as u32).max(1);
        let glide_cells =
            ((DEPTH_GLIDE_MS * 0.001 * sample_rate / CELL as f32).round() as u32).max(1);
        Self {
            sample_rate,
            sin_lfo: Lfo::new(0.0),
            cos_lfo: Lfo::new(std::f32::consts::FRAC_PI_2),
            phase: 0.0,
            shimmer: 0.0,
            layers: std::array::from_fn(|i| {
                let mut l = Layer::new(settings, 1.0, switch_frames, glide_cells);
                l.live = i == 0;
                l
            }),
            selected: 0,
            pos: 0,
            primed: false,
            fading: false,
            switch_frames,
            glide_cells,
        }
    }

    pub(crate) fn settings(&self) -> &ChorusSettings {
        &self.layers[self.selected].settings
    }

    pub(crate) fn set(&mut self, settings: ChorusSettings) {
        self.layers[self.selected].settings = settings;
    }

    /// Makes `settings` the selected voicing: it fades in while the others fade out. A voicing
    /// already sounding (or fading out) is retargeted; when all slots are busy the quietest
    /// one that is not selected makes room. Before any audio it just replaces the voicing.
    pub(crate) fn switch_to(&mut self, settings: ChorusSettings) {
        if !self.primed {
            self.layers = std::array::from_fn(|i| {
                let mut l = Layer::new(settings, 1.0, self.switch_frames, self.glide_cells);
                l.live = i == 0;
                l
            });
            self.selected = 0;
            self.fading = false;
            return;
        }
        let known = self
            .layers
            .iter()
            .position(|l| l.live && l.settings.same_type(&settings));
        let slot = known.unwrap_or_else(|| {
            let quietest = (0..MAX_LAYERS)
                .filter(|&i| i != self.selected)
                .min_by(|&a, &b| {
                    self.layers[a]
                        .fade
                        .now()
                        .total_cmp(&self.layers[b].fade.now())
                })
                .unwrap_or(0);
            self.layers.iter().position(|l| !l.live).unwrap_or(quietest)
        });
        if known.is_some() {
            self.layers[slot].settings = settings;
        } else {
            self.layers[slot] = Layer::new(settings, 0.0, self.switch_frames, self.glide_cells);
        }
        for (i, l) in self.layers.iter_mut().enumerate() {
            l.fade.retarget(if i == slot { 1.0 } else { 0.0 });
        }
        self.selected = slot;
        self.fading = true;
    }

    /// Steps every layer's gain a frame on and drops those that have faded out.
    fn step_fades(&mut self) {
        for l in self.layers.iter_mut().filter(|l| l.live) {
            l.fade.step();
            l.live = l.fade.to != 0.0 || !l.fade.done();
        }
        self.update_fading();
    }

    fn update_fading(&mut self) {
        let live = self.layers.iter().filter(|l| l.live).count();
        self.fading = live > 1 || !self.layers[self.selected].fade.done();
    }

    /// Reads one cell for every live layer and moves the clocks on by it.
    fn read_cells(&mut self) {
        let rate = self.settings().rate_hz;
        let sr = self.sample_rate;
        let (mut sin_a, mut cos_a) = (0.0, 0.0);
        if self
            .layers
            .iter()
            .any(|l| l.live && l.settings.voicing.is_plain_sine())
        {
            sin_a = self.sin_lfo.tick(rate, sr);
            cos_a = self.cos_lfo.tick(rate, sr);
            for lfo in [&mut self.sin_lfo, &mut self.cos_lfo] {
                lfo.advance(CELL as u64 - 1, rate, sr);
            }
        }
        let clocks = Clocks {
            cycles: self.phase,
            shimmer: self.shimmer,
            sin_a,
            cos_a,
        };
        let per_cell = CELL as f64 / sr as f64;
        self.phase = (self.phase + rate as f64 * per_cell).rem_euclid(1.0);
        self.shimmer = (self.shimmer + SHIMMER_HZ as f64 * per_cell).rem_euclid(1.0);
        for l in self.layers.iter_mut().filter(|l| l.live) {
            let next = l.read(&clocks, rate, sr);
            l.push_cell(next);
        }
        self.pos = 0;
    }

    pub(crate) fn ensure_primed(&mut self) {
        if !self.primed {
            self.read_cells();
            self.read_cells();
            self.primed = true;
        }
    }

    /// Moves one frame on: the cell, and every layer's gain (a layer that has faded out is
    /// dropped).
    pub(crate) fn tick(&mut self) {
        self.pos += 1;
        if self.pos == CELL {
            self.read_cells();
        }
        if self.fading {
            self.step_fades();
        }
    }

    /// The wet of this frame: the selected layer's alone, or while a switch is under way every
    /// sounding layer's at its equal-power gain.
    pub(crate) fn wet(&self, lines: &[DelayLine; 2]) -> [f32; 2] {
        if !self.fading {
            return self.layers[self.selected].wet(lines, self.pos);
        }
        let mut sum: Option<[f32; 2]> = None;
        for l in self.layers.iter().filter(|l| l.live && l.ready) {
            let gain = l.fade.now();
            if gain <= 0.0 {
                continue;
            }
            let mut w = l.wet(lines, self.pos);
            if gain < 1.0 {
                let g = (std::f32::consts::FRAC_PI_2 * gain).sin();
                w = [w[0] * g, w[1] * g];
            }
            sum = Some(sum.map_or(w, |t| [t[0] + w[0], t[1] + w[1]]));
        }
        sum.unwrap_or([0.0; 2])
    }

    /// Moves the oscillators `frames` on in one step.
    fn advance_oscillators(&mut self, frames: u64) {
        let (rate, sr) = (self.settings().rate_hz, self.sample_rate);
        for lfo in [&mut self.sin_lfo, &mut self.cos_lfo] {
            lfo.advance(frames, rate, sr);
        }
        let per_frame = 1.0 / sr as f64;
        self.phase = (self.phase + rate as f64 * per_frame * frames as f64).rem_euclid(1.0);
        self.shimmer =
            (self.shimmer + SHIMMER_HZ as f64 * per_frame * frames as f64).rem_euclid(1.0);
    }

    /// Moves `frames` on without reading the delays: whole cells at the cost of one read each,
    /// and a long stretch in a single step (which also lets a depth glide in flight snap).
    pub(crate) fn skip(&mut self, frames: u64) {
        if self.primed && frames < 4 * CELL as u64 {
            (0..frames).for_each(|_| self.tick());
            return;
        }
        if self.primed {
            let lead = 2 * CELL as u64 - self.pos as u64;
            self.advance_oscillators(frames - lead);
            self.primed = false;
            self.pos = 0;
        } else {
            // Unread LFOs are exactly at the delay's time.
            self.advance_oscillators(frames);
        }
        for l in self.layers.iter_mut().filter(|l| l.live) {
            l.fade.advance(frames);
            l.live = l.fade.to != 0.0 || !l.fade.done();
            l.ready = false;
            l.glide_known = false;
        }
        self.update_fading();
    }
}
