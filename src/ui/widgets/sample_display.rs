//! A sample's zoomable waveform display (`SampleDisplay`: the view, the peak cache, the frame,
//! the traces and the scrollbar) and the pills of its edits (`sample_edit_controls`). The caller
//! layers its own marks on the `WaveView` it gets back.

use super::*;
use crate::texts::text;
use crate::time_signature::TimeSignature;
use crate::waveform_overview::{column_ranges, too_coarse, OVERVIEW_PAIRS_PER_SECOND};
use sample_asset::{NormalizeMode, SampleEdits};

type PaintPicture<'a> = dyn Fn(&egui::Painter, &WaveView) + 'a;

/// The sound a display shows, its frames read as `(channel, frame)`: the untouched file, a dim
/// trace, and the edited one drawn over it.
pub(crate) struct DisplaySound<'a> {
    pub(crate) frames: usize,
    pub(crate) rate: f32,
    pub(crate) channels: u16,
    pub(crate) read: [&'a dyn Fn(usize, i64) -> f32; 2],
    /// A picture the caller has ready, instead of the two traces: no frame is read.
    pub(crate) picture: Option<&'a PaintPicture<'a>>,
    /// The notes and chords under the plot, in the display's own seconds.
    pub(crate) strip: &'a NoteStrip,
}

/// A trace's peaks and RMS per bucket, of the channel average.
type Levels = (Vec<(f32, f32)>, Vec<f32>);

/// One display's zoom, width and peak cache.
#[derive(Default)]
pub(crate) struct SampleDisplay {
    /// The zoom/pan window in seconds, not beats: scrolling through audio
    /// shouldn't jump when the tempo changes.
    pub(crate) visible_secs: f32,
    pub(crate) scroll_secs: f32,
    /// The untouched file's peaks, drawn as a dim background trace.
    /// Bucketed over the visible window only, so zooming reveals detail.
    pub(crate) raw_peaks: Vec<(f32, f32)>,
    pub(crate) edited_peaks: Vec<(f32, f32)>,
    /// The edited trace's per-bucket RMS, the brighter core.
    edited_rms: Vec<f32>,
    /// Both traces whole at the lanes' overview density, scanned when a zoom first needs them:
    /// the lanes' own overview has neither the channel average nor its RMS.
    overviews: [Option<Levels>; 2],
    /// `(scroll_secs, visible_secs, buckets)` the peaks were last computed for.
    applied_view: Option<(f32, f32, usize)>,
    /// The waveform's drawn width last frame (`None` on a sample's first), so a resize can
    /// reveal or hide sample at the same seconds per point.
    drawn_width: Option<f32>,
    /// How many times the peaks were recomputed, for the tests.
    #[cfg(test)]
    pub(crate) peak_passes: u32,
}

/// The fewest and most peak buckets a view takes; one per point of drawn width between.
const WAVEFORM_BUCKETS: std::ops::RangeInclusive<usize> = 256..=4096;

/// The peak buckets for a waveform `width` points wide.
pub(crate) fn bucket_count(width: f32) -> usize {
    (width.round() as usize).clamp(*WAVEFORM_BUCKETS.start(), *WAVEFORM_BUCKETS.end())
}

impl SampleDisplay {
    /// A newly loaded sound of `total_secs`, fully zoomed out.
    pub(crate) fn zoomed_out(total_secs: f32) -> Self {
        Self {
            visible_secs: total_secs.max(0.001),
            ..Self::default()
        }
    }

    /// The sound's edits changed: the next frame reads the edited trace again. The untouched
    /// one keeps its overview.
    pub(crate) fn sound_changed(&mut self) {
        (self.overviews[1], self.applied_view) = (None, None);
    }

    /// Draws the frame, the tempo grid and the traces (`empty_text` without a sound) in `size`,
    /// and the note strip and the scrollbar under it.
    pub(crate) fn draw(
        &mut self,
        ui: &mut egui::Ui,
        size: egui::Vec2,
        sound: Option<&DisplaySound>,
        (tempo_map, meter): (&crate::tempo_map::TempoMap, TimeSignature),
        empty_text: &str,
        scrollbar_salt: impl std::hash::Hash,
    ) -> WaveView {
        let total_secs = sound.map_or(0.0, |s| s.frames as f32 / s.rate);
        self.follow_width(size.x, total_secs);
        let picture = sound.and_then(|s| s.picture);
        if let Some(sound) = sound.filter(|_| picture.is_none()) {
            self.refresh_peaks(sound, bucket_count(size.x));
        }
        let (scroll, visible) = (&mut self.scroll_secs, &mut self.visible_secs);
        let view = WaveView::begin(ui, size.x, size.y, total_secs, scroll, visible);
        if let Some(picture) = picture {
            view.tempo_grid(ui, tempo_map, meter);
            picture(ui.painter(), &view);
        } else if self.raw_peaks.is_empty() {
            view.empty_text(ui, empty_text);
        } else {
            view.tempo_grid(ui, tempo_map, meter);
            // Plain light grey, not the plugin's accent: `inactive.fg_stroke`
            // is what the accent takeover repurposes for knob rings and pill
            // borders; `noninteractive.fg_stroke` is never touched by it.
            let trace = ui.visuals().widgets.noninteractive.fg_stroke.color;
            let dim = name_color::lighten_toward_white(ui.visuals().panel_fill, 0.2);
            let core = name_color::lighten_toward_white(trace, 0.35);
            waveform_peaks_ui(ui, view.rect, &self.raw_peaks, dim);
            waveform_peaks_ui(ui, view.rect, &self.edited_peaks, trace);
            waveform_rms_ui(ui, view.rect, &self.edited_peaks, &self.edited_rms, core);
        }
        // Both rows always reserved, so neither a sample nor its names change the panel's size.
        ui.add_space(NOTE_STRIP_HEIGHT);
        if let Some(sound) = sound {
            let under = egui::vec2(size.x, NOTE_STRIP_HEIGHT);
            let under = egui::Rect::from_min_size(view.rect.left_bottom(), under);
            paint_note_strip(ui.painter(), under, sound.strip, |secs| {
                view.rect.left() + view.visible_frac_of(secs as f32 / total_secs) * size.x
            });
        }
        let (scroll, visible) = (&mut self.scroll_secs, self.visible_secs);
        waveform_scrollbar(ui, size.x, scrollbar_salt, total_secs, visible, scroll);
        view
    }

    /// Keeps the seconds per point when the waveform's width changes, so a wider plot reveals
    /// more of the sample and a narrower one hides some; the view stays inside the sample. The
    /// one place a resize touches the view.
    fn follow_width(&mut self, width: f32, total: f32) {
        if let Some(before) = self.drawn_width.filter(|&w| w > 0.0 && w != width) {
            if total > 0.0 {
                self.visible_secs = (self.visible_secs * width / before).clamp(0.0, total);
                self.scroll_secs = self.scroll_secs.clamp(0.0, total - self.visible_secs);
            }
        }
        self.drawn_width = Some(width);
    }

    /// Recomputes the peaks over the visible range, `buckets` of them, when the sound, the view
    /// or the bucket count changed: from the overviews while they resolve a column, else from
    /// the visible frames.
    fn refresh_peaks(&mut self, sound: &DisplaySound, buckets: usize) {
        let view = (self.scroll_secs, self.visible_secs, buckets);
        if self.applied_view == Some(view) {
            return;
        }
        // Clamped to the sound's bounds so a stale view can't panic.
        let frame_at = |secs: f32, from: usize| {
            ((secs * sound.rate).round() as usize).clamp(from, sound.frames)
        };
        let start = frame_at(self.scroll_secs, 0);
        let end = frame_at(self.scroll_secs + self.visible_secs, start);
        let scan = |trace: usize, from: usize, frames: usize, buckets: usize| {
            compute_waveform_peaks_rms_with(frames, sound.channels, buckets, |ch, frame| {
                sound.read[trace](ch, frame + from as i64)
            })
        };
        let secs = |frames: usize| frames as f32 / sound.rate;
        let density = OVERVIEW_PAIRS_PER_SECOND as f32;
        // Half the density: from the frames until every column has a whole bucket, where a lane
        // lets two columns share one.
        let [raw, edited] = if too_coarse(secs(end - start), density / 2.0, buckets) {
            [0, 1].map(|trace| scan(trace, start, end - start, buckets))
        } else {
            let whole = (secs(sound.frames) * density).ceil() as usize;
            let per_frame = whole as f64 / sound.frames as f64;
            let step = (end - start) as f64 / buckets as f64;
            // In frames.
            let edges: Vec<f64> = (0..=buckets)
                .map(|i| start as f64 + i as f64 * step)
                .collect();
            [0, 1].map(|trace| {
                let (peaks, rms) = &*self.overviews[trace]
                    .get_or_insert_with(|| scan(trace, 0, sound.frames, whole));
                column_ranges(whole, per_frame, &edges)
                    .map(|range| {
                        let squares: f32 = rms[range.clone()].iter().map(|r| r * r).sum();
                        let level = (squares / range.len() as f32).sqrt();
                        let widen = |a: (f32, f32), b: &(f32, f32)| (a.0.min(b.0), a.1.max(b.1));
                        (peaks[range].iter().fold((0.0, 0.0), widen), level)
                    })
                    .unzip()
            })
        };
        self.raw_peaks = raw.0;
        (self.edited_peaks, self.edited_rms) = edited;
        self.applied_view = Some(view);
        #[cfg(test)]
        {
            self.peak_passes += 1;
        }
    }
}

/// The inverse of [`NormalizeMode::from_index`].
pub(crate) fn normalize_index(mode: Option<NormalizeMode>) -> i32 {
    mode.map_or(0, |mode| mode as i32 + 1)
}

/// The one width of [`sample_edit_controls`]' pills.
pub(crate) fn sample_edit_pill_width(ui: &egui::Ui) -> f32 {
    pill_width_for(ui, &["Normalize", "Swap L/R", "Remove DC"])
}

/// Normalize (its pill reading the mode while on), Swap L/R and Remove DC, in `ui`'s own
/// direction; the edits with the one a click changed.
pub(crate) fn sample_edit_controls(ui: &mut egui::Ui, edits: SampleEdits) -> Option<SampleEdits> {
    let mut next = edits;
    let width = sample_edit_pill_width(ui);
    normalize_pill(ui, &mut next, width);
    swap_stereo_pill(ui, &mut next, width);
    remove_dc_pill(ui, &mut next, width);
    (next != edits).then_some(next)
}

pub(crate) fn normalize_pill(ui: &mut egui::Ui, edits: &mut SampleEdits, width: f32) {
    let steps = CycleValues {
        off: 0,
        once: 1,
        twice: 2,
    };
    let size = egui::vec2(width, PILL_HEIGHT);
    let current = normalize_index(edits.normalize);
    let (pill, step) = cycle_pill(ui, current, ["Normalize", "Peak", "RMS"], steps, size);
    if let Some(step) = step {
        edits.normalize = NormalizeMode::from_index(step as i32);
    }
    pill.on_hover_text(text("sampler.normalize"));
}

pub(crate) fn swap_stereo_pill(ui: &mut egui::Ui, edits: &mut SampleEdits, width: f32) {
    let swap = button_pill(ui, "Swap L/R", edits.swap_stereo, width);
    edits.swap_stereo ^= swap.on_hover_text(text("sampler.swap_stereo")).clicked();
}

pub(crate) fn remove_dc_pill(ui: &mut egui::Ui, edits: &mut SampleEdits, width: f32) {
    let remove_dc = button_pill(ui, "Remove DC", edits.remove_dc_offset, width);
    edits.remove_dc_offset ^= remove_dc.on_hover_text(text("sampler.remove_dc")).clicked();
}
