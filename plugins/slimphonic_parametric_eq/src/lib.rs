//! The bundled 7-band parametric EQ, a CLAP effect in Rust built on
//! `crates/biquad`. Raw ABI structs come from `crates/clap_abi`; the
//! binary is committed, not built by the main `cargo build`.
//!
//! Rebuild after editing:
//!   scripts/ritual.sh rebuild-clap parametric_eq
//!
//! Whenever an active band's frequency crosses roughly a quarter of the
//! session rate the whole cascade runs at 2x (`waveshaping::HalfbandStage`); the
//! added latency is reported via `clap.latency` and `request_restart`
//! asks the host to re-query; it is then kept (the 1x path delayed to match) until the
//! next `activate`, so an automated band restarts the plugin once, not at every crossing.
//! Minimum-phase IIR only, no linear-phase
//! FFT mode: at the 512-2048-tap impulse lengths one could afford, it
//! resolves low bands worse than the biquads, for 5-40 ms of latency and
//! pre-ringing. Every parameter is a plain atomic read fresh each
//! block; nothing allocates on the audio thread.
//!
//! Main-thread callbacks (`state_load`, `params.*`, `latency.get`) touch
//! only atomics; a preset load flags `derived_dirty` and `process`
//! re-applies every band (see `Shared`). The total response is offered to
//! the host as a `clap.mini-curve-display/3` curve (`mini_curve.rs`).

mod bands;
#[cfg(test)]
mod fade_tests;
#[cfg(test)]
mod mid_side_tests;
mod mini_curve;
#[cfg(test)]
mod param_tests;
mod params;

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[cfg(test)]
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

use biquad::{EqBand, FilterKind};
use smoothing::OnePoleSmoother;
use std::ffi::{c_char, c_void, CStr};
use std::sync::atomic::{AtomicBool, Ordering};
use waveshaping::{HalfbandStage, LatencyDelay};
// Raw FFI layout lives in `crates/clap_abi`.
use clap_abi::*;
use clap_plugin_support::{
    does_nothing, ext, ext_lookup, param_values, port_channels, returns_true, stereo_slices,
    stereo_slices_mut, AudioPort, Instance, LatencyCell, ParamEvents, PluginAudioPorts, PluginInfo,
    PluginLatency, PluginParams, SegmentWalker,
};

use bands::*;
use params::*;

/// The longest stretch rendered at once, so scratch buffers are sized once;
/// a longer block is rendered in chunks of this many frames.
const MAX_BLOCK_FRAMES: usize = 8192;
/// The 2x path's halfband: 63 taps keep the pair flat to 18 kHz at 44.1 and 48 kHz (-1 dB at
/// 20 kHz at 44.1, none at 48), for 31 frames of latency.
const OVERSAMPLE_TAPS: usize = 63;
const OVERSAMPLE_LATENCY_SAMPLES: u32 = HalfbandStage::<OVERSAMPLE_TAPS>::LATENCY_FRAMES;
// The 1x path's `LatencyDelay` is as long as the offline oversampler's latency.
const _: () =
    assert!(waveshaping::OfflineOversampler2x::latency_samples() == OVERSAMPLE_LATENCY_SAMPLES);
type OversampleStage = HalfbandStage<OVERSAMPLE_TAPS>;
/// How long a switch in or out of 2x crossfades from the old path to the
/// new one, so the new path's fresh filter state doesn't click. The two
/// paths differ in latency (`OVERSAMPLE_LATENCY_SAMPLES` for 2x, none for
/// 1x) only in the first fade into 2x of an activation, which blends the undelayed 1x path
/// with the 31-frame-late 2x path; from then on both are aligned.
const SWITCH_CROSSFADE_MS: f64 = 5.0;

const SMOOTHING_TIME_CONSTANT_MS: f32 = 10.0;

/// What both threads touch: atomics (and other `Sync` state) only.
struct Shared {
    /// The latency in effect, published by `activate` and `process` for
    /// `latency.get` (main thread).
    latency: LatencyCell,
    /// Set when params changed without events (`state_load`, `params.flush`
    /// from the main thread); `process` then re-applies every band from the
    /// atomics.
    derived_dirty: AtomicBool,
    band_params: [BandParams; BAND_COUNT],
    output_gain_db: AtomicF32,
    /// Mid Gain and Side Gain: one gain per lane, applied after the bands.
    mid_gain_db: AtomicF32,
    side_gain_db: AtomicF32,
    /// The session rate `activate` was given, for the mini curve (main
    /// thread), which computes the response the audio path runs.
    sample_rate: AtomicF32,
    /// The `clap.mini-curve-display` state.
    curve: clap_plugin_support::MiniCurveHost,
}

impl Shared {
    /// Band `i` built fresh from its atomics at `sample_rate`. `EqBand`
    /// holds no heap memory, so building one in place never allocates.
    fn build_band(&self, i: usize, sample_rate: f64) -> EqBand {
        let p = &self.band_params[i];
        let band_type = BandType::from_param_value(p.band_type.get() as f64);
        let kind = match band_type {
            BandType::Off => FilterKind::Peaking, // inert while Off — see `process`'s own bypass check
            BandType::Filter(k) => k,
        };
        let stages = p
            .slope_stages
            .get()
            .round()
            .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
        EqBand::new(
            kind,
            p.freq_hz.get(),
            p.gain_db.get(),
            p.q.get(),
            stages,
            sample_rate as f32,
            SMOOTHING_TIME_CONSTANT_MS,
        )
    }
}

impl Shared {
    /// The rate the bands run at (`biquad::eq_design_rate`) given every band that isn't Off,
    /// whatever its Channel; the audio path and the mini curve both ask this. Reads the type
    /// atomic fresh, since `last_band_type` may be stale within a rebuild.
    pub(crate) fn design_rate(&self, sample_rate: f32, doubled_now: bool) -> f32 {
        let freqs = self
            .band_params
            .iter()
            .filter(|p| BandType::from_param_value(p.band_type.get() as f64) != BandType::Off)
            .map(|p| p.freq_hz.get());
        biquad::eq_design_rate(freqs, sample_rate, doubled_now)
    }
}

impl PluginLatency for Shared {
    fn latency(&self) -> &LatencyCell {
        &self.latency
    }
}

/// What only the audio-thread callbacks touch (see `Instance::audio_of`).
struct AudioState {
    sample_rate: f64,
    /// Both paths' bands, built at `activate()` (`None` before): index 0
    /// runs at the session rate, index 1 at double it. Only the active one
    /// runs, except during a switch's crossfade; both follow every param
    /// change.
    paths: Option<Box<[BandSet; 2]>>,
    /// Each channel's last built band type, so `process()` only touches
    /// `set_kind`/`set_stage_count` on an actual change (a type change has
    /// no glide).
    last_band_type: [BandType; BAND_COUNT],
    /// The 2x-oversampling stage, one per channel.
    oversample_l: OversampleStage,
    oversample_r: OversampleStage,
    /// Whether the 2x path is the active one; also what `clap.latency`
    /// reports off.
    oversampling_active: bool,
    /// Whether this activation has run at 2x: the latency then stays at
    /// `OVERSAMPLE_LATENCY_SAMPLES` until the next `activate` (a band automated across the
    /// threshold would otherwise restart the plugin at every crossing), and the 1x path is
    /// delayed by the same amount so both paths line up.
    sticky_latency: bool,
    delay_l: LatencyDelay,
    delay_r: LatencyDelay,
    /// Samples left in a switch's crossfade from the other path to the
    /// active one (0: none), out of `crossfade_len`.
    crossfade_remaining: usize,
    crossfade_len: usize,
    /// The other path's output during a crossfade, sized once.
    crossfade_l: Vec<f32>,
    crossfade_r: Vec<f32>,
    /// Scratch for the 2x-rate signal, sized once.
    os_scratch_l: Vec<f32>,
    os_scratch_r: Vec<f32>,
    /// The block's param events, time-sorted: a re-apply's first, then the
    /// host's. A segment's slice of it goes to each band's render.
    events: ParamEvents,
    /// Mid Gain and Side Gain as linear gains, smoothed.
    mid_gain: OnePoleSmoother,
    side_gain: OnePoleSmoother,
}

impl AudioState {
    /// Whether the 2x path should be active: some band that isn't Off
    /// sits above the threshold, with hysteresis around it
    /// (`biquad::eq_design_rate`).
    fn wants_oversampling(&self, shared: &Shared) -> bool {
        let rate = self.sample_rate as f32;
        shared.design_rate(rate, self.oversampling_active) > rate
    }

    /// `activate()`: both paths built at their rates, the active one chosen
    /// from the params, with the hysteresis of a held latency: a restart that lands with a band
    /// between 11.4 and 12.6 kHz keeps the 2x path and its 31 frames.
    fn build_paths(&mut self, shared: &Shared) {
        self.paths = Some(Box::new([
            BandSet::new(shared, self.sample_rate, MAX_BLOCK_FRAMES),
            BandSet::new(shared, self.sample_rate * 2.0, MAX_BLOCK_FRAMES * 2),
        ]));
        self.crossfade_len = ((SWITCH_CROSSFADE_MS / 1000.0 * self.sample_rate) as usize).max(1);
        self.settle(shared);
        self.sticky_latency = self.oversampling_active;
    }

    /// The start-up state the params call for (`activate`, `reset`): the path chosen with the
    /// hysteresis of a held latency, every band and gain at its stored value with no glide or
    /// fade on its way, and nothing left in a delay or filter. No allocation.
    fn settle(&mut self, shared: &Shared) {
        self.oversampling_active = self.sticky_latency;
        self.oversampling_active = self.wants_oversampling(shared);
        if let Some(paths) = self.paths.as_mut() {
            paths.iter_mut().for_each(|path| path.rebuild(shared));
        }
        self.delay_l.reset();
        self.delay_r.reset();
        self.oversample_l.reset();
        self.oversample_r.reset();
        self.crossfade_remaining = 0;
        for i in 0..BAND_COUNT {
            self.last_band_type[i] =
                BandType::from_param_value(shared.band_params[i].band_type.get() as f64);
        }
        let rate = self.sample_rate as f32;
        let gain = |db: &AtomicF32| decibel::db_to_gain(db.get());
        self.mid_gain =
            OnePoleSmoother::new(gain(&shared.mid_gain_db), SMOOTHING_TIME_CONSTANT_MS, rate);
        self.side_gain =
            OnePoleSmoother::new(gain(&shared.side_gain_db), SMOOTHING_TIME_CONSTANT_MS, rate);
    }

    /// Switches the active path: the one switched to is rebuilt in place
    /// from the params (its state has been idle, so it starts fresh; the
    /// oversampler too when that's the 2x path), and the output crossfades
    /// to it from the old path over `SWITCH_CROSSFADE_MS`. No allocation.
    fn switch_oversampling(&mut self, shared: &Shared, active: bool) {
        self.oversampling_active = active;
        if let Some(paths) = self.paths.as_mut() {
            paths[usize::from(active)].rebuild(shared);
        }
        if active {
            self.oversample_l.reset();
            self.oversample_r.reset();
        }
        self.crossfade_remaining = self.crossfade_len;
    }

    /// A re-apply's events into the cleared event list: every band's
    /// Freq/Gain/Q from its atomics, at frame 0. Returns how many.
    fn push_reapply(&mut self, shared: &Shared) -> usize {
        for (band, p) in shared.band_params.iter().enumerate() {
            for (slot, value) in [
                (SLOT_FREQ, p.freq_hz.get()),
                (SLOT_GAIN, p.gain_db.get()),
                (SLOT_Q, p.q.get()),
            ] {
                self.events
                    .push((0, band_param_id(band, slot), value as f64));
            }
        }
        self.events.len()
    }

    /// Applies `params` (indices into this block's events), whose first
    /// `reapplied` are a re-apply's: the host's events into the atomics,
    /// then the Type/Slope/Channel changes (no glide) of the bands they name, or of
    /// every band on a re-apply, and a switch into or out of 2x.
    fn apply_params(&mut self, shared: &Shared, params: std::ops::Range<usize>, reapplied: usize) {
        let mut changed = [reapplied > 0; BAND_COUNT];
        // A re-apply's values were read from the atomics, so they are never
        // written back: a state load or flush landing since would be undone
        // (and saved), where left alone it re-applies next block.
        for &(_, id, value) in &self.events[params.start + reapplied..params.end] {
            shared.apply_value(id, value);
            if let Some(Param::Band {
                band,
                slot: SLOT_TYPE | SLOT_SLOPE | SLOT_CHANNEL,
            }) = locate(id)
            {
                changed[band] = true;
            }
        }
        for band in (0..BAND_COUNT).filter(|&b| changed[b]) {
            let band_type =
                BandType::from_param_value(shared.band_params[band].band_type.get() as f64);
            let stages = shared.band_params[band]
                .slope_stages
                .get()
                .round()
                .clamp(1.0, biquad::MAX_CASCADE_STAGES as f32) as usize;
            let was_off = self.last_band_type[band] == BandType::Off;
            self.last_band_type[band] = band_type;
            if let Some(paths) = self.paths.as_mut() {
                for path in paths.iter_mut() {
                    path.apply_band(shared, band, (band_type, stages), was_off);
                }
            }
        }

        self.switch_if_due(shared);
    }

    /// The whole plugin goes in or out of 2x as band frequencies cross ~fs/4 (with
    /// hysteresis), crossfading between the two paths. A switch waits for a running fade to
    /// end (restarting it would jump from the old path at full weight: two crossings 200
    /// samples apart clicked); `render_segment` calls this again on the frame the fade ends,
    /// so the output does not depend on where a block is cut.
    fn switch_if_due(&mut self, shared: &Shared) {
        let wants = self.wants_oversampling(shared);
        if wants != self.oversampling_active && self.crossfade_remaining == 0 {
            self.switch_oversampling(shared, wants);
        }
    }

    /// A block: `self.events` (sorted, the first `reapplied` a re-apply's) cut
    /// into segments, each applied and then rendered.
    fn render_block(
        &mut self,
        shared: &Shared,
        input: (&[f32], &[f32]),
        out: (&mut [f32], &mut [f32]),
        mut reapplied: usize,
    ) {
        let mut walk = SegmentWalker::new(input.0.len());
        while let Some(segment) = walk.next(&self.events) {
            self.apply_params(
                shared,
                segment.params.clone(),
                std::mem::take(&mut reapplied),
            );
            let f = segment.frames;
            self.render_segment(
                shared,
                (&input.0[f.clone()], &input.1[f.clone()]),
                (&mut out.0[f.clone()], &mut out.1[f]),
                segment.params,
            );
        }
    }

    /// Renders `input` to `out` after a segment's `params`, in chunks that fit
    /// the scratch buffers; only the first chunk carries the band events.
    fn render_segment(
        &mut self,
        shared: &Shared,
        input: (&[f32], &[f32]),
        out: (&mut [f32], &mut [f32]),
        params: std::ops::Range<usize>,
    ) {
        let mut params = params;
        let mut start = 0;
        while start < input.0.len() {
            let mut end = (start + MAX_BLOCK_FRAMES).min(input.0.len());
            // A chunk ends where a running fade does, so a waiting switch starts there.
            let fading = self.crossfade_remaining > 0;
            if fading {
                end = end.min(start + self.crossfade_remaining);
            }
            self.render_chunk(
                shared,
                (&input.0[start..end], &input.1[start..end]),
                (&mut out.0[start..end], &mut out.1[start..end]),
                std::mem::take(&mut params),
            );
            if fading && self.crossfade_remaining == 0 {
                self.switch_if_due(shared);
            }
            start = end;
        }
    }

    /// One chunk: the input through the active path (and, during a switch's
    /// crossfade, the old path too, fading from it), then Output Gain.
    fn render_chunk(
        &mut self,
        shared: &Shared,
        (in_l, in_r): (&[f32], &[f32]),
        (out_l, out_r): (&mut [f32], &mut [f32]),
        params: std::ops::Range<usize>,
    ) {
        let n = in_l.len();
        out_l.copy_from_slice(in_l);
        out_r.copy_from_slice(in_r);
        let crossfading = self.crossfade_remaining > 0;
        if crossfading {
            self.crossfade_l[..n].copy_from_slice(in_l);
            self.crossfade_r[..n].copy_from_slice(in_r);
        }
        let active = self.oversampling_active;
        for oversampled in [false, true] {
            if oversampled == active {
                self.run_path(shared, oversampled, out_l, out_r, params.clone());
            } else if crossfading {
                let mut old_l = std::mem::take(&mut self.crossfade_l);
                let mut old_r = std::mem::take(&mut self.crossfade_r);
                self.run_path(
                    shared,
                    oversampled,
                    &mut old_l[..n],
                    &mut old_r[..n],
                    params.clone(),
                );
                self.crossfade_l = old_l;
                self.crossfade_r = old_r;
            }
        }
        if crossfading {
            // Only the frames the fade still covers are blended: one at full weight
            // would differ from the plain frame in its last bit, and so by the cuts.
            let (len, remaining) = (self.crossfade_len, self.crossfade_remaining);
            let k = remaining.min(n);
            blend(
                (&mut out_l[..k], &mut out_r[..k]),
                (&self.crossfade_l[..k], &self.crossfade_r[..k]),
                |i| (len - (remaining - i)) as f32 / len as f32,
            );
            self.crossfade_remaining = remaining - k;
            // The first fade into 2x runs against an undelayed 1x path; from its end the
            // latency is held and the 1x path delayed.
            self.sticky_latency |= self.oversampling_active && self.crossfade_remaining == 0;
        }
        self.apply_mid_side_gains(shared, out_l, out_r);
        let out_gain = decibel::db_to_gain(shared.output_gain_db.get());
        if out_gain != 1.0 {
            for i in 0..n {
                out_l[i] *= out_gain;
                out_r[i] *= out_gain;
            }
        }
    }

    /// Mid Gain and Side Gain over the finished chunk, each smoothed per sample;
    /// nothing at all while both sit at exactly 0 dB.
    fn apply_mid_side_gains(&mut self, shared: &Shared, l: &mut [f32], r: &mut [f32]) {
        self.mid_gain
            .set_target(decibel::db_to_gain(shared.mid_gain_db.get()));
        self.side_gain
            .set_target(decibel::db_to_gain(shared.side_gain_db.get()));
        let settled = |g: &OnePoleSmoother| g.value() == 1.0 && g.target() == 1.0;
        for (l, r) in l.iter_mut().zip(r.iter_mut()) {
            // Asked every frame: the round trip costs a bit, so it must end on the same one
            // however blocks are cut.
            if settled(&self.mid_gain) && settled(&self.side_gain) {
                return;
            }
            let (m, s) = stereo::mid_side::encode(*l, *r);
            let m = m * self.mid_gain.tick_arriving();
            let s = s * self.side_gain.tick_arriving();
            (*l, *r) = stereo::mid_side::decode(m, s);
        }
    }

    /// Runs path `oversampled` over `l`/`r` in place; the events in `params`
    /// land on the first frame.
    fn run_path(
        &mut self,
        shared: &Shared,
        oversampled: bool,
        l: &mut [f32],
        r: &mut [f32],
        params: std::ops::Range<usize>,
    ) {
        let Some(paths) = self.paths.as_mut() else {
            return;
        };
        // Once the latency is held, the 1x path hears the input `OVERSAMPLE_LATENCY_SAMPLES`
        // late. The delay runs on the input whichever path is active (the 2x path takes its
        // pushes unless the 1x path is running beside it in a fade), so a 1x path faded in
        // from 2x starts on real delayed input.
        if self.sticky_latency && (!oversampled || self.crossfade_remaining == 0) {
            for (x, y) in l.iter_mut().zip(r.iter_mut()) {
                let (dx, dy) = (self.delay_l.push(*x), self.delay_r.push(*y));
                if !oversampled {
                    (*x, *y) = (dx, dy);
                }
            }
        }
        if !oversampled {
            paths[0].process(shared, l, r, &self.last_band_type, &self.events[params]);
            return;
        }
        let os_len = l.len() * 2;
        self.oversample_l
            .upsample(l, &mut self.os_scratch_l[..os_len]);
        self.oversample_r
            .upsample(r, &mut self.os_scratch_r[..os_len]);
        paths[1].process(
            shared,
            &mut self.os_scratch_l[..os_len],
            &mut self.os_scratch_r[..os_len],
            &self.last_band_type,
            &self.events[params],
        );
        self.oversample_l
            .downsample(&self.os_scratch_l[..os_len], l);
        self.oversample_r
            .downsample(&self.os_scratch_r[..os_len], r);
    }

    /// The reported `clap.latency`: the oversampling latency once 2x has run.
    fn current_latency_samples(&self) -> u32 {
        if self.oversampling_active || self.sticky_latency {
            OVERSAMPLE_LATENCY_SAMPLES
        } else {
            0
        }
    }
}

/// The instance behind `plugin_data`: `Shared` for every callback,
/// `AudioState` for the audio-thread ones (see `Instance`).
type Plugin = Instance<Shared, AudioState>;

fn new_instance(host: *const ClapHost) -> Plugin {
    Instance::new(
        host,
        Shared {
            latency: LatencyCell::new(0),
            derived_dirty: AtomicBool::new(false),
            band_params: std::array::from_fn(BandParams::new),
            output_gain_db: AtomicF32::new(0.0),
            mid_gain_db: AtomicF32::new(0.0),
            side_gain_db: AtomicF32::new(0.0),
            sample_rate: AtomicF32::new(48_000.0),
            curve: clap_plugin_support::MiniCurveHost::new(),
        },
        AudioState {
            sample_rate: 48_000.0,
            paths: None,
            last_band_type: std::array::from_fn(|i| BandType::Filter(DEFAULT_BAND_KINDS[i])),
            oversample_l: OversampleStage::new(),
            oversample_r: OversampleStage::new(),
            oversampling_active: false,
            sticky_latency: false,
            delay_l: LatencyDelay::default(),
            delay_r: LatencyDelay::default(),
            crossfade_remaining: 0,
            crossfade_len: 1,
            crossfade_l: vec![0.0; MAX_BLOCK_FRAMES],
            crossfade_r: vec![0.0; MAX_BLOCK_FRAMES],
            os_scratch_l: vec![0.0; MAX_BLOCK_FRAMES * 2],
            os_scratch_r: vec![0.0; MAX_BLOCK_FRAMES * 2],
            events: ParamEvents::new(),
            mid_gain: OnePoleSmoother::new(1.0, SMOOTHING_TIME_CONSTANT_MS, 48_000.0),
            side_gain: OnePoleSmoother::new(1.0, SMOOTHING_TIME_CONSTANT_MS, 48_000.0),
        },
    )
}

// clap_plugin vtable

unsafe extern "C" fn plugin_activate(
    plugin: *const ClapPlugin,
    sample_rate: f64,
    _min_frames: u32,
    _max_frames: u32,
) -> bool {
    clap_abi::ffi_guard(false, || {
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        inst.sample_rate = sample_rate.max(1.0);
        shared.sample_rate.set(inst.sample_rate as f32);
        inst.build_paths(shared);
        shared.latency.set(inst.current_latency_samples());
        true
    })
}

unsafe extern "C" fn plugin_deactivate(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Plugin::audio_of(plugin);
        inst.paths = None;
    })
}

unsafe extern "C" fn plugin_reset(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || {
        let inst = Plugin::audio_of(plugin);
        let shared = Plugin::shared_of(plugin);
        // The latency, once reached, is held until the next activation.
        inst.sticky_latency |= inst.oversampling_active;
        inst.settle(shared);
        inst.sticky_latency |= inst.oversampling_active;
    })
}

unsafe extern "C" fn plugin_process(plugin: *const ClapPlugin, process: *const ClapProcess) -> i32 {
    clap_abi::guarded_process(plugin, process, || {
        let host = Plugin::host_of(plugin);
        let shared = Plugin::shared_of(plugin);
        let inst = Plugin::audio_of(plugin);
        let proc = &*process;
        let frame_count = proc.frames_count as usize;

        // Params changed without events (a preset or project load, a main-thread
        // flush): glide every band to its atomics and re-apply Type/Slope. The
        // re-apply is the block's first `reapplied` events, at frame 0 (the
        // sort is stable, so they stay first).
        inst.events.clear();
        let reapplied = if shared.derived_dirty.swap(false, Ordering::AcqRel) {
            inst.push_reapply(shared)
        } else {
            0
        };
        for event in param_values(proc.in_events) {
            inst.events.push(event);
        }
        inst.events.sort();

        // Any band or Output Gain event, or a re-apply: the curve moved.
        if !inst.events.is_empty() {
            mini_curve::note_moved(plugin);
        }

        let io = port_channels(proc.audio_inputs, proc.audio_inputs_count, 0, 2)
            .zip(port_channels(
                proc.audio_outputs,
                proc.audio_outputs_count,
                0,
                2,
            ))
            .filter(|_| frame_count > 0);
        let Some((inputs, outputs)) = io else {
            // No audio to render: every event still lands in the atomics and bands.
            inst.apply_params(shared, 0..inst.events.len(), reapplied);
            shared.latency.publish(host, inst.current_latency_samples());
            return CLAP_PROCESS_CONTINUE;
        };
        let (in_l, in_r) = stereo_slices(inputs, frame_count);
        let (out_l, out_r) = stereo_slices_mut(outputs, frame_count);

        inst.render_block(shared, (in_l, in_r), (out_l, out_r), reapplied);
        shared.latency.publish(host, inst.current_latency_samples());

        // Nothing here outlasts its input by more than its filters'
        // ringing: once input and output are quiet, the host may stop
        // calling until input returns.
        CLAP_PROCESS_CONTINUE_IF_NOT_QUIET
    })
}

// clap.latency

static LATENCY_EXT: ClapPluginLatency = Plugin::latency_ext();

unsafe extern "C" fn plugin_get_extension(
    _plugin: *const ClapPlugin,
    id: *const c_char,
) -> *const c_void {
    ext_lookup(
        id,
        &[
            (CLAP_EXT_AUDIO_PORTS, ext(&AUDIO_PORTS_EXT)),
            (CLAP_EXT_PARAMS, ext(&PARAMS_EXT)),
            (CLAP_EXT_STATE, ext(&STATE_EXT)),
            (CLAP_EXT_LATENCY, ext(&LATENCY_EXT)),
            (
                CLAP_EXT_MINI_CURVE_DISPLAY,
                ext(clap_plugin_support::mini_curve_ext::<mini_curve::Curve>()),
            ),
        ],
    )
}

// clap.audio-ports: one stereo input, one stereo output

impl PluginAudioPorts for Shared {
    const INPUTS: &'static [AudioPort] = &[AudioPort::stereo("Input")];
    const OUTPUTS: &'static [AudioPort] = &[AudioPort::stereo("Output")];
}

static AUDIO_PORTS_EXT: ClapPluginAudioPorts = Plugin::audio_ports_ext();

// clap.params

/// The generic `clap.params`, with `flush` also marking the curve: a
/// bypassed slot gets its param changes through `flush` alone, with no
/// `process` to notice the band moved.
static PARAMS_EXT: ClapPluginParams = ClapPluginParams {
    flush: params_flush,
    ..Plugin::params_ext()
};

unsafe extern "C" fn params_flush(
    plugin: *const ClapPlugin,
    in_events: *const ClapInputEvents,
    out_events: *const ClapOutputEvents,
) {
    (Plugin::params_ext().flush)(plugin, in_events, out_events);
    clap_abi::ffi_guard((), || {
        if param_values(in_events).next().is_some() {
            mini_curve::note_moved(plugin);
        }
    })
}

// clap.state: magic+version, then every param's f64 in
// `param_id_at_index` order.

const STATE_MAGIC: u32 = 0x5350_4551; // "SPEQ"
/// 3: Channel per band and Mid/Side Gain joined the param list (and its order).
const STATE_VERSION: u32 = 3;

/// The generic f64 state, with `load` also marking the curve (a preset
/// loaded into a bypassed slot).
static STATE_EXT: ClapPluginState = ClapPluginState {
    load: state_load,
    ..Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>()
};

unsafe extern "C" fn state_load(plugin: *const ClapPlugin, stream: *const ClapIStream) -> bool {
    let loaded = (Plugin::f64_state_ext::<STATE_MAGIC, STATE_VERSION>().load)(plugin, stream);
    if loaded {
        clap_abi::ffi_guard((), || mini_curve::note_moved(plugin));
    }
    loaded
}

// Descriptor, factory, entry point

const PLUGIN_ID: &CStr = c"com.slimphonic.parametric-eq";

static PLUGIN_INFO: PluginInfo = PluginInfo {
    id: PLUGIN_ID,
    name: c"Slim Parametric EQ",
    vendor: c"Slimphonic",
    version: c"0.1.0",
    description: c"A 7-band parametric EQ (RBJ biquads)",
    features: &[c"audio-effect", c"equalizer"],
};

fn new_plugin(host: *const ClapHost, desc: *const ClapPluginDescriptor) -> ClapPlugin {
    ClapPlugin {
        desc,
        plugin_data: new_instance(host).into_plugin_data(),
        init: plugin_init,
        destroy: Plugin::destroy,
        activate: plugin_activate,
        deactivate: plugin_deactivate,
        start_processing: returns_true,
        stop_processing: does_nothing,
        reset: plugin_reset,
        process: plugin_process,
        get_extension: plugin_get_extension,
        on_main_thread: plugin_on_main_thread,
    }
}

unsafe extern "C" fn plugin_init(plugin: *const ClapPlugin) -> bool {
    clap_abi::ffi_guard(false, || {
        mini_curve::init(plugin);
        true
    })
}

unsafe extern "C" fn plugin_on_main_thread(plugin: *const ClapPlugin) {
    clap_abi::ffi_guard((), || mini_curve::on_main_thread(plugin))
}

clap_plugin_support::single_plugin_entry!(info: PLUGIN_INFO, create: new_plugin);

#[cfg(test)]
mod standard_tests {
    clap_test_host::standard_plugin_tests! {
        entry: &super::clap_entry, id: super::PLUGIN_ID, instrument: false,
        shared: super::Shared,
        step: (super::PARAM_OUTPUT_GAIN, -12.0),
    }
}

#[cfg(test)]
mod long_block_tests {
    /// A block longer than the scratch buffers is rendered whole, not cut off.
    #[test]
    fn a_block_past_the_scratch_size_is_rendered_to_its_end() {
        let frames = 3 * super::MAX_BLOCK_FRAMES + 5;
        let input = vec![0.5f32; frames];
        let (mut l, mut r) = (vec![0.0f32; frames], vec![0.0f32; frames]);
        let plugin = clap_test_host::TestPlugin::new(&super::clap_entry, super::PLUGIN_ID);
        plugin.process_params(Some((&input, &input)), &mut l, &mut r, &[]);
        assert!(l[frames - 100..].iter().all(|v| (v - 0.5).abs() < 0.05));
    }
}

#[cfg(test)]
mod thread_safety_tests {
    /// The interleaving the loop above hits only now and then, made certain:
    /// `process` reads the bands for a re-apply, a state load lands, then
    /// `process` applies what it read. A save right after returns the loaded
    /// state, not the one the re-apply read.
    #[test]
    fn a_state_loaded_while_process_reapplies_an_older_one_is_what_a_save_returns() {
        use super::*;
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let older = plugin.save().expect("save");
        plugin.flush_values(&[
            (10 + SLOT_FREQ, 440.0),
            (10 + SLOT_GAIN, 6.0),
            (10 + SLOT_Q, 2.0),
        ]);
        let loaded = plugin.save().expect("save");
        assert!(older != loaded, "the two states differ in band 2");
        assert!(plugin.load(&older), "state_load");

        // SAFETY: this thread is the only one calling the plugin, and the
        // loads in between touch only `Shared`.
        let (shared, inst) = unsafe {
            (
                Plugin::shared_of(plugin.ptr()),
                Plugin::audio_of(plugin.ptr()),
            )
        };
        assert!(shared.derived_dirty.swap(false, Ordering::AcqRel));
        inst.events.clear();
        let reapplied = inst.push_reapply(shared);
        assert!(plugin.load(&loaded), "state_load");
        inst.apply_params(shared, 0..reapplied, reapplied);

        assert!(
            plugin.save().expect("save") == loaded,
            "the save holds the bands loaded last"
        );
    }
}

/// Plan step 5.6: switching in and out of 2x has hysteresis and never
/// allocates.
#[cfg(test)]
mod oversampling_switch_tests {
    use super::*;

    /// The Presence band (a high shelf, on by default; the Air band starts Off).
    const SWEPT_BAND: usize = 5;

    fn set_freq(plugin: &clap_test_host::TestPlugin, hz: f64) {
        plugin.flush_values(&[(band_param_id(SWEPT_BAND, SLOT_FREQ), hz)]);
    }

    /// Processes `blocks` blocks and returns how often the reported
    /// latency changed (each change is one switch in or out of 2x), and
    /// the allocations and frees counted inside `process` alone.
    fn run(
        plugin: &clap_test_host::TestPlugin,
        blocks: usize,
        latency: &mut Option<u32>,
    ) -> (usize, usize, usize) {
        let input: Vec<f32> = (0..256).map(|i| (i as f32 * 0.3).sin() * 0.5).collect();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let (mut toggles, mut allocs, mut frees) = (0, 0, 0);
        for _ in 0..blocks {
            let a = alloc_counter::thread_alloc_count();
            let f = alloc_counter::thread_free_count();
            plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
            allocs += alloc_counter::thread_alloc_count() - a;
            frees += alloc_counter::thread_free_count() - f;
            assert!(l.iter().chain(&r).all(|s| s.is_finite()));
            let now = plugin.latency();
            if latency.is_some() && now != *latency {
                toggles += 1;
            }
            *latency = now;
        }
        (toggles, allocs, frees)
    }

    /// A fresh EQ (bands 1 and 7 Off, the rest at their defaults) runs at 1x: no latency.
    #[test]
    fn a_fresh_eq_adds_no_latency() {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        let mut latency = None;
        run(&plugin, 4, &mut latency);
        assert_eq!(latency, Some(0));
    }

    /// A fresh plugin activated with the swept band at `hz` (2x when above the threshold).
    fn plugin_activated_at(hz: f64) -> clap_test_host::TestPlugin {
        let plugin = clap_test_host::TestPlugin::new(&clap_entry, PLUGIN_ID);
        set_freq(&plugin, hz);
        reactivate(&plugin);
        plugin
    }

    fn reactivate(plugin: &clap_test_host::TestPlugin) {
        let ptr = plugin.ptr();
        // SAFETY: this thread is the only one calling the plugin.
        unsafe {
            ((*ptr).deactivate)(ptr);
            assert!(((*ptr).activate)(ptr, 48_000.0, 1, 8192));
        }
    }

    /// A band swept across the threshold and back 100 times restarts the plugin once (the
    /// latency goes up and stays) or, activated at 2x, never; `process` allocates and frees
    /// nothing through all of it.
    #[test]
    fn sweeping_across_the_threshold_restarts_at_most_once_without_allocating() {
        let threshold = 12_000.0; // a quarter of 48 kHz: `biquad::eq_design_rate`
        for (start_hz, restarts) in [(threshold * 0.5, 1), (threshold * 1.5, 0)] {
            let plugin = plugin_activated_at(start_hz);
            let mut latency = None;
            run(&plugin, 4, &mut latency);
            let (mut allocs, mut frees) = (0, 0);
            for _ in 0..100 {
                for hz in [threshold * 1.2, threshold * 0.8] {
                    set_freq(&plugin, hz);
                    let (_, a, f) = run(&plugin, 8, &mut latency);
                    allocs += a;
                    frees += f;
                }
            }
            assert_eq!(plugin.restart_requests(), restarts, "from {start_hz} Hz");
            assert_eq!(latency, Some(OVERSAMPLE_LATENCY_SAMPLES));
            assert_eq!((allocs, frees), (0, 0), "(allocations, frees) in process");
        }
    }

    /// Once 2x has run, the 1x path is the plain 1x output delayed by exactly the reported
    /// latency, bit for bit.
    #[test]
    fn the_delayed_1x_path_is_the_plain_one_shifted_by_the_latency() {
        let input: Vec<f32> = (0..1024).map(|i| (i as f32 * 0.37).sin() * 0.5).collect();
        let render = |plugin: &clap_test_host::TestPlugin| {
            let (mut l, mut r) = (vec![0.0f32; 1024], vec![0.0f32; 1024]);
            for (i, o) in input
                .chunks(256)
                .zip(l.chunks_mut(256).zip(r.chunks_mut(256)))
            {
                plugin.process(Some((i, i)), o.0, o.1, &[]);
            }
            l
        };
        let sticky = plugin_activated_at(15_000.0);
        render(&sticky);
        set_freq(&sticky, 8_000.0);
        let delayed = render(&sticky);
        let plain = render(&plugin_activated_at(8_000.0));
        let shift = OVERSAMPLE_LATENCY_SAMPLES as usize;
        assert_eq!(delayed[400..], plain[400 - shift..1024 - shift]);
    }

    /// A reset takes the path the knobs call for at once: nothing is left to crossfade from.
    #[test]
    fn a_reset_after_leaving_2x_renders_the_same_each_time() {
        let input: Vec<f32> = (0..1024).map(|i| (i as f32 * 0.37).sin() * 0.5).collect();
        let plugin = plugin_activated_at(15_000.0);
        set_freq(&plugin, 8_000.0);
        let pass = || {
            plugin.reset();
            let (mut l, mut r) = (vec![0.0f32; 1024], vec![0.0f32; 1024]);
            plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
            l
        };
        assert_eq!(pass(), pass());
    }

    /// Wobbling within the hysteresis band (±4 % around the threshold)
    /// never switches.
    #[test]
    fn wobbling_near_the_threshold_does_not_toggle() {
        let threshold = 12_000.0; // a quarter of 48 kHz: `biquad::eq_design_rate`

        // Activated above the switch-on point (2x), then below it (1x).
        for (start, expected) in [(1.1, OVERSAMPLE_LATENCY_SAMPLES), (0.8, 0)] {
            let plugin = plugin_activated_at(threshold * start);
            let mut latency = None;
            run(&plugin, 4, &mut latency);
            assert_eq!(latency, Some(expected));
            let mut toggles = 0;
            for i in 0..200 {
                set_freq(&plugin, threshold * if i % 2 == 0 { 0.96 } else { 1.04 });
                toggles += run(&plugin, 2, &mut latency).0;
            }
            assert_eq!(toggles, 0);
        }
    }

    /// A restart that lands with the band inside the hysteresis window keeps the 2x latency.
    #[test]
    fn a_restart_inside_the_hysteresis_window_keeps_the_latency() {
        let plugin = plugin_activated_at(13_000.0);
        set_freq(&plugin, 12_000.0);
        reactivate(&plugin);
        assert_eq!(plugin.latency(), Some(OVERSAMPLE_LATENCY_SAMPLES));
    }

    /// The switch itself doesn't click and, the latency held, doesn't dip: a steady 1 kHz sine's
    /// largest sample-to-sample step stays near its steady-state one, and the output stays
    /// near the steady block (a whole number of periods, so each block repeats it), through the
    /// blocks where the path switches, in both directions (the crossfade covers the new path's
    /// fresh filter state, and runs between aligned paths).
    #[test]
    fn a_switch_crossfades_instead_of_clicking() {
        let threshold = 12_000.0; // a quarter of 48 kHz: `biquad::eq_design_rate`
        let plugin = plugin_activated_at(threshold * 1.2);
        let mut frame = 0usize;
        let mut previous = 0.0f32;
        // The largest step and the largest distance from `reference` (one block) over `blocks`
        // blocks, and the last block.
        let mut measure =
            |plugin: &clap_test_host::TestPlugin, blocks: usize, reference: &[f32]| {
                let (mut largest, mut apart) = (0.0f32, 0.0f32);
                let mut last = vec![];
                for _ in 0..blocks {
                    let input: Vec<f32> = (0..240)
                        .map(|_| {
                            frame += 1;
                            (0.5 * (2.0 * std::f64::consts::PI * 1_000.0 * frame as f64 / 48_000.0)
                                .sin()) as f32
                        })
                        .collect();
                    let (mut l, mut r) = (vec![0.0f32; 240], vec![0.0f32; 240]);
                    plugin.process(Some((&input, &input)), &mut l, &mut r, &[]);
                    for &x in &l {
                        largest = largest.max((x - previous).abs());
                        previous = x;
                    }
                    apart = l
                        .iter()
                        .zip(reference)
                        .fold(apart, |m, (a, b)| m.max((a - b).abs()));
                    last = l;
                }
                (largest, apart, last)
            };
        measure(&plugin, 20, &[]);
        let (steady, _, reference) = measure(&plugin, 20, &[]);
        for hz in [threshold * 0.8, threshold * 1.2, threshold * 0.8] {
            set_freq(&plugin, hz);
            let (at_switch, apart, _) = measure(&plugin, 4, &reference);
            assert!(
                at_switch < steady * 2.0,
                "switch to {hz} Hz: step {at_switch} vs steady {steady}"
            );
            // Into 2x the fresh 2x filters settle inside the fade, so only 1x (the delayed path
            // fed real input from the start) is held to the steady block.
            assert!(
                hz > threshold || apart < 0.02,
                "switch to {hz} Hz: {apart} from the steady block"
            );
            measure(&plugin, 20, &[]);
        }
    }
}
