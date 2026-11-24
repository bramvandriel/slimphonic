//! The delay sweep: the layers, their cells, the phases and the frame-counted ramps that
//! [`Chorus`](crate::Chorus) renders through.

use crate::{
    ChorusSettings, Clock, Shape, CLOCK_RATE_RANGE, DEPTH_GLIDE_MS, MAX_LAYERS, MAX_TAPS,
    SHIMMER_HZ, SWITCH_MS,
};
use delay_line::DelayLine;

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

    /// Steps still to run until the target is reached.
    pub(crate) fn left(&self) -> u32 {
        self.len.saturating_sub(self.pos)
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

/// The clocks every layer reads in one cell: the main sweep's phase and the shimmer's, in cycles.
struct Clocks {
    cycles: f64,
    shimmer: f64,
}

/// One voicing's share of the sweep: its settings, its gain in the wet, the delays of its taps.
/// A chorus holds up to [`MAX_LAYERS`]; all read the same lines and clocks.
struct Layer {
    settings: ChorusSettings,
    /// Sounding or still fading; a layer that is not live is free to be reused.
    live: bool,
    /// A cell has been read: the delays below and `glide` hold real values (a layer started
    /// mid-cell waits for the next cell; the first reading snaps the depth).
    ready: bool,
    fade: Ramp,
    /// The depth in ms as the cells see it (stepped once per cell).
    glide: Ramp,
    /// `1 / sqrt(taps)`, the taps' sum scaled to equal power (a Type keeps its tap count).
    norm: f32,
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
            norm: 1.0 / (settings.voicing.tap_count as f32).sqrt(),
            from: [[0.0; MAX_TAPS]; 2],
            to: [[0.0; MAX_TAPS]; 2],
            step: [[0.0; MAX_TAPS]; 2],
        }
    }

    /// The depth for this cell: `target`, reached in a straight line from where the last
    /// change found it (the first reading snaps).
    fn glided_depth(&mut self, target: f32) -> f32 {
        if self.ready {
            self.glide.retarget(target);
            self.glide.step();
        } else {
            self.glide = Ramp::settled(target, self.glide.len);
        }
        self.glide.now()
    }

    /// The delays of one cell at `k`.
    fn read(&mut self, k: &Clocks, rate_hz: f32, sample_rate: f32) -> Delays {
        let s = self.settings;
        let v = &s.voicing;
        let to_samples = sample_rate * 0.001;
        let mut out = [[0.0; MAX_TAPS]; 2];
        // A read of 1 is the sample just written, so a delay of `d` reads `d + 1`.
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
            *w *= self.norm;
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

/// How far a cell's phase step may stray from the clock's own while a difference is chased:
/// 25 % either way, so half a cycle takes two cycles of the LFO.
const CHASE_SLACK: f64 = 0.25;

/// A [`Clock`] as the sweep follows it, from the cell it applies to.
#[derive(Clone, Copy)]
struct ClockLine {
    /// The clock's phase for the cell the sweep's `phase` stands for, in 0..1.
    next: f64,
    per_cell: f64,
    rate_hz: f32,
}

impl ClockLine {
    /// `lead` frames after the clock's first frame; a clock that is not a finite, forward line
    /// is none.
    fn new(c: Clock, sample_rate: f32, lead: f64) -> Option<Self> {
        let rate = c.cycles_per_frame * sample_rate as f64;
        if !(c.cycles.is_finite() && rate.is_finite() && rate > 0.0) {
            return None;
        }
        let rate = rate.clamp(CLOCK_RATE_RANGE.0 as f64, CLOCK_RATE_RANGE.1 as f64);
        let per_frame = rate / sample_rate as f64;
        Some(Self {
            next: (c.cycles + per_frame * lead).rem_euclid(1.0),
            per_cell: per_frame * CELL as f64,
            rate_hz: rate as f32,
        })
    }

    /// The clock's difference from `phase`, the shortest way round: -0.5 to 0.5.
    fn error(&self, phase: f64) -> f64 {
        (self.next - phase + 0.5).rem_euclid(1.0) - 0.5
    }

    /// The phase of the cell after the one at `phase`: the clock's when it can reach it, else
    /// the most the chase allows towards it. The first reading after a jump is the only one that
    /// can be far off, and it is never stepped to.
    fn chase(&mut self, phase: f64) -> f64 {
        self.next = (self.next + self.per_cell).rem_euclid(1.0);
        let err = self.error(phase + self.per_cell);
        let slack = CHASE_SLACK * self.per_cell;
        if err.abs() <= slack {
            self.next
        } else {
            (phase + self.per_cell + err.clamp(-slack, slack)).rem_euclid(1.0)
        }
    }

    fn advance(&mut self, frames: u64) {
        self.next = (self.next + self.per_cell / CELL as f64 * frames as f64).rem_euclid(1.0);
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
    /// The phase in cycles every voicing sweeps from, and the shimmer's, which runs at
    /// [`SHIMMER_HZ`] whatever the rate.
    phase: f64,
    shimmer: f64,
    /// The song's line the main phase follows (never the shimmer).
    clock: Option<ClockLine>,
    /// Any cell has been read yet: until then a `set` just replaces the voicing and the first
    /// clock just sets the phase. Never cleared.
    started: bool,
    layers: [Layer; MAX_LAYERS],
    /// The layer `set` edits and the rate is read from; the one fading to gain 1.
    selected: usize,
    /// Frames into the cell.
    pos: u32,
    /// The cells are read ahead of the delay (cleared by a long `skip`, set again by the next
    /// render).
    primed: bool,
    /// A switch is under way: more than one layer lives, or the selected one is not at gain 1.
    /// Otherwise the one layer renders alone and no gain is stepped.
    fading: bool,
    switch_frames: u32,
    glide_cells: u32,
}

pub const CELL: u32 = 16;

impl Sweep {
    pub(crate) fn new(sample_rate: f32, settings: ChorusSettings) -> Self {
        let switch_frames = ((SWITCH_MS * 0.001 * sample_rate).round() as u32).max(1);
        let glide_cells =
            ((DEPTH_GLIDE_MS * 0.001 * sample_rate / CELL as f32).round() as u32).max(1);
        Self {
            sample_rate,
            phase: 0.0,
            shimmer: 0.0,
            clock: None,
            started: false,
            layers: Self::single(settings, switch_frames, glide_cells),
            selected: 0,
            pos: 0,
            primed: false,
            fading: false,
            switch_frames,
            glide_cells,
        }
    }

    /// One voicing alone at gain 1; the other slots are free.
    fn single(
        settings: ChorusSettings,
        switch_frames: u32,
        glide_cells: u32,
    ) -> [Layer; MAX_LAYERS] {
        std::array::from_fn(|i| {
            let mut l = Layer::new(
                settings,
                if i == 0 { 1.0 } else { 0.0 },
                switch_frames,
                glide_cells,
            );
            l.live = i == 0;
            l
        })
    }

    pub(crate) fn settings(&self) -> &ChorusSettings {
        &self.layers[self.selected].settings
    }

    /// Makes `settings` the selected voicing. The same Type as a sounding (or fading) layer edits
    /// that layer in place (the knobs); another Type fades in while the others fade out. When all
    /// slots are busy the quietest makes room: a free slot or a silent layer first, then the
    /// quietest one still sounding (which steps). Before any cell is read it just replaces the
    /// voicing.
    pub(crate) fn set(&mut self, settings: ChorusSettings) {
        if !self.started {
            self.layers = Self::single(settings, self.switch_frames, self.glide_cells);
            self.selected = 0;
            self.fading = false;
            return;
        }
        let known = self
            .layers
            .iter()
            .position(|l| l.live && l.settings.same_type(&settings));
        let slot = known.unwrap_or_else(|| {
            let gain = |l: &Layer| l.fade.now();
            (0..MAX_LAYERS)
                .min_by(|&a, &b| {
                    let (a, b) = (&self.layers[a], &self.layers[b]);
                    a.live.cmp(&b.live).then(gain(a).total_cmp(&gain(b)))
                })
                .unwrap_or(0)
        });
        if known.is_some() {
            self.layers[slot].settings = settings;
        } else {
            self.layers[slot] = Layer::new(settings, 0.0, self.switch_frames, self.glide_cells);
        }
        if known != Some(self.selected) {
            for (i, l) in self.layers.iter_mut().enumerate() {
                l.fade.retarget(if i == slot { 1.0 } else { 0.0 });
            }
            self.selected = slot;
            self.fading = true;
        }
    }

    /// Steps every layer's gain a frame on and drops those that have faded out; the fades wait
    /// until the selected layer sounds, so the new one enters at gain 0.
    fn step_fades(&mut self) {
        if self.layers[self.selected].ready {
            for l in self.layers.iter_mut().filter(|l| l.live) {
                l.fade.step();
                l.live = l.fade.to != 0.0 || !l.fade.done();
            }
        }
        self.update_fading();
    }

    fn update_fading(&mut self) {
        let live = self.layers.iter().filter(|l| l.live).count();
        self.fading = live > 1 || !self.layers[self.selected].fade.done();
    }

    /// Follows `clock` from the first frame rendered next, or runs free again from the phase
    /// reached. Before any cell is read the phase is simply set; later a difference is chased.
    pub(crate) fn set_clock(&mut self, clock: Option<Clock>) {
        // The accumulators stand `2 * CELL - pos` frames ahead of the delay once primed.
        let lead = if self.primed {
            (2 * CELL - self.pos) as f64
        } else {
            0.0
        };
        self.clock = clock.and_then(|c| ClockLine::new(c, self.sample_rate, lead));
        if let (Some(line), false) = (&self.clock, self.started) {
            self.phase = line.next;
        }
    }

    /// The main phase's rate: the clock's, else the knob's.
    fn phase_rate(&self) -> f32 {
        self.clock
            .map_or(self.settings().rate_hz, |line| line.rate_hz)
    }

    /// The sounding layers' settings, with whether each is the selected one (test builds).
    #[cfg(test)]
    pub(crate) fn live_layers(&self) -> Vec<(bool, ChorusSettings)> {
        let selected = self.selected;
        let layers = self.layers.iter().enumerate();
        layers
            .filter(|(_, l)| l.live)
            .map(|(i, l)| (i == selected, l.settings))
            .collect()
    }

    /// The selected layer's delays at the end of the cell being rendered, in samples (test
    /// builds).
    #[cfg(test)]
    pub(crate) fn selected_delays(&self) -> Delays {
        self.layers[self.selected].to
    }

    /// The phase the next cell reads (test builds).
    #[cfg(test)]
    pub(crate) fn main_phase(&self) -> f64 {
        self.phase
    }

    /// The phase the next cell reads and the clock's value for it (test builds).
    #[cfg(test)]
    pub(crate) fn clock_state(&self) -> Option<(f64, f64)> {
        self.clock.map(|line| (self.phase, line.next))
    }

    /// Reads one cell for every live layer and moves the clocks on by it.
    fn read_cells(&mut self) {
        let phase_rate = self.phase_rate();
        let sr = self.sample_rate;
        let clocks = Clocks {
            cycles: self.phase,
            shimmer: self.shimmer,
        };
        let per_cell = CELL as f64 / sr as f64;
        self.phase = match self.clock.as_mut() {
            Some(line) => line.chase(self.phase),
            None => (self.phase + phase_rate as f64 * per_cell).rem_euclid(1.0),
        };
        self.shimmer = (self.shimmer + SHIMMER_HZ as f64 * per_cell).rem_euclid(1.0);
        for l in self.layers.iter_mut().filter(|l| l.live) {
            let next = l.read(&clocks, phase_rate, sr);
            l.push_cell(next);
        }
        self.pos = 0;
    }

    /// Frames until the next cell is read: 1 to [`CELL`], `CELL` on a cell's first frame.
    pub(crate) fn frames_to_next_cell(&self) -> u32 {
        CELL - self.pos
    }

    pub(crate) fn ensure_primed(&mut self) {
        if !self.primed {
            self.read_cells();
            self.read_cells();
            self.primed = true;
            self.started = true;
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
                w = [w[0] * gain, w[1] * gain];
            }
            sum = Some(sum.map_or(w, |t| [t[0] + w[0], t[1] + w[1]]));
        }
        sum.unwrap_or([0.0; 2])
    }

    /// Moves the phases `frames` on in one step.
    fn advance_oscillators(&mut self, frames: u64) {
        let sr = self.sample_rate;
        let per_frame = 1.0 / sr as f64;
        let phase_rate = self.phase_rate();
        if let Some(line) = self.clock.as_mut() {
            line.advance(frames);
        }
        self.phase = (self.phase + phase_rate as f64 * per_frame * frames as f64).rem_euclid(1.0);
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
        }
        self.update_fading();
    }
}
