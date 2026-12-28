//! A track's timeline lane: `draw_lane` and the clip, silhouette, crossfade, fade-curve and waveform drawing it uses.

use super::*;
use std::borrow::Cow;

/// The lowest and highest pitch among `notes`, if any.
pub(super) fn pitch_range(notes: impl Iterator<Item = u8> + Clone) -> Option<(u8, u8)> {
    Some((notes.clone().min()?, notes.max()?))
}

/// The pitch range a placed clip's silhouette maps over: the whole library
/// clip's notes (not the placed window), at least an octave tall, so a trim
/// or loop never moves a note's y and a few close notes stay in a band.
pub(super) fn library_silhouette_range(clip: &crate::midi_clip::MidiClip) -> Option<(u8, u8)> {
    let (min, max) = pitch_range(clip.notes.iter().map(|n| n.note))?;
    Some((min, max.max(min.saturating_add(12))))
}

/// The rectangles of a miniature piano-roll silhouette: pitch mapped over
/// `range` (min, max) so the contour reads, clipped to `clip_rect`.
/// `rect` is the lane rect the beats map onto. Shared by a placed clip and
/// a running take.
pub(super) fn note_silhouette_rects(
    view: TimelineView,
    rect: egui::Rect,
    clip_rect: egui::Rect,
    notes: &[crate::audio::PlacedMidiNote],
    range: (u8, u8),
) -> Vec<egui::Rect> {
    let (min_note, max_note) = range;
    let note_span = (max_note as i32 - min_note as i32).max(1) as f32;
    let pad = 3.0_f32;
    let top = clip_rect.top() + pad;
    let bottom = clip_rect.bottom() - pad;
    let usable_height = (bottom - top).max(1.0);
    let mut out = Vec::new();
    for note in notes {
        let nx0 = view.beat_to_x(rect, note.start_beat).max(clip_rect.left());
        let nx1 = view
            .beat_to_x(rect, note.start_beat + note.length_beats)
            .min(clip_rect.right());
        if nx1 <= clip_rect.left() || nx0 >= clip_rect.right() {
            continue;
        }
        let t = (note.note as i32 - min_note as i32) as f32 / note_span;
        let y = bottom - t * usable_height;
        out.push(egui::Rect::from_min_max(
            egui::pos2(nx0, y - 0.8),
            egui::pos2(nx1.max(nx0 + 1.0), y + 0.8),
        ));
    }
    out
}

pub(super) fn draw_note_silhouette(
    painter: &egui::Painter,
    view: TimelineView,
    rect: egui::Rect,
    clip_rect: egui::Rect,
    notes: &[crate::audio::PlacedMidiNote],
    range: (u8, u8),
) {
    let note_color = clip_content_color();
    for note_rect in note_silhouette_rects(view, rect, clip_rect, notes, range) {
        painter.rect_filled(note_rect, 0.5, note_color);
    }
}

/// The waveform of a clip whose full render is still coming, as a share of its colour.
const PROVISIONAL_WAVE_ALPHA: f32 = 0.45;

/// One placed MIDI clip: its box in `fill`, loop markers, silhouette and name. The Groovebox's
/// song pattern is drawn through the same function.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_midi_instance(
    painter: &egui::Painter,
    view: TimelineView,
    rect: egui::Rect,
    inst: &MidiClipInstance,
    midi_library: &[crate::midi_clip::MidiClip],
    bar_beats: f32,
    fill: egui::Color32,
    show_content: bool,
) {
    let x0 = view.beat_to_x(rect, inst.start_beat);
    let x1 = view.beat_to_x(
        rect,
        inst.start_beat + inst.effective_length(midi_library, bar_beats),
    );
    if x1 <= rect.left() || x0 >= rect.right() {
        return;
    }
    let source_clip = midi_library.iter().find(|c| c.id == inst.midi_id);
    let name = source_clip.map(|c| c.name.as_str()).unwrap_or("?");
    let label = if source_clip.is_some_and(|c| c.generator.is_some()) {
        format!("{} {name}", crate::ui::icons::GENERATED)
    } else {
        name.to_string()
    };
    let clip_rect = clip_box(rect, x0, x1);
    painter.rect_filled(clip_rect, theme::CLIP_RADIUS, fill);
    // The loop markers where this window actually reaches them
    // (`midi_clip::loop_marker_offsets`, the mapping playback uses),
    // so a left crop never moves them: the loop start darker, each
    // wrap back to it (a loop end) in full.
    if let Some(clip) = source_clip {
        let window_len = inst.effective_length(midi_library, bar_beats);
        let markers =
            crate::midi_clip::loop_marker_offsets(inst.trim_start, window_len, clip.loop_region());
        let loop_color = theme::palette().loop_point;
        let start_mark = markers
            .loop_start
            .map(|o| (o, crate::piano_roll::loop_start_color(loop_color)));
        let wrap_marks = markers.wraps.iter().map(|&o| (o, loop_color));
        for (offset, color) in start_mark.into_iter().chain(wrap_marks) {
            let x = view.beat_to_x(rect, inst.start_beat + offset);
            if x > x0 && x < x1 {
                painter.line_segment(
                    [
                        egui::pos2(x, clip_rect.top()),
                        egui::pos2(x, clip_rect.bottom()),
                    ],
                    egui::Stroke::new(1.0_f32, color),
                );
            }
        }
    }
    // A miniature piano-roll silhouette: the notes actually playing
    // in this window (loop-tiling included), pitch mapped to this
    // clip's whole range so the contour reads and trimming leaves each
    // note's y. Skipped on slivers.
    if show_content && clip_rect.width() > 10.0 {
        let range = source_clip.and_then(library_silhouette_range);
        if let Some(range) = range {
            let notes = instance_notes(inst, midi_library, bar_beats);
            draw_note_silhouette(painter, view, rect, clip_rect, &notes, range);
        }
    }

    if label_fits(clip_rect) {
        painter.text(
            clip_rect.left_top() + egui::vec2(3.0, LABEL_TOP),
            egui::Align2::LEFT_TOP,
            label,
            crate::fonts::small_font(),
            theme::palette().clip_name,
        );
    }
    if let Some(mark) = source_clip.and_then(|clip| performed_mark(clip_rect, clip)) {
        painter.text(
            mark.right_top(),
            egui::Align2::RIGHT_TOP,
            PERFORMED_MARK,
            crate::fonts::small_font(),
            theme::palette().clip_name,
        );
    }
}

/// A placement whose clip is not there: a greyed box at the placement's own length, labelled
/// with the resolver's reason for `clip` (`waiting`), never the clip's content.
pub(super) fn draw_waiting_stub(
    painter: &egui::Painter,
    view: TimelineView,
    rect: egui::Rect,
    span: (f32, f32),
    clip: (crate::ClipKind, u64),
    waiting: &[(crate::ClipKind, u64, String)],
) {
    let x0 = view.beat_to_x(rect, span.0);
    let x1 = view.beat_to_x(rect, span.0 + span.1);
    if x1 <= rect.left() || x0 >= rect.right() {
        return;
    }
    let clip_rect = clip_box(rect, x0, x1);
    let grey = theme::palette().clip_text;
    painter.rect_filled(clip_rect, theme::CLIP_RADIUS, grey.gamma_multiply(0.12));
    painter.rect_stroke(
        clip_rect,
        theme::CLIP_RADIUS,
        egui::Stroke::new(theme::BORDER_WIDTH, grey.gamma_multiply(0.4)),
        egui::StrokeKind::Inside,
    );
    if label_fits(clip_rect) {
        let label = (waiting.iter())
            .find(|(k, id, _)| (*k, *id) == clip)
            .map_or("waiting for clip", |(.., text)| text.as_str());
        painter.text(
            clip_rect.left_top() + egui::vec2(3.0, LABEL_TOP),
            egui::Align2::LEFT_TOP,
            label,
            crate::fonts::small_font(),
            grey.gamma_multiply(0.7),
        );
    }
}

/// `draw_waiting_stub` for each placement of an automation clip that is not in `library`.
pub(super) fn draw_waiting_automation(
    painter: &egui::Painter,
    view: TimelineView,
    rect: egui::Rect,
    instances: &[AutomationClipInstance],
    library: &[automation::AutomationLibraryClip],
    waiting: &[(crate::ClipKind, u64, String)],
) {
    for inst in instances
        .iter()
        .filter(|i| !library.iter().any(|c| c.id == i.clip_id))
    {
        let span = (inst.start_beat, inst.effective_length(library));
        let clip = (crate::ClipKind::Automation, inst.clip_id);
        draw_waiting_stub(painter, view, rect, span, clip, waiting);
    }
}

/// How far below the clip box's top its name and the performed mark are drawn.
const LABEL_TOP: f32 = 1.0;

/// The letter a performed clip wears.
pub(super) const PERFORMED_MARK: &str = "P";

/// Whether a MIDI clip's box is large enough for its name (and the performed mark).
fn label_fits(clip_rect: egui::Rect) -> bool {
    clip_rect.width() > 24.0 && clip_rect.height() > crate::fonts::SMALL_FONT_SIZE
}

/// Where a clip whose performance panel changes its notes wears its mark, a small "P" in the
/// name's font and colour on the name's line, at the box's top right: the box the letter is
/// drawn into, right-aligned. `None` for a clip that plays as written, and on a box too small
/// for its name.
pub(super) fn performed_mark(
    clip_rect: egui::Rect,
    clip: &crate::midi_clip::MidiClip,
) -> Option<egui::Rect> {
    const INSET: f32 = 2.0;
    // About the letter's advance in the small font.
    const GLYPH: egui::Vec2 = egui::vec2(6.0, crate::fonts::SMALL_FONT_SIZE);
    if clip.performance.is_neutral() || !label_fits(clip_rect) {
        return None;
    }
    let right_top = egui::pos2(clip_rect.right() - INSET, clip_rect.top() + LABEL_TOP);
    Some(egui::Rect::from_min_size(
        right_top - egui::vec2(GLYPH.x, 0.0),
        GLYPH,
    ))
}

/// What a lane shows of the song's ranges: the loop area and the sections in view.
#[derive(Clone, Copy)]
pub(crate) struct Overlays<'a> {
    pub loop_range: Option<(f32, f32)>,
    pub sections: &'a [SectionSpan],
}

/// The washes under the clips, the loop area's first: the range lives in the ruler, the lanes
/// only show where it is.
pub(crate) fn overlay_tints(
    rect: egui::Rect,
    view: TimelineView,
    overlays: Overlays,
) -> Vec<(egui::Rect, egui::Color32)> {
    let band = |start, end| {
        egui::Rect::from_x_y_ranges(
            view.beat_to_x(rect, start)..=view.beat_to_x(rect, end),
            rect.y_range(),
        )
    };
    let loop_tint = overlays
        .loop_range
        .map(|(start, end)| (band(start, end), theme::loop_range_colors().tint));
    let section_tints = overlays
        .sections
        .iter()
        .map(|s| (band(s.start, s.end), theme::section_tint(s.color)));
    loop_tint.into_iter().chain(section_tints).collect()
}

/// After the grid, before the clips, on a lane and on the tempo row.
pub(super) fn draw_timeline_overlays(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: TimelineView,
    overlays: Overlays,
) {
    for (band, color) in overlay_tints(rect, view, overlays) {
        painter.rect_filled(band, 0.0, color);
    }
}

/// A track row's timeline lane: beat/bar grid, placed MIDI, sample and
/// automation instances, and the playhead.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_lane(
    painter: &egui::Painter,
    // Where the clips are, and the whole lane: that and the note strip under it.
    rect: egui::Rect,
    lane: egui::Rect,
    note_names: note_strips::NoteNames,
    meter: TimeSignature,
    total_bars: u32,
    grid_division: u32,
    view: TimelineView,
    // The loop area and the sections in view.
    overlays: Overlays,
    playhead_beats: f32,
    playing: bool,
    midi_instances: &[MidiClipInstance],
    midi_library: &[crate::midi_clip::MidiClip],
    clips: &SampleClips,
    automation_instances: &[AutomationClipInstance],
    automation_library: &[automation::AutomationLibraryClip],
    // The selected row leaves its lane background transparent so the
    // row's own selection tint (painted behind the row) shows through
    // the grid; every other row's lane is solid. By selection only,
    // never by track kind.
    lane_background_transparent: bool,
    visuals: &egui::Visuals,
    // A frozen track's clips are locked: drawn in the inactive look.
    frozen: bool,
) {
    let lane_painter = painter.with_clip_rect(lane);
    let painter = painter.with_clip_rect(rect);
    let bar_beats = meter.bar_beats();
    if !lane_background_transparent {
        lane_painter.rect_filled(lane, theme::CLIP_RADIUS, visuals.extreme_bg_color);
    }
    draw_beat_grid(
        &lane_painter,
        lane,
        &view,
        total_bars,
        meter,
        grid_division,
        visuals,
    );
    draw_timeline_overlays(&lane_painter, lane, view, overlays);
    let draw_lines = |painter: &egui::Painter| {
        draw_section_lines(painter, lane, view, overlays.sections);
        draw_playhead(painter, lane, playhead_beats, view, playing);
    };
    if lane.bottom() > rect.bottom() {
        // The band has its lines now: the names' frames cover them.
        draw_lines(&painter.with_clip_rect(lane.with_min_y(rect.bottom())));
        let ground = visuals.extreme_bg_color;
        note_strips::draw_note_strips(&lane_painter, rect, lane, view, clips, note_names, ground);
    }

    for inst in midi_instances {
        if !midi_library.iter().any(|c| c.id == inst.midi_id) {
            let span = (
                inst.start_beat,
                inst.effective_length(midi_library, bar_beats),
            );
            let clip = (crate::ClipKind::Midi, inst.midi_id);
            draw_waiting_stub(&painter, view, rect, span, clip, clips.waiting);
            continue;
        }
        draw_midi_instance(
            &painter,
            view,
            rect,
            inst,
            midi_library,
            bar_beats,
            clips.track_bg_color,
            clips.show_content,
        );
    }

    draw_sample_clips(&painter, rect, view, clips);

    draw_waiting_automation(
        &painter,
        view,
        rect,
        automation_instances,
        automation_library,
        clips.waiting,
    );
    draw_automation_instances(
        &painter,
        view,
        rect,
        automation_instances,
        automation_library,
        clips.pointer_pos,
        clips.track_bg_color,
        clip_content_color(),
        clips.show_content,
        Some(clips.map),
    );

    if frozen {
        // The pane's own fill over the clips, the way a bypassed slot greys.
        let pane = crate::ui::widgets::inactive_look(visuals).pill;
        lane_painter.rect_filled(lane, theme::CLIP_RADIUS, pane.gamma_multiply(0.6));
    }

    // The selected placements: outlined in the piano roll's "selected"
    // colour, on top of whatever their own kind drew.
    for &(kind, id) in clips.selected {
        let selected_span = match kind {
            ClipKind::Midi => midi_instances.iter().find(|c| c.id == id).map(|c| {
                let len = c.effective_length(midi_library, bar_beats);
                (c.start_beat, len, None)
            }),
            // A silent clip is not on the lane, selected or not; it is on its row.
            // On the folded lane, a clip another covers wholly has nothing to outline: its strip
            // shows the selection.
            ClipKind::Sample => clips
                .instances
                .iter()
                .find(|c| c.id == id && (c.plays || clips.on_row))
                .map(|c| {
                    let region = lane_region(clips, c, view, rect);
                    (c, region.filter(|_| !clips.on_row))
                })
                .filter(|(_, region)| !region.as_ref().is_some_and(|r| r.is_empty()))
                .map(|(c, region)| {
                    let len = c.length_beats(clips.library, clips.map);
                    (c.start_beat, len, region)
                }),
            ClipKind::Automation => automation_instances
                .iter()
                .find(|c| c.id == id)
                .map(|c| (c.start_beat, c.effective_length(automation_library), None)),
        };
        if let Some((start, len, region)) = selected_span {
            let sel_rect = clip_box(
                rect,
                view.beat_to_x(rect, start),
                view.beat_to_x(rect, start + len),
            );
            let stroke = egui::Stroke::new(1.0_f32, theme::palette().selection_stroke);
            // A sample clip that meets another is outlined where it is seen.
            match region.filter(|region| !region.is_whole()) {
                Some(region) => outline_seen(&painter, &region, sel_rect, stroke),
                None => {
                    painter.rect_stroke(
                        sel_rect,
                        theme::CLIP_RADIUS,
                        stroke,
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }
    }

    draw_lines(&painter);
}

/// What a lane's sample clips are drawn from, read-only, as `draw_lane` and `draw_sample_clips` get it.
#[derive(Clone, Copy)]
pub(super) struct SampleClips<'a> {
    pub instances: &'a [SampleClipInstance],
    pub library: &'a [SampleLibraryClip],
    pub map: &'a crate::tempo_map::TempoMap,
    /// As `clip_mix::resolve_clips` decided them this frame (fades, what a clip above covers).
    pub resolved: &'a [crate::clip_mix::ResolvedClip],
    /// On a row, each silent clip resolved alone as if it played (`handled_clips`): its dark
    /// waveform at its own gain, its dark fade curves and its box cut by them.
    pub silent: &'a [crate::clip_mix::ResolvedClip],
    pub fade_handles: &'a fade_handles::FadeHandles,
    /// The placements selected on this lane, of every kind.
    pub selected: &'a [(ClipKind, u64)],
    /// The track's colour: a MIDI clip's fill, dimmed a sample clip's background.
    pub track_bg_color: egui::Color32,
    /// Whether the row is tall enough for clip content (`track_layout::shows_clip_content`).
    pub show_content: bool,
    /// What the clips play: one without its full render draws dimmed, one zoomed in past its
    /// overview from its render's frames, one with Normalize on at that level.
    pub audio: &'a crate::app_clip_audio::ClipAudio,
    pub mix_rate: u32,
    /// The placements waiting for a clip, with the resolver's reasons: drawn as stubs.
    pub waiting: &'a [(ClipKind, u64, String)],
    pub pointer_pos: Option<egui::Pos2>,
    /// `instances` are one layer row's clips, silent ones too: each is drawn dark, its box cut
    /// by its own fades, then lit where heard.
    pub on_row: bool,
}

/// A clip's colour where it is not heard, the same at every row height; and the note strip's.
pub(crate) fn dark(colour: egui::Color32) -> egui::Color32 {
    colour.gamma_multiply(0.35)
}

/// A lane's sample clips: boxes, waveforms, names, then their fade curves, then the fade
/// handles on top. `painter` is already clipped to `rect`.
pub(super) fn draw_sample_clips(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: TimelineView,
    clips: &SampleClips,
) {
    if clips.on_row {
        draw_sample_pass(painter, rect, view, clips, true);
    }
    draw_sample_pass(painter, rect, view, clips, false);
}

/// Where `inst` is seen on this lane; `None` is the whole box (what a plain row draws).
pub(super) fn lane_region(
    clips: &SampleClips,
    inst: &SampleClipInstance,
    view: TimelineView,
    rect: egui::Rect,
) -> Option<clip_shape::Region> {
    if !clips.show_content {
        return None;
    }
    let clip_rect = clip_shape::instance_box(inst, clips.library, clips.map, view, rect);
    clip_shape::region(clips.resolved, inst.id, view, rect, clip_rect)
}

/// `region` of a clip's box filled column by column, not into the gap along a curve, which
/// stays the lane's.
fn fill_columns(
    painter: &egui::Painter,
    region: &clip_shape::Region,
    clip_rect: egui::Rect,
    fill: egui::Color32,
) {
    let mut mesh = egui::Mesh::default();
    for (x, run) in region.runs() {
        for k in 0..run.len() {
            let left = x + k as f32;
            let right = (left + 1.0).min(clip_rect.right());
            let at = |x: f32| region.fill_at(left + 0.5, x);
            let (Some((tl, bl)), Some((tr, br))) = (at(left), at(right)) else {
                continue;
            };
            let (tl, tr) = (tl.min(bl), tr.min(br));
            let base = mesh.vertices.len() as u32;
            for (x, y) in [(left, tl), (right, tr), (right, br), (left, bl)] {
                mesh.colored_vertex(egui::pos2(x, y), fill);
            }
            mesh.add_triangle(base, base + 1, base + 2);
            mesh.add_triangle(base, base + 2, base + 3);
        }
    }
    painter.add(egui::Shape::mesh(mesh));
}

/// The selection of a clip seen in `region`: the box's borders where they are seen, its sides,
/// and a straight edge of a clip above. Along a curve the white fade line is the outline.
pub(super) fn outline_seen(
    painter: &egui::Painter,
    region: &clip_shape::Region,
    clip_rect: egui::Rect,
    stroke: egui::Stroke,
) {
    let (top, bottom) = (clip_rect.top(), clip_rect.bottom());
    let lane = painter.clip_rect();
    for (x, run) in region.runs() {
        // What the fill has of each column, at its middle: none under 1 px.
        let seen: Vec<(f32, f32)> = (0..run.len())
            .map(|k| x + k as f32 + 0.5)
            .map(|mid| {
                let fill = region.fill_at(mid, mid);
                fill.filter(|(t, f)| f - t >= 1.0)
                    .unwrap_or((f32::NAN, f32::NAN))
            })
            .collect();
        // Within half a pixel: the flat tail of a strongly bent fade is at the border.
        let shows = |&(t, f): &(f32, f32)| (t - top < 0.5, bottom - f < 0.5);
        let mut left = x;
        for part in seen.chunk_by(|a, b| shows(a) == shows(b)) {
            let right = (left + part.len() as f32).min(clip_rect.right());
            let (on_top, on_bottom) = shows(&part[0]);
            for (y, _) in [(top + 0.5, on_top), (bottom - 0.5, on_bottom)]
                .iter()
                .filter(|b| b.1)
            {
                painter.hline(left..=right, *y, stroke);
            }
            left = right;
        }
        let ends = [
            (x, clip_rect.left(), 0.5, seen[0]),
            (left, clip_rect.right(), -0.5, seen[seen.len() - 1]),
        ];
        for (end, own, inward, (t, f)) in ends {
            // The box's own side seen from its top (not one starting on a border fade), or
            // inside it and the lane a straight edge of a clip above: a run ending at full depth.
            let (from_top, to_bottom) = shows(&(t, f));
            let straight = to_bottom && end > lane.left() + 0.5 && end < lane.right() - 0.5;
            if ((end - own).abs() < 1.0 && from_top) || straight {
                painter.vline(end + inward, t..=f, stroke);
            }
        }
    }
}

/// One pass of `draw_sample_clips`: the clips as the lane draws them, or (`dark_pass`, a layer
/// row's first) every clip alone, plain and dark, cut by its own fades only.
fn draw_sample_pass(
    painter: &egui::Painter,
    rect: egui::Rect,
    view: TimelineView,
    clips: &SampleClips,
    dark_pass: bool,
) {
    let SampleClips {
        instances: sample_instances,
        library: sample_library,
        map,
        resolved: resolved_clips,
        silent,
        fade_handles,
        selected,
        track_bg_color,
        show_content,
        audio,
        mix_rate,
        waiting,
        pointer_pos,
        on_row,
    } = *clips;
    let tone = |colour: egui::Color32| if dark_pass { dark(colour) } else { colour };
    // Placed sample clips: a solid box in the track's colour (outlined only where a fade cuts
    // it away; the gap between two clips is `clip_shape`'s edges alone), the waveform in white.
    // The fade curves are drawn after all the clips: a clip drawn later would otherwise
    // paint its fill over the curves of one below.
    let mut curve_clips = Vec::new();
    // A row's lit pass leaves out what the resolver left out: `clip_shape::region` answers
    // `None` for those as for a clip heard whole.
    let drawn = |inst: &&SampleClipInstance| {
        dark_pass || (inst.plays && (!on_row || resolved_clips.iter().any(|r| r.id == inst.id)))
    };
    for inst in sample_instances.iter().filter(drawn) {
        let clip_rect = clip_shape::instance_box(inst, sample_library, map, view, rect);
        if clip_rect.right() <= rect.left() || clip_rect.left() >= rect.right() {
            continue;
        }
        let lib_clip = sample_library.iter().find(|c| c.id == inst.sample_id);
        if lib_clip.is_none() {
            let span = (inst.start_beat, inst.length_beats(sample_library, map));
            let clip = (crate::ClipKind::Sample, inst.sample_id);
            draw_waiting_stub(painter, view, rect, span, clip, waiting);
            continue;
        }
        let name = lib_clip.map(|c| c.name.as_str()).unwrap_or("?");
        let resolved_index = resolved_clips.iter().position(|r| r.id == inst.id);
        let lone = silent.iter().position(|r| r.id == inst.id);
        let resolved = resolved_index
            .map(|i| &resolved_clips[i])
            .or(lone.map(|j| &silent[j]));
        // The resolved list the clip's region and curves come from: the lane's, or in the dark
        // pass the clip's own record alone (nothing above it), so its fades cut into its box.
        let pick: Option<(Cow<[crate::clip_mix::ResolvedClip]>, usize)> = if dark_pass {
            resolved.cloned().map(|mut r| {
                r.above.clear();
                (Cow::Owned(vec![r]), 0)
            })
        } else {
            resolved_index.map(|i| (Cow::Borrowed(resolved_clips), i))
        };
        // Only where it is seen; `None` is the whole box (and what a plain row draws). A clip
        // another covers completely has an empty region and is not drawn (nor outlined).
        let region = (pick.as_ref().filter(|_| show_content))
            .and_then(|(all, _)| clip_shape::region(all, inst.id, view, rect, clip_rect));
        if region.as_ref().is_some_and(clip_shape::Region::is_empty) {
            continue;
        }
        // A fade with nothing below cuts into the clip: below its curve the solid box and the
        // white waveform, above it the lane shows and the waveform is the track's colour.
        let solid = region.as_ref().map(|r| r.split_at_cut(false));
        let bare = (region.as_ref().map(|r| r.split_at_cut(true))).filter(|r| !r.is_empty());
        let fill = tone(track_bg_color);
        match &solid {
            None => {
                painter.rect_filled(clip_rect, theme::CLIP_RADIUS, fill);
            }
            Some(region) => fill_columns(painter, region, clip_rect, fill),
        }
        // What a fade cuts away: see-through dark, under its waveform, and outlined so the
        // clip's box stays clear.
        if let (Some(region), Some(bare)) = (&region, &bare) {
            fill_columns(painter, bare, clip_rect, dark(fill));
            // Not where a clip above reaches in: the gap stays open up to the borders.
            let open =
                |x: f32| (region.inner_at(x)).is_some_and(|(_, floor)| floor >= clip_rect.bottom());
            for (x, run) in bare.runs() {
                let centres: Vec<f32> = (0..run.len()).map(|k| x + k as f32 + 0.5).collect();
                for part in centres.chunk_by(|&a, &b| open(a) == open(b)) {
                    if !open(part[0]) {
                        continue;
                    }
                    let xs = part[0] - 0.5..=part[part.len() - 1] + 0.5;
                    let span = egui::Rect::from_x_y_ranges(xs, clip_rect.y_range());
                    painter.with_clip_rect(span).rect_stroke(
                        clip_rect,
                        theme::CLIP_RADIUS,
                        egui::Stroke::new(1.0_f32, fill),
                        egui::StrokeKind::Inside,
                    );
                }
            }
        }

        // The portion of the overview this instance's trim window plays,
        // cropped at the sample's natural length so a stretch past the
        // content stays visibly bare. `None` until the background worker
        // (`waveform_overview.rs`) has an answer -- the clip still draws
        // its box and name meanwhile.
        if let Some(lib_clip) = lib_clip.filter(|_| show_content) {
            if let Some(overview) = &lib_clip.overview {
                if !overview.buckets.is_empty() && lib_clip.natural_length_secs > 0.0 {
                    // Clip beats are beats at the tempo of the clip's start; the map bends them.
                    let tempo_bpm = map.bpm_at(f64::from(inst.start_beat)) as f32;
                    let ratio = inst.played_ratio(lib_clip.tempo_bpm, map);
                    let natural_beats = lib_clip.natural_length_beats(ratio, tempo_bpm);
                    let content_end_beats = natural_beats
                        .min(inst.trim_start + inst.local_length_beats(sample_library, map));
                    if content_end_beats > inst.trim_start {
                        let dim = |c: egui::Color32| {
                            if audio.provisional.contains(&inst.id) {
                                c.gamma_multiply(PROVISIONAL_WAVE_ALPHA)
                            } else {
                                c
                            }
                        };
                        let wave_color = tone(dim(clip_content_color()));
                        // The overview is the original audio; a beat of the stretched clip
                        // shows less (or more) of it, so the drawn length is the resolved one.
                        let source_secs_per_beat =
                            stretch_grips::source_secs_per_beat(tempo_bpm, ratio);
                        let render = crate::decoded_audio::ClipAudioKey::of(inst, ratio);
                        let frames = audio.cache.get(&render, mix_rate).map(|buffer| ClipFrames {
                            buffer,
                            rate: mix_rate as f32,
                            song_secs_per_beat: crate::time::seconds_at_beat_f32(
                                1.0,
                                tempo_bpm.max(1.0),
                            ),
                        });
                        let bare_wave = bare.as_ref().map(|r| (Some(r), tone(dim(track_bg_color))));
                        for (region, color) in
                            [(solid.as_ref(), wave_color)].into_iter().chain(bare_wave)
                        {
                            draw_clip_waveform(
                                painter,
                                view,
                                map,
                                rect,
                                clip_rect,
                                inst.start_beat,
                                inst.trim_start,
                                inst.trim_start,
                                content_end_beats,
                                (inst.reversed && lib_clip.reversible()).then_some(natural_beats),
                                inst.edits.swap_stereo,
                                source_secs_per_beat,
                                &overview.buckets,
                                overview.buckets_per_second,
                                overview.channels,
                                color,
                                resolved.map_or(1.0, |r| r.gain) * audio.normalize_gain(inst),
                                1.0,
                                frames,
                                region,
                            );
                        }
                    }
                }
            }
        }

        // Where the name starts: the box's corner, or the first column the region is tall enough.
        let name_at = match &solid {
            None => {
                (clip_rect.width() > 24.0 && clip_rect.height() > 9.0).then(|| clip_rect.left_top())
            }
            Some(region) => region.name_at(9.0, 24.0),
        };
        // On a row each clip is named once: the dark pass leaves the name to the lit pass
        // wherever that one will draw it (at its region's first tall column).
        let lit_names = dark_pass
            && inst.plays
            && resolved_index.is_some()
            && clip_shape::region(resolved_clips, inst.id, view, rect, clip_rect)
                .is_none_or(|r| r.split_at_cut(false).name_at(9.0, 24.0).is_some());
        if let Some(at) = name_at.filter(|_| !lit_names) {
            painter.text(
                at + egui::vec2(3.0, 1.0),
                egui::Align2::LEFT_TOP,
                name,
                crate::fonts::small_font(),
                tone(theme::palette().clip_name),
            );
        }
        // The dark pass curves only a silent clip, alone: a heard one's are the lit pass's.
        if let Some((all, i)) = pick.filter(|_| !dark_pass || resolved_index.is_none()) {
            curve_clips.push((clip_rect, all, i, region));
        }
    }
    let colours = [track_bg_color, theme::palette().selection_stroke].map(tone);
    for (clip_rect, all, i, region) in curve_clips.iter().filter(|_| show_content) {
        draw_fade_curves(
            painter,
            view,
            rect,
            *clip_rect,
            (all.as_ref(), *i),
            region.as_ref(),
            (colours, selected, on_row),
        );
    }
    if dark_pass {
        return;
    }
    // The handles go over the curves.
    let dragged = fade_handles.active;
    let hovered = dragged.or_else(|| pointer_pos.and_then(|p| fade_handles.hit(p)));
    for handles in &fade_handles.clips {
        let gain_dragged = dragged.as_ref().and_then(super::fade_handles::hit_gain);
        handles.paint(painter, hovered.as_ref(), gain_dragged == Some(handles.id));
    }
}

/// The straight pieces a fade's curve is drawn with.
const FADE_STEPS: usize = 48;

/// The fade-in and fade-out curves of the clip `resolved[me]` as lines from its bottom edge
/// up to full level: in the track's colour, or white when its clip is selected. Over a clip
/// below it is two lines, one for each, with clear lane between. A clip seen only in a `region`
/// strokes only what no clip above covers.
pub(super) fn draw_fade_curves(
    painter: &egui::Painter,
    view: TimelineView,
    lane_rect: egui::Rect,
    clip_rect: egui::Rect,
    (all, me): (&[crate::clip_mix::ResolvedClip], usize),
    region: Option<&clip_shape::Region>,
    ([colour, white], selected, on_row): ([egui::Color32; 2], &[(ClipKind, u64)], bool),
) {
    let resolved = &all[me];
    let line = |fade: (f64, f64, f32, bool)| {
        let (from_beat, beats, tension, rising) = fade;
        if beats <= 0.0 {
            return;
        }
        let stroke = |o: &crate::clip_mix::ResolvedClip| {
            let lit = selected.contains(&(ClipKind::Sample, o.id));
            egui::Stroke::new(1.0_f32, if lit { white } else { colour })
        };
        let curve = crate::ui::widgets::envelope_polyline(FADE_STEPS, |t| {
            let gain = curve::clip_fade_shape(if rising { t } else { 1.0 - t }, tension);
            let beat = from_beat + beats * f64::from(t);
            egui::pos2(
                view.beat_to_x(lane_rect, beat as f32),
                clip_rect.bottom() - gain * clip_rect.height(),
            )
        });
        let seen = |p| region.is_none_or(|region| region.uncovered(p));
        // Per segment: `None` where covered, else the clip below it there, if any.
        let parts: Vec<_> = (curve.windows(2).enumerate())
            .map(|(k, w)| {
                let mid = from_beat + beats * (k as f64 + 0.5) / FADE_STEPS as f64;
                (seen(w[0]) && seen(w[1])).then(|| clip_shape::below_at(all, me, mid))
            })
            .collect();
        // The edges of a gap end where they leave the box: cut, never bent along its border.
        let boxed = egui::Rect::from_x_y_ranges(lane_rect.x_range(), clip_rect.y_range());
        let boxed = painter.with_clip_rect(boxed);
        let mut at = 0;
        for run in parts.chunk_by(|a, b| a == b) {
            let points = at..=at + run.len();
            at += run.len();
            let Some(below) = run[0] else { continue };
            // Over a clip below, each of the two strokes its own edge of the gap (`side` 1:
            // under the curve). With three clips that edge takes the middle clip's colour
            // (accepted).
            let lines = match below {
                Some(below) => vec![(1.0, resolved), (-1.0, &all[below])],
                None => vec![(0.0, resolved)],
            };
            // A layer row's box is this clip's alone: no edge for the other one.
            for &(side, o) in lines.iter().take(2 - usize::from(on_row)) {
                let line = if side == 0.0 {
                    curve[points.clone()].to_vec()
                } else {
                    let gap =
                        clip_shape::Gap::new(view, lane_rect, clip_rect.y_range(), fade, side);
                    let (from, to) = (curve[*points.start()].x, curve[*points.end()].x);
                    gap.line(from, to, lane_rect.x_range())
                };
                let painter = if side == 0.0 { painter } else { &boxed };
                painter.add(egui::Shape::line(line, stroke(o)));
            }
        }
    };
    clip_shape::fades(resolved).into_iter().for_each(line);
}

/// The audio a sample clip plays, for drawing it closer than its overview resolves: the
/// clip's render at the engine's rate (stretched as it plays, before the clip gain).
#[derive(Clone, Copy)]
pub(crate) struct ClipFrames<'a> {
    pub buffer: &'a crate::audio::AudioBuffer,
    pub rate: f32,
    /// Seconds per beat of the song: the render plays one frame per `1 / rate` of these.
    pub song_secs_per_beat: f32,
}

/// The bare strip above and below a clip's waveform in its box.
pub(super) const WAVEFORM_INSET: f32 = 2.0;

/// Where a placed clip's own beats lie in the song, for its waveform and its note names. Clip
/// beats are beats at the tempo of the clip's start; the lane draws their seconds through the
/// map, so a change under the clip bends them.
pub(super) struct ClipBeats<'a> {
    map: &'a crate::tempo_map::TempoMap,
    start_secs: f64,
    pub bpm: f64,
    trim_start: f32,
}

impl<'a> ClipBeats<'a> {
    pub fn new(map: &'a crate::tempo_map::TempoMap, start_beat: f32, trim_start: f32) -> Self {
        Self {
            map,
            start_secs: map.seconds_at(f64::from(start_beat)),
            bpm: map.bpm_at(f64::from(start_beat)),
            trim_start,
        }
    }

    pub fn song_beat(&self, clip_beat: f32) -> f32 {
        let beats = f64::from(clip_beat - self.trim_start);
        let secs = crate::time::seconds_at_beat(beats, self.bpm);
        self.map.beat_at(self.start_secs + secs) as f32
    }

    fn clip_beat(&self, song_beat: f64) -> f64 {
        let secs = self.map.seconds_at(song_beat) - self.start_secs;
        f64::from(self.trim_start) + crate::time::beat_at_seconds(secs, self.bpm)
    }
}

/// Draws a placed sample clip's waveform (a library overview, or a
/// growing take's own live buckets -- both share this) into `clip_rect`,
/// clipped to `lane_rect`'s own visible columns
/// (`plans/20260919.WaveformLodAndInlineAutomation.md` Part A). `start_
/// beat`/`trim_start` place the clip on the timeline the same way an
/// instance's own placement does; `content_start_beat`/`content_end_
/// beat` bound the clip-relative window actually being played (already
/// cropped at the sample's natural length, or the take's own length);
/// `source_secs_per_beat` is the caller's own beat-to-content-seconds ratio
/// -- a stored overview derives it from its own measured duration versus
/// the library clip's beats (tempo-independent once both are captured),
/// a live take derives it directly from the current tempo instead (see
/// each call site).
/// `mirrored_in`, given for a reversed clip, is the whole sample's length in clip beats: the
/// clip's beats then count from the sample's end, and its picture is the forward one mirrored.
/// `swapped` draws the overview's left channel as the right one and the other way round.
/// `frames`, when given, is drawn from instead once the overview is too coarse; it holds the
/// clip's edits already. `headroom` is the level (linear) at the box's edge: 1.0 on a lane.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_clip_waveform(
    painter: &egui::Painter,
    view: TimelineView,
    map: &crate::tempo_map::TempoMap,
    lane_rect: egui::Rect,
    clip_rect: egui::Rect,
    start_beat: f32,
    trim_start: f32,
    content_start_beat: f32,
    content_end_beat: f32,
    mirrored_in: Option<f32>,
    swapped: bool,
    source_secs_per_beat: f32,
    buckets: &[[f32; 4]],
    buckets_per_second: f32,
    channels: u8,
    color: egui::Color32,
    gain: f32,
    headroom: f32,
    frames: Option<ClipFrames<'_>>,
    region: Option<&clip_shape::Region>,
) {
    let vis_left = clip_rect.left().max(lane_rect.left());
    let vis_right = clip_rect.right().min(lane_rect.right());
    if vis_right <= vis_left || buckets.is_empty() {
        return;
    }
    let beats = ClipBeats::new(map, start_beat, trim_start);
    let local_beat_at = |x: f32| {
        let beat = beats.clip_beat(view.x_to_beat_f64(lane_rect, x));
        beat.clamp(f64::from(content_start_beat), f64::from(content_end_beat))
    };
    let clip_beat_at = |x: f32| local_beat_at(x) as f32;
    let first_beat = clip_beat_at(vis_left);
    let last_beat = clip_beat_at(vis_right);
    if last_beat <= first_beat {
        return;
    }
    // Only where the content plays: a box cropped past the sample's end stays bare
    // there, the waveform at its true playtime instead of spread over the box.
    let content_x = |beat: f32| view.beat_to_x(lane_rect, beats.song_beat(beat));
    let wave_rect = egui::Rect::from_min_max(
        egui::pos2(
            content_x(first_beat).max(vis_left),
            clip_rect.top() + WAVEFORM_INSET,
        ),
        egui::pos2(
            content_x(last_beat).min(vis_right),
            clip_rect.bottom() - WAVEFORM_INSET,
        ),
    );
    if wave_rect.width() < 1.0 {
        return;
    }
    let columns = wave_rect.width().round().max(1.0) as usize;
    let source_secs = (last_beat - first_beat) * source_secs_per_beat;
    let overview_too_coarse =
        crate::waveform_overview::too_coarse(source_secs, buckets_per_second, columns);
    // Zoomed in past the overview: the frames the clip plays, exact at any zoom (Bram,
    // 2026-10-30: edits at the 20 ms scale need the real waveform, not 4 ms blocks).
    // The columns' edges in clip beats, once, in f64: under a tempo change a pixel is not a
    // fixed span of the source.
    let edges: Vec<f64> = (0..=columns)
        .map(|col| local_beat_at(wave_rect.left() + col as f32))
        .collect();
    let scaled = |per_beat: f64| edges.iter().map(|b| b * per_beat).collect::<Vec<f64>>();
    let frames = frames.filter(|_| overview_too_coarse);
    let swap_overview = swapped && channels > 1 && frames.is_none();
    let mut cols = match (frames, mirrored_in) {
        (Some(f), _) => {
            // not song time: the edges are clip beats, and this scale turns a clip beat into
            // seconds and, times the buffer's rate, into frames
            let frame_scale = f64::from(f.song_secs_per_beat) * f64::from(f.rate);
            crate::waveform_overview::columns_from_frames(
                f.buffer.played(mirrored_in.is_some()),
                &scaled(frame_scale),
            )
        }
        // `columns_for` takes ascending edges only: the forward columns, turned round.
        (None, Some(whole)) => {
            let at = |b: &f64| (f64::from(whole) - b) * f64::from(source_secs_per_beat);
            let edges: Vec<f64> = edges.iter().rev().map(at).collect();
            let mut cols =
                crate::waveform_overview::columns_for(buckets, buckets_per_second, &edges);
            cols.reverse();
            cols
        }
        (None, None) => crate::waveform_overview::columns_for(
            buckets,
            buckets_per_second,
            &scaled(f64::from(source_secs_per_beat)),
        ),
    };
    if swap_overview {
        cols.iter_mut().for_each(|col| col.rotate_left(2));
    }
    paint_waveform_columns(
        painter,
        wave_rect,
        &cols,
        channels,
        color,
        gain,
        headroom,
        waveform_scale::signed,
        region,
    );
}

/// How far above its centre line a waveform `height` tall draws `value` (negative: below it),
/// the linear gain `headroom` landing on its edge and anything louder held there.
pub(super) fn waveform_reach(
    height: f32,
    value: f32,
    headroom: f32,
    law: impl Fn(f32) -> f32,
) -> f32 {
    (law(value) / law(headroom)).clamp(-1.0, 1.0) * (height * 0.5 - 1.0).max(0.0)
}

/// Paints one pixel column per entry of `cols` from `rect`'s left: stereo shares a centre
/// line, the left channel rectified upward in the upper half, the right channel rectified
/// downward in the lower half; mono is one envelope, full height. `gain` scales the peaks
/// first, then `law` (the app's waveform law, a parameter for the test seam) gives the height
/// (`waveform_reach`).
#[allow(clippy::too_many_arguments)]
pub(super) fn paint_waveform_columns(
    painter: &egui::Painter,
    rect: egui::Rect,
    cols: &[[f32; 4]],
    channels: u8,
    color: egui::Color32,
    gain: f32,
    headroom: f32,
    law: impl Fn(f32) -> f32,
    region: Option<&clip_shape::Region>,
) {
    // A bar of a clip seen only in part is cut to the y range seen at its column.
    let put = |bar: egui::Rect| {
        let Some(region) = region else {
            painter.rect_filled(bar, 0.0, color);
            return;
        };
        if let Some((top, floor)) = region.inner_at(bar.left()) {
            let (min_y, max_y) = (bar.top().max(top), bar.bottom().min(floor));
            if max_y > min_y {
                let cut = egui::Rect::from_x_y_ranges(bar.x_range(), min_y..=max_y);
                painter.rect_filled(cut, 0.0, color);
            }
        }
    };
    let mid_y = rect.center().y;
    let reach = |value: f32| waveform_reach(rect.height(), value * gain, headroom, &law);
    for (i, bucket) in cols.iter().enumerate() {
        let x0 = rect.left() + i as f32;
        let x1 = (x0 + 1.0).min(rect.right());
        if channels <= 1 {
            let (y_top, y_bot) = (mid_y - reach(bucket[1]), mid_y - reach(bucket[0]));
            put(egui::Rect::from_min_max(
                egui::pos2(x0, y_top.min(y_bot)),
                egui::pos2(x1, y_top.max(y_bot).max(y_top.min(y_bot) + 0.5)),
            ));
        } else {
            let y_up = mid_y - reach(bucket[1].max(bucket[0].abs()));
            let y_down = mid_y + reach(bucket[3].max(bucket[2].abs()));
            put(egui::Rect::from_min_max(
                egui::pos2(x0, y_up),
                egui::pos2(x1, mid_y),
            ));
            put(egui::Rect::from_min_max(
                egui::pos2(x0, mid_y),
                egui::pos2(x1, y_down),
            ));
        }
    }
}
