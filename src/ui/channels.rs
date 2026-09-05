//! The central panel: the channel list (knob/name/mute/lane rows) and its
//! ruler, the zoomable/scrollable timeline view those rows share with the
//! piano roll, drag/resize handling for placed MIDI instances, and the
//! piano-roll pop-out windows.

use eframe::egui;

use crate::ui::LeftTab;
use crate::{
    audio, first_instance_of, instance_notes, instrument_viewport_id, knob_ui, name_color, piano_roll, piano_roll_viewport_id, row_frame, row_prefix_spacer, snap_beat, theme,
    truncate_label, AnyPluginInfo, Channel, DragPayload, InstrumentKind, InstrumentSlot, MidiClipInstance, MinimalDawApp, KNOB_SIZE, MUTE_COL_WIDTH, NAME_COL_WIDTH, NAME_MAX_CHARS,
    ROW_HEIGHT, RULER_HEIGHT,
};

/// A horizontally zoomable/scrollable window onto a beat timeline: maps
/// beats to x pixels within a rect given how many beats are currently
/// visible and how far scrolled in. Shared by the channel lanes/ruler and
/// the piano roll so zoom and pan behave identically in both.
#[derive(Clone, Copy)]
pub(crate) struct TimelineView {
    visible_beats: f32,
    scroll_beats: f32,
}

impl TimelineView {
    pub(crate) fn new(visible_bars: f32, scroll_beats: f32, beats_per_bar: f32) -> Self {
        Self { visible_beats: (visible_bars * beats_per_bar).max(0.01), scroll_beats }
    }
    pub(crate) fn beat_to_x(&self, rect: egui::Rect, beat: f32) -> f32 {
        rect.left() + (beat - self.scroll_beats) / self.visible_beats * rect.width()
    }
    pub(crate) fn x_to_beat(&self, rect: egui::Rect, x: f32) -> f32 {
        (self.scroll_beats + (x - rect.left()) / rect.width().max(1.0) * self.visible_beats).max(0.0)
    }
    /// How many beats one pixel-width's worth of drag delta corresponds
    /// to, at the current zoom level.
    pub(crate) fn visible_beats(&self) -> f32 {
        self.visible_beats
    }
}

/// Applies a Ctrl+scroll zoom gesture to `(visible_bars, scroll_beats)` if
/// the pointer is hovering `area` — consuming the scroll delta so whatever
/// `ScrollArea` contains `area` doesn't also treat it as a vertical
/// scroll. Zooms around the beat currently under the pointer, so that beat
/// stays fixed on screen rather than the view recentering underneath you.
pub(crate) fn apply_timeline_zoom(
    ctx: &egui::Context,
    area: egui::Rect,
    total_bars: f32,
    beats_per_bar: f32,
    min_bars: f32,
    visible_bars: &mut f32,
    scroll_beats: &mut f32,
) {
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    if !area.contains(pos) || !ctx.input(|i| i.modifiers.ctrl) {
        return;
    }
    let scroll_y = ctx.input(|i| i.raw_scroll_delta.y);
    if scroll_y == 0.0 {
        return;
    }
    ctx.input_mut(|i| i.raw_scroll_delta.y = 0.0);

    let total_beats = total_bars * beats_per_bar;
    let old_visible_beats = (*visible_bars * beats_per_bar).max(0.01);
    let frac = ((pos.x - area.left()) / area.width().max(1.0)).clamp(0.0, 1.0);
    let anchor_beat = *scroll_beats + frac * old_visible_beats;

    let zoom_factor = (scroll_y * 0.003).exp();
    let new_visible_bars = (*visible_bars / zoom_factor).clamp(min_bars, total_bars);
    let new_visible_beats = new_visible_bars * beats_per_bar;
    *scroll_beats = (anchor_beat - frac * new_visible_beats).clamp(0.0, (total_beats - new_visible_beats).max(0.0));
    *visible_bars = new_visible_bars;
}

/// Middle-mouse-drag panning: while the pointer is over `area` and the
/// middle button is held, dragging scrolls the timeline horizontally —
/// the mouse becomes a "grab the timeline and pull" hand tool.
pub(crate) fn apply_timeline_pan(ctx: &egui::Context, area: egui::Rect, total_bars: f32, beats_per_bar: f32, visible_bars: f32, scroll_beats: &mut f32) {
    let Some(pos) = ctx.input(|i| i.pointer.hover_pos()) else { return };
    if !area.contains(pos) || !ctx.input(|i| i.pointer.button_down(egui::PointerButton::Middle)) {
        return;
    }
    ctx.set_cursor_icon(egui::CursorIcon::Grab);
    let delta_x = ctx.input(|i| i.pointer.delta().x);
    if delta_x == 0.0 {
        return;
    }
    let total_beats = total_bars * beats_per_bar;
    let visible_beats = (visible_bars * beats_per_bar).max(0.01);
    let delta_beats = -delta_x / area.width().max(1.0) * visible_beats;
    *scroll_beats = (*scroll_beats + delta_beats).clamp(0.0, (total_beats - visible_beats).max(0.0));
}

/// Cheap pseudo-random noise in 0..1 from a single float seed — the
/// classic "sine-hash" trick, good enough for a flicker, no RNG crate
/// needed.
fn flame_noise(seed: f32) -> f32 {
    let x = seed.sin() * 43758.5453;
    x - x.floor()
}

/// Muted, "muddy" ember color for one flame blob — dull brown-orange at
/// its hottest (`t` near 0) fading to a dark brown-red (`t` near 1).
/// Deliberately capped well short of full brightness/saturation so it
/// reads as smoldering embers, not a vivid campfire.
fn flame_color(t: f32) -> egui::Color32 {
    let t = t.clamp(0.0, 1.0);
    let hot = (200.0, 120.0, 45.0);
    let cool = (95.0, 40.0, 20.0);
    egui::Color32::from_rgb(
        (hot.0 + (cool.0 - hot.0) * t) as u8,
        (hot.1 + (cool.1 - hot.1) * t) as u8,
        (hot.2 + (cool.2 - hot.2) * t) as u8,
    )
}

/// A small 90s-demo-style fire glow behind the playhead: a few large,
/// soft-edged blobs stacked along its height. Neighboring blobs share a
/// small phase offset so they drift together rather than flickering
/// independently — bigger, muddier shapes that change slowly, rather
/// than a handful of small triangles sparkling on their own.
fn draw_fire(painter: &egui::Painter, rect: egui::Rect, x: f32, time: f64) {
    // Clipped to everything left of the line — an absolute guarantee (not
    // just careful geometry) that nothing ever renders to its right, so
    // the line itself stays perfectly crisp.
    let flame_rect = egui::Rect::from_min_max(rect.left_top(), egui::pos2(x, rect.bottom()));
    let painter = painter.with_clip_rect(flame_rect);

    const BLOBS: usize = 4;
    let blob_h = rect.height() / BLOBS as f32;
    let t = time as f32 * 0.17; // slow, coarse time evolution
    let max_width = (x - rect.left()).max(0.0);

    for i in 0..BLOBS {
        // A small phase offset between neighbors (1.3, not the ~11 a fully
        // independent sample would use) means adjacent blobs rise and
        // fall together — the visual "texture" of the fire is bigger.
        let seed = t + i as f32 * 1.3;
        let reach = flame_noise(seed);
        let width_n = flame_noise(seed * 0.9 + 4.0);
        let lean = flame_noise(seed * 0.7 + 9.0) * 4.0;

        let y0 = rect.top() + i as f32 * blob_h - blob_h * 0.2;
        let y1 = (y0 + blob_h * (1.3 + reach * 0.6)).min(rect.bottom());
        let width = (5.0 + width_n * 8.0).min(max_width);

        let color = flame_color(width_n);
        let alpha = (1.0 - i as f32 / BLOBS as f32 * 0.45) * 0.28;

        let blob_rect = egui::Rect::from_min_max(egui::pos2((x - width - lean).max(rect.left()), y0), egui::pos2(x, y1));
        painter.rect_filled(blob_rect, blob_h * 0.4, color.gamma_multiply(alpha));
    }
}

fn draw_playhead(painter: &egui::Painter, rect: egui::Rect, playhead_beats: f32, view: TimelineView, fire: bool, time: f64) {
    let x = view.beat_to_x(rect, playhead_beats);
    if fire {
        draw_fire(painter, rect, x, time);
    }
    painter.line_segment(
        [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
        egui::Stroke::new(2.0_f32, theme::palette().playhead),
    );
}

/// The ruler above the channel rows: bar numbers plus the playhead. Click
/// or drag to seek.
fn draw_ruler(ui: &mut egui::Ui, rect: egui::Rect, time_sig_num: u32, view: TimelineView, playhead_beats: f32, playing: bool, visuals: &egui::Visuals) -> Option<f32> {
    let response = ui.interact(rect, ui.id().with("ruler"), egui::Sense::click_and_drag());
    let mut seek_to = None;
    if response.clicked() || response.dragged() {
        if let Some(pos) = response.interact_pointer_pos() {
            seek_to = Some(view.x_to_beat(rect, pos.x));
        }
    }

    let painter = ui.painter().with_clip_rect(rect);
    let beats_per_bar = time_sig_num.max(1);
    painter.rect_filled(rect, 2.0, visuals.faint_bg_color);
    for bar in 0..=audio::TIMELINE_BARS {
        let beat = (bar * beats_per_bar) as f32;
        let x = view.beat_to_x(rect, beat);
        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(1.0_f32, visuals.text_color()));
        if bar < audio::TIMELINE_BARS {
            painter.text(
                egui::pos2(x + 3.0, rect.top() + 2.0),
                egui::Align2::LEFT_TOP,
                format!("{}", bar + 1),
                egui::FontId::proportional(10.0),
                visuals.text_color(),
            );
        }
    }
    let time = ui.input(|i| i.time);
    draw_playhead(&painter, rect, playhead_beats, view, playing, time);
    seek_to
}

/// Which instance (if any) on this lane a beat position falls within.
fn hit_test_midi_instance(instances: &[MidiClipInstance], beat: f32, midi_library: &[piano_roll::MidiClip], beats_per_bar: f32) -> Option<u64> {
    instances.iter().find(|c| beat >= c.start_beat && beat < c.start_beat + c.effective_length(midi_library, beats_per_bar)).map(|c| c.id)
}

/// What part of an instance the pointer landed on — decides whether a
/// drag moves the whole instance or trims one of its edges.
enum InstanceHit {
    Body(u64),
    LeftEdge(u64),
    RightEdge(u64),
}

/// Hit-tests `pos` against `instances`, including a small pixel tolerance
/// around each instance's edges so a resize drag is easy to grab —
/// mirrors the piano roll's own note-edge tolerance.
fn hit_test_instance_edges(instances: &[MidiClipInstance], view: TimelineView, rect: egui::Rect, pos: egui::Pos2, midi_library: &[piano_roll::MidiClip], beats_per_bar: f32) -> Option<InstanceHit> {
    const EDGE_PX: f32 = 6.0;
    // Edges first, checked directly in pixel space across every instance
    // — the exact right edge is precisely where "is `beat` inside
    // `[start, start+length)`" (a half-open range) says *no*, so gating
    // edge detection behind that containment check the way the body-hit
    // fallback below does would make the edge itself the one place a
    // resize drag could never actually start from.
    for inst in instances {
        let length = inst.effective_length(midi_library, beats_per_bar);
        let left_x = view.beat_to_x(rect, inst.start_beat);
        let right_x = view.beat_to_x(rect, inst.start_beat + length);
        if (pos.x - right_x).abs() <= EDGE_PX {
            return Some(InstanceHit::RightEdge(inst.id));
        }
        if (pos.x - left_x).abs() <= EDGE_PX {
            return Some(InstanceHit::LeftEdge(inst.id));
        }
    }
    let beat = view.x_to_beat(rect, pos.x);
    let inst = instances.iter().find(|c| beat >= c.start_beat && beat < c.start_beat + c.effective_length(midi_library, beats_per_bar))?;
    Some(InstanceHit::Body(inst.id))
}

#[derive(Clone, Copy, PartialEq)]
enum InstanceDragKind {
    ResizeLeft,
    ResizeRight,
}

/// Local (not `self.dragging`-based) drag state for trimming an
/// instance's edges, stored in `ui.memory()` keyed per-lane — a resize
/// never crosses channels, so unlike a body-drag move it doesn't need the
/// app-wide pick-up/ghost/drop-zone machinery, just live mutation of the
/// instance for the duration of the drag.
#[derive(Clone, Copy)]
struct InstanceDragState {
    instance_id: u64,
    kind: InstanceDragKind,
    orig_start_beat: f32,
    orig_trim_start: f32,
    orig_length: f32,
}

/// Pure resize math for trimming an instance's left edge — the offset
/// into the clip and the start move together (clamped so the offset
/// can't go negative and the window can't shrink below the grid's
/// minimum), while the end stays put. Returns the new
/// `(start_beat, trim_start, length)`. Extracted out of the drag
/// handler specifically so it's unit-testable without a live egui
/// context/pointer — see `resize_tests` below.
fn resize_left_result(state: &InstanceDragState, delta_beats: f32, grid_division: u32, snap_enabled: bool) -> (f32, f32, f32) {
    let min_len = 1.0 / grid_division.max(1) as f32;
    let raw_start = state.orig_start_beat + delta_beats;
    let snapped_start = snap_beat(raw_start, grid_division, snap_enabled).max(0.0);
    let applied_delta = (snapped_start - state.orig_start_beat).clamp(-state.orig_trim_start, state.orig_length - min_len);
    (state.orig_start_beat + applied_delta, state.orig_trim_start + applied_delta, state.orig_length - applied_delta)
}

/// Pure resize math for trimming/extending an instance's right edge.
/// `max_length` is `f32::MAX` for a looped clip (or one whose backing
/// clip wasn't found), otherwise the clip's own note-content length
/// minus the trim offset — computing that is the caller's job since it
/// needs the MIDI library lookup; this function only does the
/// beat/snap/clamp arithmetic. Returns the new `length`.
fn resize_right_result(state: &InstanceDragState, delta_beats: f32, grid_division: u32, snap_enabled: bool, max_length: f32) -> f32 {
    let min_len = 1.0 / grid_division.max(1) as f32;
    let raw_end = state.orig_start_beat + state.orig_length + delta_beats;
    let snapped_end = snap_beat(raw_end, grid_division, snap_enabled);
    (snapped_end - state.orig_start_beat).clamp(min_len, max_length)
}

/// A channel's name must be alphanumeric and at least 2 characters — the
/// auto-generated defaults (which use ". " and spaces) bypass this since
/// they're not user input, only a manual rename goes through it.
fn is_valid_channel_name(s: &str) -> bool {
    s.chars().count() >= 2 && s.chars().all(|c| c.is_alphanumeric())
}

/// The categorized instrument picker: today just one "Basic" category with
/// the two built-in modules. Shared between the add-channel slot's menu and
/// a channel's right-click "Change Instrument" submenu so both stay in
/// sync automatically as modules are added later.
fn instrument_picker_ui(ui: &mut egui::Ui, mut on_pick: impl FnMut(InstrumentKind)) {
    ui.set_min_width(140.0);
    ui.label(egui::RichText::new("Basic").weak());
    if ui.button("Sampler").clicked() {
        on_pick(InstrumentKind::Sampler);
        ui.close_menu();
    }
    if ui.button("Additive Synth").clicked() {
        on_pick(InstrumentKind::AdditiveSynth);
        ui.close_menu();
    }
    if ui.button(InstrumentKind::Bus.label()).clicked() {
        on_pick(InstrumentKind::Bus);
        ui.close_menu();
    }
}

/// The channel-name button's selected-highlight color, when it should
/// differ from the theme's default: the color of whichever library MIDI
/// clip appears most often among this channel's placed instances (ties
/// broken toward the instance encountered last) — so a channel playing
/// mostly one clip reads, at a glance, in that clip's own color. `None`
/// (falling back to the ordinary selection color) if the channel has no
/// MIDI instances at all.
pub(crate) fn channel_highlight_color(channel: &Channel, midi_library: &[piano_roll::MidiClip]) -> Option<egui::Color32> {
    let mut counts: Vec<(u64, usize)> = Vec::new();
    for inst in &channel.midi_instances {
        match counts.iter_mut().find(|(id, _)| *id == inst.midi_id) {
            Some(entry) => entry.1 += 1,
            None => counts.push((inst.midi_id, 1)),
        }
    }
    let (mode_id, _) = counts.into_iter().max_by_key(|&(_, count)| count)?;
    let name = &midi_library.iter().find(|c| c.id == mode_id)?.name;
    Some(name_color::color_for_name(name))
}

/// A channel row's timeline lane: a beat/bar grid with finer snap-grid
/// subdivisions, placed MIDI instances (colored and labeled by their
/// referenced library clip's name), and the playhead.
#[allow(clippy::too_many_arguments)]
fn draw_lane(
    painter: &egui::Painter,
    rect: egui::Rect,
    time_sig_num: u32,
    grid_division: u32,
    view: TimelineView,
    playhead_beats: f32,
    playing: bool,
    time: f64,
    midi_instances: &[MidiClipInstance],
    midi_library: &[piano_roll::MidiClip],
    visuals: &egui::Visuals,
) {
    let painter = painter.with_clip_rect(rect);
    let beats_per_bar = time_sig_num.max(1);
    painter.rect_filled(rect, 2.0, visuals.extreme_bg_color);
    let total_lines = audio::TIMELINE_BARS * beats_per_bar;

    // Fine snap-grid subdivisions, drawn first (and fainter) so the beat
    // and bar lines drawn on top of them stay the visually dominant ones.
    if grid_division > 1 {
        let sub_color = visuals.widgets.noninteractive.bg_stroke.color.gamma_multiply(0.5);
        for beat in 0..total_lines {
            for sub in 1..grid_division {
                let beat_frac = beat as f32 + sub as f32 / grid_division as f32;
                let x = view.beat_to_x(rect, beat_frac);
                painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(0.5_f32, sub_color));
            }
        }
    }

    for beat in 0..=total_lines {
        let x = view.beat_to_x(rect, beat as f32);
        let is_bar = beat % beats_per_bar == 0;
        let (width, color) = if is_bar {
            (1.0_f32, visuals.weak_text_color())
        } else {
            (0.5_f32, visuals.widgets.noninteractive.bg_stroke.color)
        };
        painter.line_segment([egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())], egui::Stroke::new(width, color));
    }

    for inst in midi_instances {
        let x0 = view.beat_to_x(rect, inst.start_beat);
        let x1 = view.beat_to_x(rect, inst.start_beat + inst.effective_length(midi_library, beats_per_bar as f32));
        if x1 <= rect.left() || x0 >= rect.right() {
            continue;
        }
        let source_clip = midi_library.iter().find(|c| c.id == inst.midi_id);
        let name = source_clip.map(|c| c.name.as_str()).unwrap_or("?");
        let fill = name_color::color_for_name(name);
        let clip_rect = egui::Rect::from_min_max(egui::pos2(x0, rect.top() + 2.0), egui::pos2(x1, rect.bottom() - 1.0));
        painter.rect_filled(clip_rect, 2.0, fill);
        // A looping clip stretched past one cycle: mark each repeat
        // boundary so it's visually obvious the block is a repeated
        // motif, not one long hand-drawn pattern.
        if let Some(clip) = source_clip {
            if clip.loop_point > 0.0 {
                let mut cycle_beat = inst.start_beat + clip.loop_point;
                while cycle_beat < inst.start_beat + inst.effective_length(midi_library, beats_per_bar as f32) {
                    let x = view.beat_to_x(rect, cycle_beat);
                    if x > x0 && x < x1 {
                        painter.line_segment(
                            [egui::pos2(x, clip_rect.top()), egui::pos2(x, clip_rect.bottom())],
                            egui::Stroke::new(1.0_f32, theme::palette().loop_point),
                        );
                    }
                    cycle_beat += clip.loop_point;
                }
            }
        }
        // A miniature piano-roll silhouette: every note actually playing
        // in this instance's window (already resolved to absolute song
        // beats, loop-tiling included, by the same `instance_notes` the
        // audio engine itself plays back), pitch mapped to *this clip's
        // own* lowest..highest range rather than the full MIDI range —
        // so the shape reads as "this melody's contour", not a speck near
        // the bottom of a 0..127 scale. Skipped on slivers too thin for
        // it to read as anything but noise.
        if clip_rect.width() > 10.0 {
            let notes = instance_notes(inst, midi_library, beats_per_bar as f32);
            if let (Some(min_note), Some(max_note)) = (notes.iter().map(|n| n.note).min(), notes.iter().map(|n| n.note).max()) {
                let note_span = (max_note as i32 - min_note as i32).max(1) as f32;
                let pad = 3.0_f32;
                let top = clip_rect.top() + pad;
                let bottom = clip_rect.bottom() - pad;
                let usable_height = (bottom - top).max(1.0);
                let note_color = egui::Color32::from_white_alpha(190);
                for note in &notes {
                    let nx0 = view.beat_to_x(rect, note.start_beat).max(clip_rect.left());
                    let nx1 = view.beat_to_x(rect, note.start_beat + note.length_beats).min(clip_rect.right());
                    if nx1 <= clip_rect.left() || nx0 >= clip_rect.right() {
                        continue;
                    }
                    let t = (note.note as i32 - min_note as i32) as f32 / note_span;
                    let y = bottom - t * usable_height;
                    let note_rect = egui::Rect::from_min_max(egui::pos2(nx0, y - 0.8), egui::pos2(nx1.max(nx0 + 1.0), y + 0.8));
                    painter.rect_filled(note_rect, 0.5, note_color);
                }
            }
        }

        if clip_rect.width() > 24.0 {
            painter.text(
                clip_rect.left_top() + egui::vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                name,
                egui::FontId::proportional(9.0),
                theme::palette().clip_text,
            );
        }
    }

    draw_playhead(&painter, rect, playhead_beats, view, playing, time);
}

impl MinimalDawApp {
    /// For every MIDI clip currently open in its own piano-roll window,
    /// works out which *other* clips play in parallel with it — per the
    /// user's own rule: find this clip's first instance scanning channels
    /// top to bottom, find every other clip's first instance the same
    /// way, and keep the ones whose time window actually overlaps this
    /// clip's — and how far in time those other clips' notes need to
    /// shift to land in this clip's own local-beat coordinates. See
    /// `piano_roll::GhostClip`.
    fn compute_ghost_clips(&self) -> std::collections::HashMap<u64, Vec<piano_roll::GhostClip>> {
        let beats_per_bar = self.time_sig_num.max(1) as f32;
        let mut result = std::collections::HashMap::new();
        for clip in &self.midi_library {
            if !clip.show_piano_roll {
                continue;
            }
            let Some(our) = first_instance_of(&self.channels, clip.id) else { continue };
            let our_anchor = our.start_beat - our.trim_start;
            let our_window = (our.start_beat, our.start_beat + our.effective_length(&self.midi_library, beats_per_bar));

            let mut ghosts = Vec::new();
            for other in &self.midi_library {
                if other.id == clip.id {
                    continue;
                }
                let Some(other_inst) = first_instance_of(&self.channels, other.id) else { continue };
                let other_window = (other_inst.start_beat, other_inst.start_beat + other_inst.effective_length(&self.midi_library, beats_per_bar));
                let overlaps = other_window.0 < our_window.1 && our_window.0 < other_window.1;
                if !overlaps {
                    continue;
                }
                let other_anchor = other_inst.start_beat - other_inst.trim_start;
                ghosts.push(piano_roll::GhostClip { notes: other.notes.clone(), transpose_beats: other_anchor - our_anchor });
            }
            if !ghosts.is_empty() {
                result.insert(clip.id, ghosts);
            }
        }
        result
    }

    /// Same pattern as `draw_instrument_windows`: every channel with
    /// `show_piano_roll` set gets its own OS window this frame. A clip
    /// isn't bound to any one channel any more, so its "active note"
    /// highlighting lights up a note if *any* channel currently placing
    /// an instance of this clip has that note sounding.
    pub(crate) fn draw_piano_roll_windows(&mut self, ctx: &egui::Context) {
        let time_sig_num = self.time_sig_num;
        let channels = &self.channels;
        let ghost_map = self.compute_ghost_clips();
        let mut space_toggled = false;
        for clip in self.midi_library.iter_mut() {
            if !clip.show_piano_roll {
                continue;
            }
            let midi_id = clip.id;
            let viewport_id = piano_roll_viewport_id(clip.id);
            let builder = egui::ViewportBuilder::default().with_title(format!("MIDI — {}", clip.name)).with_inner_size([700.0, 520.0]);

            let mut close_requested = false;
            let ghosts = ghost_map.get(&midi_id).cloned().unwrap_or_default();

            ctx.show_viewport_immediate(viewport_id, builder, |ctx, _class| {
                // Keep redrawing while open so notes lighting up from
                // live playback/MIDI input show up promptly.
                ctx.request_repaint();
                egui::CentralPanel::default().show(ctx, |ui| {
                    piano_roll::draw_panel(ui, clip, time_sig_num, &ghosts, |note| {
                        channels.iter().any(|c| c.midi_instances.iter().any(|inst| inst.midi_id == midi_id) && c.track.is_note_active(note))
                    });
                });
                if ctx.input(|i| i.viewport().close_requested()) {
                    close_requested = true;
                }
                // Its own OS window — the main window's own Space-bar
                // check never sees a key press that landed here.
                if !ctx.wants_keyboard_input() && ctx.input(|i| i.key_pressed(egui::Key::Space)) {
                    space_toggled = true;
                }
            });

            if close_requested {
                clip.show_piano_roll = false;
            }
        }
        if space_toggled {
            self.toggle_playback();
        }
    }

    /// The central panel: the channel list. Returns
    /// `(focus_instrument_viewport, focus_piano_roll_viewport)` — the
    /// caller sends the focus command after giving the relevant pop-out
    /// window a chance to exist this frame (see `update`).
    pub(crate) fn draw_central_panel(&mut self, ctx: &egui::Context) -> (Option<egui::ViewportId>, Option<egui::ViewportId>) {
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());
        let mut focus_viewport: Option<egui::ViewportId> = None;
        let mut focus_piano_roll_viewport: Option<egui::ViewportId> = None;

        egui::CentralPanel::default().show(ctx, |ui| {
            // Background click-catcher for the whole Channels box: placed
            // before anything else is drawn so every more specific widget
            // added afterward (the heading is a plain, non-interactive
            // label, but every row's knobs/name/mute/lane are real
            // widgets) naturally wins hit-testing at its own position,
            // leaving this to catch only genuinely empty space — the
            // heading, gaps between rows, any margin to the right of a
            // short channel list. Clicking there has no action of its own
            // defined, so it just surfaces the MIDI library tab — unlike
            // clicking empty lane space on a specific channel (below),
            // there's no channel/instrument at hand here to actually
            // place a new clip on, so it doesn't create one.
            let mut switch_to_midi_tab = false;
            let background_rect = ui.available_rect_before_wrap();
            if ui.interact(background_rect, ui.id().with("channels_background"), egui::Sense::click()).clicked() {
                switch_to_midi_tab = true;
            }

            ui.add_space(4.0);
            ui.strong("Channels");
            ui.separator();

            // Ctrl+scroll zooms the timeline (in/out around the beat under
            // the cursor), middle-drag pans it — both scoped to hovering
            // this panel so they don't fire while the mouse is elsewhere.
            let timeline_area = ui.available_rect_before_wrap();
            let beats_per_bar = self.time_sig_num as f32;
            apply_timeline_zoom(
                ctx,
                timeline_area,
                audio::TIMELINE_BARS as f32,
                beats_per_bar,
                0.5,
                &mut self.channels_visible_bars,
                &mut self.channels_scroll_beats,
            );
            apply_timeline_pan(ctx, timeline_area, audio::TIMELINE_BARS as f32, beats_per_bar, self.channels_visible_bars, &mut self.channels_scroll_beats);
            let total_beats_val = audio::TIMELINE_BARS as f32 * beats_per_bar;
            let visible_beats_val = self.channels_visible_bars * beats_per_bar;
            self.channels_scroll_beats = self.channels_scroll_beats.clamp(0.0, (total_beats_val - visible_beats_val).max(0.0));
            let view = TimelineView::new(self.channels_visible_bars, self.channels_scroll_beats, beats_per_bar);

            let mut seek_to = None;
            let mut drop_target: Option<(usize, egui::Rect)> = None;
            let mut new_channel_slot: Option<InstrumentKind> = None;
            let mut drop_on_add_slot = false;
            let mut open_and_focus: Option<usize> = None;
            let mut select_channel_idx: Option<usize> = None;
            let mut open_piano_roll_for: Option<u64> = None;
            let mut place_new_midi_at: Option<(usize, f32)> = None;
            let mut change_instrument_action: Option<(usize, InstrumentKind)> = None;
            let mut remove_channel_idx: Option<usize> = None;
            let beats_per_bar_val = self.time_sig_num.max(1) as f32;

            // The dragged instance's (or library clip's, if fresh from the
            // MIDI tab) own length, looked up once before the per-row loop
            // below (which mutably borrows `self.channels`) — needed so
            // every row can draw an accurate landing-position preview, not
            // just a generic highlight, while dragging.
            let dragging_clip_len: Option<f32> = match &self.dragging {
                Some(DragPayload::MidiInstance { source_channel_idx, instance_id }) => self
                    .channels
                    .get(*source_channel_idx)
                    .and_then(|c| c.midi_instances.iter().find(|inst| inst.id == *instance_id))
                    .map(|inst| inst.effective_length(&self.midi_library, beats_per_bar_val)),
                Some(DragPayload::MidiFromLibrary(midi_id)) => self.midi_library.iter().find(|c| c.id == *midi_id).map(|c| c.length_beats(beats_per_bar_val)),
                _ => None,
            };

            let scroll_output = egui::ScrollArea::vertical()
                .id_salt("channels_scroll")
                .show(ui, |ui| {
                    let visuals = ui.visuals().clone();
                    let time = ui.input(|i| i.time);

                    // Ruler: reserves the same knob/name/mute width as the
                    // rows below so its timeline starts at the same x.
                    row_frame(ui, RULER_HEIGHT, |ui| {
                        row_prefix_spacer(ui, RULER_HEIGHT);
                        let (ruler_rect, _) =
                            ui.allocate_exact_size(egui::vec2(ui.available_width(), RULER_HEIGHT), egui::Sense::hover());
                        seek_to = draw_ruler(ui, ruler_rect, self.time_sig_num, view, self.playhead_beats, self.playing, &visuals);
                    });

                    let selected = self.selected_channel;
                    for (i, channel) in self.channels.iter_mut().enumerate() {
                        row_frame(ui, ROW_HEIGHT, |ui| {
                            knob_ui(ui, egui::Id::new(("channel_vol", i)), &mut channel.input_volume, 0.0, 100.0, KNOB_SIZE);

                            if self.renaming_channel == Some(i) {
                                let response =
                                    ui.add_sized([NAME_COL_WIDTH, KNOB_SIZE], egui::TextEdit::singleline(&mut self.rename_buffer));
                                if self.rename_needs_focus {
                                    response.request_focus();
                                    self.rename_needs_focus = false;
                                }
                                let enter = ui.input(|inp| inp.key_pressed(egui::Key::Enter));
                                let escape = ui.input(|inp| inp.key_pressed(egui::Key::Escape));
                                if response.lost_focus() && enter {
                                    let candidate = self.rename_buffer.trim().to_string();
                                    if is_valid_channel_name(&candidate) {
                                        channel.name = candidate;
                                    }
                                    self.renaming_channel = None;
                                } else if escape || (response.lost_focus() && !enter) {
                                    self.renaming_channel = None;
                                }
                            } else {
                                let highlight = channel_highlight_color(channel, &self.midi_library);
                                let name_response = ui
                                    .scope(|ui| {
                                        if let Some(color) = highlight {
                                            ui.visuals_mut().selection.bg_fill = color;
                                            ui.visuals_mut().selection.stroke.color = theme::palette().clip_text;
                                        }
                                        ui.add_sized(
                                            [NAME_COL_WIDTH, KNOB_SIZE],
                                            egui::SelectableLabel::new(selected == Some(i), truncate_label(&channel.name, NAME_MAX_CHARS)),
                                        )
                                    })
                                    .inner;
                                if name_response.clicked() {
                                    open_and_focus = Some(i);
                                }
                                name_response.context_menu(|ui| {
                                    if ui.button("Rename").clicked() {
                                        self.renaming_channel = Some(i);
                                        self.rename_buffer = channel.name.clone();
                                        self.rename_needs_focus = true;
                                        ui.close_menu();
                                    }
                                    ui.menu_button("Change Instrument", |ui| {
                                        instrument_picker_ui(ui, |slot| change_instrument_action = Some((i, slot)));
                                    });
                                    if ui.button("Remove Instrument and Track").clicked() {
                                        remove_channel_idx = Some(i);
                                        ui.close_menu();
                                    }
                                });
                            }

                            if ui
                                .add_sized(
                                    [MUTE_COL_WIDTH, KNOB_SIZE],
                                    egui::Button::new("M").fill(if channel.muted {
                                        theme::palette().mute_active
                                    } else {
                                        ui.visuals().widgets.inactive.bg_fill
                                    }),
                                )
                                .clicked()
                            {
                                channel.muted = !channel.muted;
                            }

                            let lane_size = egui::vec2(ui.available_width(), ROW_HEIGHT - 8.0);
                            let (lane_rect, lane_response) = ui.allocate_exact_size(lane_size, egui::Sense::click_and_drag());
                            let resize_id = lane_response.id.with("instance_resize");

                            // Resize-arrow cursor whenever the pointer is
                            // near an instance's edge — while just
                            // hovering, or for the whole duration of an
                            // active resize drag — same convention as the
                            // piano roll's own note-edge cursor.
                            let resizing_now = lane_response.dragged() && ui.memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id)).flatten().is_some();
                            let near_edge = resizing_now
                                || lane_response
                                    .hover_pos()
                                    .map(|pos| matches!(hit_test_instance_edges(&channel.midi_instances, view, lane_rect, pos, &self.midi_library, beats_per_bar_val), Some(InstanceHit::LeftEdge(_)) | Some(InstanceHit::RightEdge(_))))
                                    .unwrap_or(false);
                            if near_edge {
                                ui.ctx().set_cursor_icon(egui::CursorIcon::ResizeHorizontal);
                            }

                            // Click an instance: open its clip's editor
                            // and select this channel (but *not* its own
                            // instrument editor — that's a separate,
                            // explicit action via the channel name).
                            // Click empty lane space on a channel that
                            // actually has an instrument loaded: start a
                            // brand-new MIDI clip, place it right there
                            // (at the clicked beat), and open its piano
                            // roll. An empty (no-instrument) channel has
                            // nothing to play a new clip with, so it just
                            // falls back to the same "no other action
                            // defined" rule as the Channels box's own
                            // background: surface the MIDI tab, don't
                            // create anything.
                            if lane_response.clicked() {
                                if let Some(pos) = lane_response.interact_pointer_pos() {
                                    let beat = view.x_to_beat(lane_rect, pos.x);
                                    match hit_test_midi_instance(&channel.midi_instances, beat, &self.midi_library, beats_per_bar_val) {
                                        Some(instance_id) => {
                                            if let Some(inst) = channel.midi_instances.iter().find(|c| c.id == instance_id) {
                                                open_piano_roll_for = Some(inst.midi_id);
                                            }
                                            select_channel_idx = Some(i);
                                        }
                                        None if !matches!(channel.slot, InstrumentSlot::Empty) => {
                                            place_new_midi_at = Some((i, beat));
                                            select_channel_idx = Some(i);
                                            switch_to_midi_tab = true;
                                        }
                                        None => {
                                            switch_to_midi_tab = true;
                                        }
                                    }
                                }
                            }
                            // Drag off an instance's body: pick it up for
                            // a cross-channel move (reuses the same
                            // `self.dragging` machinery as file/instrument
                            // drops). Drag off an edge: trim it in place —
                            // a purely local interaction (never crosses
                            // channels), so it's tracked in `ui.memory()`
                            // rather than `self.dragging`, and applied
                            // live every frame rather than only on drop.
                            if lane_response.drag_started() {
                                // Classify the drag from where the pointer
                                // was *pressed*, not `interact_pointer_pos()`
                                // — by the frame `drag_started()` fires, the
                                // pointer has already moved past egui's drag
                                // threshold, so `interact_pointer_pos()` can
                                // sit several pixels away from the actual
                                // press point. That was enough to push an
                                // edge grab outside `EDGE_PX`'s tolerance,
                                // silently falling through to a body hit
                                // (a move) instead of a resize. `press_origin`
                                // is also what the resize-delta math below
                                // already anchors to, so this keeps both
                                // ends of the drag consistent with the same
                                // reference point.
                                let hit = ui
                                    .input(|inp| inp.pointer.press_origin())
                                    .or_else(|| lane_response.interact_pointer_pos())
                                    .and_then(|pos| hit_test_instance_edges(&channel.midi_instances, view, lane_rect, pos, &self.midi_library, beats_per_bar_val));
                                let resize_state = match hit {
                                    Some(InstanceHit::Body(id)) => {
                                        self.dragging = Some(DragPayload::MidiInstance { source_channel_idx: i, instance_id: id });
                                        None
                                    }
                                    Some(InstanceHit::LeftEdge(id)) | Some(InstanceHit::RightEdge(id)) => channel.midi_instances.iter().find(|c| c.id == id).map(|inst| InstanceDragState {
                                        instance_id: id,
                                        kind: if matches!(hit, Some(InstanceHit::LeftEdge(_))) { InstanceDragKind::ResizeLeft } else { InstanceDragKind::ResizeRight },
                                        orig_start_beat: inst.start_beat,
                                        orig_trim_start: inst.trim_start,
                                        orig_length: inst.effective_length(&self.midi_library, beats_per_bar_val),
                                    }),
                                    None => None,
                                };
                                // Always write — `None` included — so a
                                // drag that starts on empty space (or on a
                                // body, which uses `self.dragging` instead)
                                // can never inherit stale resize state left
                                // behind by a previous resize on this same
                                // lane.
                                ui.memory_mut(|m| m.data.insert_temp(resize_id, resize_state));
                            }
                            if lane_response.dragged() {
                                if let Some(state) = ui.memory(|m| m.data.get_temp::<Option<InstanceDragState>>(resize_id)).flatten() {
                                    if let (Some(press), Some(cur)) = (ui.input(|inp| inp.pointer.press_origin()), ui.input(|inp| inp.pointer.interact_pos())) {
                                        let delta_beats = (cur.x - press.x) / lane_rect.width() * view.visible_beats();
                                        let min_len = 1.0 / self.grid_division.max(1) as f32;
                                        match state.kind {
                                            InstanceDragKind::ResizeLeft => {
                                                let (new_start, new_trim_start, new_length) = resize_left_result(&state, delta_beats, self.grid_division, self.snap_enabled);
                                                if let Some(inst) = channel.midi_instances.iter_mut().find(|c| c.id == state.instance_id) {
                                                    inst.start_beat = new_start;
                                                    inst.trim_start = new_trim_start;
                                                    // Trimming an edge is the explicit
                                                    // resize that pins the length —
                                                    // it stops auto-growing with the
                                                    // clip's own notes from here on.
                                                    inst.length = Some(new_length);
                                                }
                                            }
                                            InstanceDragKind::ResizeRight => {
                                                let midi_id = channel.midi_instances.iter().find(|c| c.id == state.instance_id).map(|inst| inst.midi_id);
                                                let clip = midi_id.and_then(|id| self.midi_library.iter().find(|c| c.id == id));
                                                // A clip with a loop point set can be
                                                // stretched arbitrarily far — the loop
                                                // repeats to fill whatever length the
                                                // user drags it to. Without one, it's
                                                // still capped at the clip's own note
                                                // content, same as before.
                                                let max_length = match clip {
                                                    Some(c) if c.loop_point > 0.0 => f32::MAX,
                                                    Some(c) => (c.length_beats(beats_per_bar_val) - state.orig_trim_start).max(min_len),
                                                    None => f32::MAX,
                                                };
                                                let new_length = resize_right_result(&state, delta_beats, self.grid_division, self.snap_enabled, max_length);
                                                if let Some(inst) = channel.midi_instances.iter_mut().find(|c| c.id == state.instance_id) {
                                                    // Pins the length (see the ResizeLeft
                                                    // arm above) — dragging the right edge,
                                                    // even to extend it, is an explicit
                                                    // choice that overrides auto-growth.
                                                    inst.length = Some(new_length);
                                                }
                                            }
                                        }
                                    }
                                }
                            }

                            draw_lane(
                                ui.painter(),
                                lane_rect,
                                self.time_sig_num,
                                self.grid_division,
                                view,
                                self.playhead_beats,
                                self.playing,
                                time,
                                &channel.midi_instances,
                                &self.midi_library,
                                &visuals,
                            );

                            if self.dragging.is_some() {
                                if let Some(pos) = pointer_pos {
                                    if lane_rect.contains(pos) {
                                        ui.painter().rect_stroke(lane_rect, 2.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                                        // A MIDI clip being dragged shows
                                        // exactly where it will land if
                                        // dropped here right now: snapped to
                                        // the grid and clamped to t=0, the
                                        // same computation `move_midi_clip`
                                        // will actually apply on release —
                                        // so the preview never lies.
                                        if let Some(len) = dragging_clip_len {
                                            let raw_beat = view.x_to_beat(lane_rect, pos.x);
                                            let snapped = snap_beat(raw_beat.max(0.0), self.grid_division, self.snap_enabled);
                                            let x0 = view.beat_to_x(lane_rect, snapped);
                                            let x1 = view.beat_to_x(lane_rect, snapped + len);
                                            let preview_rect =
                                                egui::Rect::from_min_max(egui::pos2(x0, lane_rect.top() + 2.0), egui::pos2(x1, lane_rect.bottom() - 1.0));
                                            let preview_painter = ui.painter().with_clip_rect(lane_rect);
                                            preview_painter.rect_filled(preview_rect, 2.0, theme::palette().midi_clip_fill.gamma_multiply(0.55));
                                            preview_painter.rect_stroke(preview_rect, 2.0, egui::Stroke::new(1.5_f32, theme::palette().midi_clip_fill));
                                        }
                                        if pointer_released {
                                            drop_target = Some((i, lane_rect));
                                        }
                                    }
                                }
                            }
                        });

                        ui.separator();
                    }

                    // The "add channel" slot always sits right after the
                    // last channel, in the middle of where the next one
                    // will appear, laid out exactly like a real channel row
                    // (knob/name/mute columns, then a lane) so it reads as
                    // a preview of that shape rather than a generic button.
                    // The "+" sits specifically in the name column — where
                    // the new channel's instrument name will appear — to
                    // make clear what clicking it is for.
                    let add_rect = row_frame(ui, ROW_HEIGHT, |ui| {
                        ui.allocate_exact_size(egui::vec2(KNOB_SIZE, KNOB_SIZE), egui::Sense::hover());

                        ui.menu_button("+ Add", |ui| {
                            instrument_picker_ui(ui, |slot| new_channel_slot = Some(slot));
                        });

                        ui.allocate_exact_size(egui::vec2(MUTE_COL_WIDTH, KNOB_SIZE), egui::Sense::hover());

                        let lane_size = egui::vec2(ui.available_width(), ROW_HEIGHT - 8.0);
                        let (lane_rect, _) = ui.allocate_exact_size(lane_size, egui::Sense::hover());
                        ui.painter().rect_filled(lane_rect, 2.0, visuals.extreme_bg_color);
                    });
                    ui.painter().rect_stroke(add_rect.shrink(3.0), 4.0, egui::Stroke::new(1.0_f32, ui.visuals().weak_text_color()));

                    if self.dragging.is_some() {
                        if let Some(pos) = pointer_pos {
                            if add_rect.contains(pos) {
                                ui.painter().rect_stroke(add_rect.shrink(3.0), 4.0, egui::Stroke::new(2.0_f32, theme::palette().drag_drop_highlight));
                                if pointer_released {
                                    drop_on_add_slot = true;
                                }
                            }
                        }
                    }
                });
            self.channels_scroll_y = scroll_output.state.offset.y;

            if let Some(beats) = seek_to {
                self.playhead_beats = beats;
                if let Some(audio) = &self.audio {
                    audio.seek(beats);
                }
            }
            if let Some((idx, drop_lane_rect)) = drop_target {
                match self.dragging.take() {
                    Some(DragPayload::Wav(path)) => self.load_wav_as_sampler(idx, &path),
                    Some(DragPayload::Instrument(kind)) => self.change_instrument(idx, kind),
                    Some(DragPayload::MidiInstance { source_channel_idx, instance_id }) => {
                        let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x)).unwrap_or(0.0);
                        self.move_midi_instance(source_channel_idx, instance_id, idx, beat);
                    }
                    Some(DragPayload::MidiFromLibrary(midi_id)) => {
                        let beat = pointer_pos.map(|p| view.x_to_beat(drop_lane_rect, p.x)).unwrap_or(0.0);
                        self.create_midi_instance(idx, midi_id, beat);
                    }
                    // An instrument plugin drops onto a channel row just
                    // like the bundled Sampler/Additive Synth. An effect
                    // (LADSPA, or a non-instrument CLAP plugin) has no
                    // audio input so it can't become a channel's
                    // instrument — dropped here instead of on the bottom
                    // panel's own chain widget, it selects this channel
                    // (so its chain becomes visible) and appends straight
                    // onto the end of its chain, combining what would
                    // otherwise be a select-then-drag-again into one drag.
                    Some(DragPayload::Plugin(plugin)) => match &plugin {
                        AnyPluginInfo::Clap(info) if info.is_instrument => {
                            self.change_instrument_to_clap_plugin(idx, &info.path, &info.plugin_id, &info.name);
                        }
                        _ => {
                            self.select_channel(idx);
                            if let Some(track) = self.channels.get(idx).map(|c| c.track.clone()) {
                                self.add_effect_to_chain(&track.effects, &plugin);
                            }
                        }
                    },
                    // A routing connection only means anything dropped on
                    // a mixer dot (handled separately, after the mixer
                    // panel below) — dropped on a channel's timeline lane
                    // instead, it's just discarded.
                    Some(DragPayload::RouteConnection { .. }) => {}
                    None => {}
                }
            }
            if let Some(slot) = new_channel_slot {
                self.add_channel(slot);
            }
            if drop_on_add_slot {
                match self.dragging.take() {
                    Some(DragPayload::Wav(path)) => {
                        let idx = self.add_channel(InstrumentKind::Sampler);
                        self.load_wav_as_sampler(idx, &path);
                    }
                    Some(DragPayload::Instrument(kind)) => {
                        self.add_channel(kind);
                    }
                    // Dropping a MIDI instance or a fresh library clip on
                    // the add-slot isn't a supported move — there's no
                    // channel there yet to receive it, so it simply stays
                    // (or, for an instance, isn't removed from its source
                    // until `move_midi_instance` runs).
                    Some(DragPayload::MidiInstance { .. }) => {}
                    Some(DragPayload::MidiFromLibrary(_)) => {}
                    // An instrument plugin creates a brand-new channel,
                    // same as dragging Sampler/Additive Synth here; an
                    // effect plugin still has nowhere to go on this slot.
                    Some(DragPayload::Plugin(plugin)) => {
                        if let AnyPluginInfo::Clap(info) = &plugin {
                            if info.is_instrument {
                                self.add_channel_with_clap_plugin(&info.path, &info.plugin_id, &info.name);
                            }
                        }
                    }
                    Some(DragPayload::RouteConnection { .. }) => {}
                    None => {}
                }
            }
            if let Some((idx, slot)) = change_instrument_action {
                self.change_instrument(idx, slot);
            }
            if let Some(idx) = remove_channel_idx {
                self.remove_channel(idx);
            }
            if let Some(idx) = open_and_focus {
                self.select_channel(idx);
                for (j, c) in self.channels.iter_mut().enumerate() {
                    c.show_editor = j == idx && !matches!(c.slot, InstrumentSlot::Empty);
                }
                if let Some(c) = self.channels.get(idx) {
                    if !matches!(c.slot, InstrumentSlot::Empty) {
                        focus_viewport = Some(instrument_viewport_id(c.id));
                    }
                }
            }
            if let Some(idx) = select_channel_idx {
                self.select_channel(idx);
            }
            if let Some((idx, beat)) = place_new_midi_at {
                let new_id = self.create_midi_clip();
                self.create_midi_instance(idx, new_id, beat);
                open_piano_roll_for = Some(new_id);
            }
            if let Some(midi_id) = open_piano_roll_for {
                // Only one piano roll open at a time, same as the
                // instrument editors — close every other clip's.
                for c in &mut self.midi_library {
                    let is_target = c.id == midi_id;
                    c.show_piano_roll = is_target;
                    if is_target {
                        c.needs_scroll_reset = true;
                    }
                }
                focus_piano_roll_viewport = Some(piano_roll_viewport_id(midi_id));
            }
            if switch_to_midi_tab {
                self.left_tab = LeftTab::Midi;
            }
        });

        (focus_viewport, focus_piano_roll_viewport)
    }
}

/// Regression coverage for the channel-lane MIDI instance interactions
/// (position/grow/shrink via drag) — added alongside the bugs they
/// caught rather than after the fact, so this file is the record of
/// "what already broke once" as the app grows. New drag/resize bugs
/// should get a case here the same way; a case that would have caught a
/// real interaction bug (not just restated the implementation) is worth
/// more than one that merely mirrors the code.
#[cfg(test)]
mod midi_instance_drag_tests {
    use super::*;
    use crate::MidiClipInstance;

    fn test_view_and_rect() -> (TimelineView, egui::Rect) {
        // 100 beats visible across 1000px -> 1 beat == 10.0 px, scrolled
        // to 0 — makes expected pixel math trivial to check by hand in
        // each test below.
        (TimelineView::new(100.0, 0.0, 1.0), egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1000.0, 40.0)))
    }

    fn instance_at(id: u64, midi_id: u64, start_beat: f32, length: Option<f32>) -> MidiClipInstance {
        MidiClipInstance { id, midi_id, start_beat, trim_start: 0.0, length }
    }

    // --- hit_test_instance_edges: this exact tolerance/containment logic
    // is what silently broke resize-from-the-right-edge earlier this
    // session (an exclusive `beat < end` pre-filter made the precise
    // right edge unreachable) — pin its behavior at the boundaries.

    #[test]
    fn hit_test_finds_right_edge_exactly_at_the_boundary_pixel() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        // Instance spans beats [2, 6) -> pixels [20, 60).
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_instance_edges(&instances, view, rect, egui::pos2(60.0, 20.0), &midi_library, 4.0);
        assert!(matches!(hit, Some(InstanceHit::RightEdge(1))), "expected RightEdge exactly at the boundary pixel, got {:?}", hit.is_some());
    }

    #[test]
    fn hit_test_finds_left_edge_exactly_at_the_boundary_pixel() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_instance_edges(&instances, view, rect, egui::pos2(20.0, 20.0), &midi_library, 4.0);
        assert!(matches!(hit, Some(InstanceHit::LeftEdge(1))));
    }

    #[test]
    fn hit_test_finds_body_between_the_edges() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        let instances = vec![instance_at(1, 100, 2.0, Some(4.0))];
        let hit = hit_test_instance_edges(&instances, view, rect, egui::pos2(40.0, 20.0), &midi_library, 4.0);
        assert!(matches!(hit, Some(InstanceHit::Body(1))));
    }

    #[test]
    fn hit_test_finds_nothing_in_the_gap_between_instances() {
        let (view, rect) = test_view_and_rect();
        let midi_library = Vec::new();
        let instances = vec![instance_at(1, 100, 0.0, Some(2.0)), instance_at(2, 100, 5.0, Some(2.0))];
        // Gap is beats [2, 5) -> pixels [20, 50); well clear of both
        // instances' own edge tolerance.
        let hit = hit_test_instance_edges(&instances, view, rect, egui::pos2(35.0, 20.0), &midi_library, 4.0);
        assert!(hit.is_none());
    }

    // --- effective_length / auto-grow vs. pinned: the "grow while
    // adding notes, then stop growing the instant a user shortens it"
    // behavior the auto-grow bug fix implemented.

    #[test]
    fn unpinned_instance_tracks_the_clips_current_length() {
        let mut clip = piano_roll::MidiClip::new(100, "Test".to_string());
        let midi_library = vec![clip.clone()];
        let inst = instance_at(1, 100, 0.0, None);
        assert_eq!(inst.effective_length(&midi_library, 4.0), 4.0, "empty clip should report one bar");

        clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 0.0, length_beats: 9.0, velocity: 100 });
        let midi_library = vec![clip];
        assert_eq!(inst.effective_length(&midi_library, 4.0), 12.0, "an unpinned instance should grow to the clip's new content length");
    }

    #[test]
    fn pinned_instance_ignores_further_clip_growth() {
        let mut clip = piano_roll::MidiClip::new(100, "Test".to_string());
        clip.notes.push(piano_roll::MidiNote { id: 1, note: 60, start_beat: 0.0, length_beats: 2.0, velocity: 100 });
        let inst = instance_at(1, 100, 0.0, Some(3.0));
        let midi_library = vec![clip.clone()];
        assert_eq!(inst.effective_length(&midi_library, 4.0), 3.0, "a pinned instance should report exactly the pinned length");

        clip.notes.push(piano_roll::MidiNote { id: 2, note: 60, start_beat: 0.0, length_beats: 20.0, velocity: 100 });
        let midi_library = vec![clip];
        assert_eq!(inst.effective_length(&midi_library, 4.0), 3.0, "growing the clip's own content must not move a pinned instance's length");
    }

    // --- resize_left_result / resize_right_result: the pure arithmetic
    // behind dragging an instance's edges, extracted specifically so
    // this suite doesn't need a live egui pointer to exercise it.

    #[test]
    fn resize_right_extends_length_by_the_dragged_delta() {
        let state = InstanceDragState { instance_id: 1, kind: InstanceDragKind::ResizeRight, orig_start_beat: 2.0, orig_trim_start: 0.0, orig_length: 4.0 };
        let new_length = resize_right_result(&state, 3.0, 2, true, f32::MAX);
        assert_eq!(new_length, 7.0);
    }

    #[test]
    fn resize_right_extend_is_capped_at_max_length_without_a_loop() {
        let state = InstanceDragState { instance_id: 1, kind: InstanceDragKind::ResizeRight, orig_start_beat: 0.0, orig_trim_start: 0.0, orig_length: 4.0 };
        // Dragging far past what an un-looped clip's own content
        // supports must clamp, not silently do nothing (the earlier
        // "always moves instead of resizing" symptom looked exactly
        // like this from the outside).
        let new_length = resize_right_result(&state, 100.0, 2, true, 4.0);
        assert_eq!(new_length, 4.0);
    }

    #[test]
    fn resize_right_shrink_is_not_capped_by_max_length() {
        let state = InstanceDragState { instance_id: 1, kind: InstanceDragKind::ResizeRight, orig_start_beat: 0.0, orig_trim_start: 0.0, orig_length: 4.0 };
        let new_length = resize_right_result(&state, -2.0, 2, true, 4.0);
        assert_eq!(new_length, 2.0, "shrinking should always work regardless of the clip's own content cap");
    }

    #[test]
    fn resize_left_moves_start_and_trim_together_and_shrinks_length() {
        let state = InstanceDragState { instance_id: 1, kind: InstanceDragKind::ResizeLeft, orig_start_beat: 2.0, orig_trim_start: 0.0, orig_length: 4.0 };
        let (new_start, new_trim_start, new_length) = resize_left_result(&state, 1.0, 2, true);
        assert_eq!(new_start, 3.0);
        assert_eq!(new_trim_start, 1.0);
        assert_eq!(new_length, 3.0, "the end must stay put: length shrinks by exactly the start's delta");
    }

    #[test]
    fn resize_left_cannot_push_trim_start_negative() {
        let state = InstanceDragState { instance_id: 1, kind: InstanceDragKind::ResizeLeft, orig_start_beat: 2.0, orig_trim_start: 1.0, orig_length: 4.0 };
        // Dragging left far enough to ask for more of the clip than
        // exists before its own trim point must clamp at trim_start ==
        // 0 (reading before the clip's beat 0 isn't possible), not go
        // negative — start_beat is locked to the same delta, so it
        // floors at orig_start_beat - orig_trim_start, not all the way
        // to wherever the drag itself reached.
        let (new_start, new_trim_start, _) = resize_left_result(&state, -10.0, 2, true);
        assert_eq!(new_trim_start, 0.0);
        assert_eq!(new_start, 1.0);
    }
}
