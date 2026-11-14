//! `clap.mini-curve-display/3` (draft): a small curve the plugin renders
//! and the host draws in its effect slot (an EQ's response).
//!
//! Host side: `get_hints` answers the axis ranges this host wants per
//! curve kind (`axis_hints`); `set_dynamic` and `changed` are
//! `[main-thread]` and only record (an atomic, an attention bit), so a
//! misplaced call from `process()` can do no harm. Plugin side:
//! `MiniCurve`, kept in `ClapMainThread`, owns the value buffers and calls
//! `set_observed`/`render`. The MIDI and audio effects pane asks for the curve
//! each frame it draws a visible slot (`ClapMainThread::mini_curve`, which
//! stamps the pass); the per-frame service unobserves any curve not
//! stamped in the previous pass (`retire_unseen_mini_curve`), so a slot
//! scrolled away, a track switched or a pane closed needs no call of its
//! own. Nothing the plugin writes back is trusted: at most `MAX_CURVES`
//! buffers, its counts clamped, and the values read from our own buffers,
//! never through the pointers or counts it may have rewritten.

use super::*;
use std::time::{Duration, Instant};

/// Curves one plugin gets buffers for; a plugin asking for more is drawn
/// with its first four (the space is small anyway).
pub(crate) const MAX_CURVES: usize = 4;
/// The widest curve in values: a strip wider than this many physical
/// pixels is drawn from this many.
const MAX_VALUES: usize = 4096;
/// A dynamic curve re-renders at most this often (30 Hz).
pub(crate) const DYNAMIC_RENDER_INTERVAL: Duration = Duration::from_millis(33);

/// The axis ranges this host draws a curve kind with, as `get_hints`
/// answers them; `None` for a kind whose ranges are the plugin's own
/// (unspecified). A time series' window spans the strip whatever its
/// length, so its x is 0..1 (one window, a ducker's one cycle); its y is
/// the plugin's own by the draft, and this host suggests linear gain,
/// 0..1 (silence at the bottom, unity at the top), which a level-over-time
/// curve such as the Wummsgeber's takes and another may ignore.
pub(crate) fn axis_hints(kind: i32) -> Option<ClapMiniCurveDisplayCurveHints> {
    let (x_min, x_max, y_min, y_max) = match kind {
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_RESPONSE => (20.0, 20_000.0, -18.0, 18.0),
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_PHASE_RESPONSE => {
            (20.0, 20_000.0, -std::f64::consts::PI, std::f64::consts::PI)
        }
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TRANSFER_CURVE => (-60.0, 0.0, -60.0, 0.0),
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_GAIN_REDUCTION => (0.0, 4.0, -24.0, 0.0),
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES => (0.0, 1.0, 0.0, 1.0),
        _ => return None,
    };
    Some(ClapMiniCurveDisplayCurveHints {
        x_min,
        x_max,
        y_min,
        y_max,
    })
}

/// A kind this host knows, else `UNSPECIFIED` (the plugin's field is not
/// trusted).
fn known_kind(kind: i32) -> i32 {
    if (CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_UNSPECIFIED
        ..=CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_TIME_SERIES)
        .contains(&kind)
    {
        kind
    } else {
        CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_UNSPECIFIED
    }
}

unsafe extern "C" fn host_get_hints(
    host: *const ClapHost,
    kind: u32,
    hints: *mut ClapMiniCurveDisplayCurveHints,
) -> bool {
    clap_abi::ffi_guard(false, || {
        if hints.is_null()
            || main_thread_data(host, "clap_host_mini_curve_display.get_hints").is_none()
        {
            return false;
        }
        match i32::try_from(kind).ok().and_then(axis_hints) {
            Some(answer) => {
                *hints = answer;
                true
            }
            None => false,
        }
    })
}

unsafe extern "C" fn host_set_dynamic(host: *const ClapHost, is_dynamic: bool) {
    clap_abi::ffi_guard((), || {
        if let Some(data) = main_thread_data(host, "clap_host_mini_curve_display.set_dynamic") {
            data.curve_dynamic.store(is_dynamic, Ordering::Release);
        }
    })
}

unsafe extern "C" fn host_changed(host: *const ClapHost, flags: u32) {
    clap_abi::ffi_guard((), || {
        let Some(data) = main_thread_data(host, "clap_host_mini_curve_display.changed") else {
            return;
        };
        // Axis names aren't drawn, so only the content matters.
        if flags & CLAP_MINI_CURVE_DISPLAY_CURVE_CHANGED != 0 {
            data.readouts
                .request_attention(crate::plugin_readouts::ATTENTION_CURVE);
        }
    })
}

pub(super) static HOST_MINI_CURVE_DISPLAY: ClapHostMiniCurveDisplay = ClapHostMiniCurveDisplay {
    get_hints: host_get_hints,
    set_dynamic: host_set_dynamic,
    changed: host_changed,
};

/// The curves a `render` produced, in paint order (each over the last),
/// borrowed from `MiniCurve`'s own buffers.
pub(crate) struct MiniCurveView<'a> {
    kinds: &'a [i32],
    values: &'a [Vec<u16>],
    dynamic: bool,
}

impl<'a> MiniCurveView<'a> {
    /// Each curve's kind (a known one, else unspecified) and values.
    pub(crate) fn curves(&self) -> impl Iterator<Item = (i32, &'a [u16])> + '_ {
        self.kinds
            .iter()
            .zip(self.values)
            .map(|(&kind, values)| (kind, values.as_slice()))
    }

    /// The plugin keeps its curve changing (`set_dynamic(true)`): the
    /// caller repaints at `DYNAMIC_RENDER_INTERVAL`.
    pub(crate) fn dynamic(&self) -> bool {
        self.dynamic
    }
}

/// One instance's mini-curve state, main thread only (in
/// `ClapMainThread`).
pub(super) struct MiniCurve {
    ext: *const ClapPluginMiniCurveDisplay,
    /// What `get_curve_count` last answered, clamped to `MAX_CURVES`.
    count: usize,
    /// Whether `set_observed(true)` is in force.
    observed: bool,
    /// The pass the strip last asked for the curve in.
    drawn_pass: Option<u64>,
    /// The pass and time of the last `render`.
    rendered_pass: Option<u64>,
    rendered_at: Option<Instant>,
    /// The content must be rendered again: newly observed, resized, or
    /// the plugin said it `changed`.
    stale: bool,
    /// `MAX_CURVES` buffers of `width` values each, reallocated only when
    /// the width changes.
    values: Vec<Vec<u16>>,
    width: usize,
    kinds: [i32; MAX_CURVES],
    /// Curves the last `render` filled, at most `count`.
    rendered: usize,
    /// `render` calls, for the tests.
    #[cfg(test)]
    pub(super) renders: usize,
}

impl MiniCurve {
    /// The plugin's `clap.mini-curve-display/3`, if it has one. Main
    /// thread.
    pub(super) unsafe fn lookup(plugin_ptr: *const ClapPlugin) -> Option<Self> {
        let ext = query_ext::<ClapPluginMiniCurveDisplay>(
            &*plugin_ptr,
            plugin_ptr,
            CLAP_EXT_MINI_CURVE_DISPLAY,
        )?;
        let mut curve = Self {
            ext,
            count: 0,
            observed: false,
            drawn_pass: None,
            rendered_pass: None,
            rendered_at: None,
            stale: true,
            values: Vec::new(),
            width: 0,
            kinds: [CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_UNSPECIFIED; MAX_CURVES],
            rendered: 0,
            #[cfg(test)]
            renders: 0,
        };
        curve.count = curve.read_count(plugin_ptr);
        Some(curve)
    }

    unsafe fn read_count(&self, plugin_ptr: *const ClapPlugin) -> usize {
        ((*self.ext).get_curve_count)(plugin_ptr).min(MAX_CURVES as u32) as usize
    }

    /// Whether the plugin has a curve to show.
    pub(super) fn offered(&self) -> bool {
        self.count > 0
    }

    /// The plugin said its static curve changed.
    pub(super) fn mark_changed(&mut self) {
        self.stale = true;
    }

    /// The curve for a strip `width` physical pixels wide drawn in `pass`:
    /// observes it if it wasn't, renders when stale (or, dynamic, at most
    /// every `DYNAMIC_RENDER_INTERVAL`), never twice in one pass. `None`
    /// while the plugin has no curve. Main thread.
    pub(super) unsafe fn view(
        &mut self,
        plugin_ptr: *const ClapPlugin,
        dynamic: bool,
        pass: u64,
        width: usize,
        now: Instant,
    ) -> Option<MiniCurveView<'_>> {
        self.drawn_pass = Some(pass);
        if !self.observed {
            ((*self.ext).set_observed)(plugin_ptr, true);
            self.observed = true;
            // Observing invalidates the content (and the count may have
            // changed while nobody looked).
            self.stale = true;
            self.count = self.read_count(plugin_ptr);
        }
        if self.count == 0 {
            return None;
        }
        let width = width.clamp(1, MAX_VALUES);
        if width != self.width || self.values.len() != MAX_CURVES {
            self.values = vec![vec![0; width]; MAX_CURVES];
            self.width = width;
            self.stale = true;
        }
        let due = self.stale
            || (dynamic
                && self
                    .rendered_at
                    .is_none_or(|at| now.duration_since(at) >= DYNAMIC_RENDER_INTERVAL));
        if due && self.rendered_pass != Some(pass) {
            self.render(plugin_ptr);
            self.rendered_pass = Some(pass);
            self.rendered_at = Some(now);
            self.stale = false;
        }
        Some(MiniCurveView {
            kinds: &self.kinds[..self.rendered],
            values: &self.values[..self.rendered],
            dynamic,
        })
    }

    /// `render` into our own buffers (cleared first, so a value the plugin
    /// left alone isn't drawn), then the kinds it reported, clamped.
    unsafe fn render(&mut self, plugin_ptr: *const ClapPlugin) {
        self.count = self.read_count(plugin_ptr);
        let count = self.count;
        for buffer in &mut self.values[..count] {
            buffer.fill(0);
        }
        let width = self.width as u32;
        let mut curves: [ClapMiniCurveDisplayCurveData; MAX_CURVES] =
            std::array::from_fn(|i| ClapMiniCurveDisplayCurveData {
                curve_kind: CLAP_MINI_CURVE_DISPLAY_CURVE_KIND_UNSPECIFIED,
                values: self.values[i].as_mut_ptr(),
                values_count: width,
            });
        #[cfg(test)]
        {
            self.renders += 1;
        }
        let rendered = if count == 0 {
            0
        } else {
            ((*self.ext).render)(plugin_ptr, curves.as_mut_ptr(), count as u32)
        };
        self.rendered = (rendered as usize).min(count);
        for (kind, curve) in self.kinds.iter_mut().zip(&curves).take(self.rendered) {
            *kind = known_kind(curve.curve_kind);
        }
    }

    /// Unobserves the curve if no strip asked for it in the pass before
    /// `pass`. Main thread.
    pub(super) unsafe fn retire_unseen(&mut self, plugin_ptr: *const ClapPlugin, pass: u64) {
        if self.observed && self.drawn_pass.is_none_or(|drawn| drawn + 1 < pass) {
            ((*self.ext).set_observed)(plugin_ptr, false);
            self.observed = false;
        }
    }

    #[cfg(test)]
    pub(super) fn is_observed(&self) -> bool {
        self.observed
    }
}

impl ClapMainThread {
    /// Whether the plugin offers a mini curve (`clap.mini-curve-display/3`
    /// with at least one curve), so its effect slot makes room for it.
    pub fn offers_mini_curve(&self) -> bool {
        self.mini_curve.as_ref().is_some_and(MiniCurve::offered)
    }

    /// The plugin's curves for a strip `width_px` physical pixels wide,
    /// drawn in `pass` (`egui::Context::cumulative_pass_nr`); see
    /// `MiniCurve::view`. Call only for a strip actually on screen: it
    /// keeps the curve observed.
    pub(crate) fn mini_curve(
        &mut self,
        pass: u64,
        width_px: usize,
        now: Instant,
    ) -> Option<MiniCurveView<'_>> {
        let dynamic = self.core.host_data.curve_dynamic.load(Ordering::Acquire);
        let plugin_ptr = self.core.plugin_ptr;
        let curve = self.mini_curve.as_mut()?;
        // SAFETY: main thread (this half's own contract).
        unsafe { curve.view(plugin_ptr, dynamic, pass, width_px, now) }
    }

    /// Once per frame, before drawing: tells the plugin its curve is no
    /// longer observed if no strip drew it last pass.
    pub(crate) fn retire_unseen_mini_curve(&mut self, pass: u64) {
        let plugin_ptr = self.core.plugin_ptr;
        if let Some(curve) = &mut self.mini_curve {
            // SAFETY: main thread.
            unsafe { curve.retire_unseen(plugin_ptr, pass) };
        }
    }

    /// See `MiniCurve::mark_changed`; from `service_attention`.
    pub(super) fn mini_curve_changed(&mut self) {
        if let Some(curve) = &mut self.mini_curve {
            curve.mark_changed();
        }
    }

    #[cfg(test)]
    pub(crate) fn mini_curve_for_test(&self) -> Option<(bool, usize)> {
        self.mini_curve
            .as_ref()
            .map(|curve| (curve.is_observed(), curve.renders))
    }
}

#[cfg(test)]
#[path = "mini_curve_tests.rs"]
mod tests;
