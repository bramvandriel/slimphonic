use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use crate::InstrumentKind;

mod ab_button;
mod clip_selection_and_rename;
mod freeze_links_and_expanded_rows;
mod gui_frame_bench;
mod lane_clicks_and_fades;
pub(super) mod layers;
mod layout_drops_and_row_drag;
mod os_file_drop;
mod placements_and_menus;
mod reference_strip;
mod selection_on_mute_and_drop;

/// One track of every kind, each lane holding a clip of its own kind.
pub(super) fn populated_app() -> (SlimphonicApp, std::path::PathBuf) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    let midi_id = app.create_kept_midi_clip(Some(synth));
    app.create_midi_instance(synth, midi_id, 0.0);
    app.add_empty_instrument_track();
    let samples = app.add_track(InstrumentKind::Sample);
    // One file per call: tests run in parallel and each deletes its own.
    static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
    let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let path = temp_wav(&format!("central_panel_smoke_{n}"), 44100, 44100);
    app.create_sample_instance(samples, &path, 1.0);
    let recording = app.add_track(InstrumentKind::Recording);
    app.create_sample_instance(recording, &path, 2.0);
    let automation = app.add_automation_track();
    let clip_id = app.create_automation_clip(4.0);
    app.create_automation_instance(automation, clip_id, 0.0);
    app.add_track(InstrumentKind::Bus);
    (app, path)
}

pub(super) fn frame(app: &mut SlimphonicApp, ctx: &egui::Context, events: Vec<egui::Event>) {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        let ctx = &ui.ctx().clone();
        app.update_eraser(ctx);
        app.draw_central_panel(ui);
    });
}

pub(super) fn click(app: &mut SlimphonicApp, ctx: &egui::Context, pos: egui::Pos2) {
    let press = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos), press(true)]);
    frame(app, ctx, vec![press(false)]);
}

pub(super) fn key(key: egui::Key) -> Vec<egui::Event> {
    let event = |pressed| egui::Event::Key {
        key,
        physical_key: Some(key),
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    };
    vec![event(true), event(false)]
}

pub(super) fn placement_count(app: &SlimphonicApp) -> usize {
    app.tracks
        .iter()
        .map(|t| t.midi_instances.len() + t.sample_instances.len() + t.automation_instances.len())
        .sum()
}

/// Every placed clip's `(left x, right x, lane centre y)` on screen,
/// from the real layout, in track order.
pub(super) fn placement_spans(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
) -> Vec<(f32, f32, f32)> {
    let probe = layout_at(app, ctx, 1200.0);
    let view = view_of(app);
    let beats_per_bar = app.bar_beats();
    let mut spans = Vec::new();
    for (track, (_, lane)) in app.tracks.iter().zip(&probe.rows) {
        let midi = track.midi_instances.iter().map(|c| {
            let length = c.effective_length(&app.midi_library, beats_per_bar);
            (c.start_beat, length)
        });
        let samples = track.sample_instances.iter().map(|c| {
            (
                c.start_beat,
                c.length_beats(&app.sample_library, &app.played_map()),
            )
        });
        let automation = track
            .automation_instances
            .iter()
            .map(|c| (c.start_beat, c.effective_length(&app.automation_library)));
        for (start, length) in midi.chain(samples).chain(automation) {
            spans.push((
                view.beat_to_x(*lane, start),
                view.beat_to_x(*lane, start + length),
                lane.center().y,
            ));
        }
    }
    spans
}

/// Every placed clip's body centre on screen, in track order.
pub(super) fn placement_centres(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<egui::Pos2> {
    placement_spans(app, ctx)
        .into_iter()
        .map(|(left, right, y)| egui::pos2((left + right) / 2.0, y))
        .collect()
}

/// A point inside each end of every placed clip, in its edge-grab zone.
pub(super) fn placement_edge_points(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
) -> Vec<egui::Pos2> {
    placement_spans(app, ctx)
        .into_iter()
        .flat_map(|(left, right, y)| [egui::pos2(left + 1.5, y), egui::pos2(right - 1.5, y)])
        .collect()
}

/// Both panes' rows for every track, from one frame drawing both:
/// the Tracks pane's probe, and the Mixer's `(track id, rect)`s.
pub(super) fn both_panes(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
) -> (TracksLayoutProbe, Vec<(u64, egui::Rect)>) {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    // Twice: the first frame of a fresh context has no layout memory yet.
    for _ in 0..2 {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            // The app's order: the effects pane takes the floor before the Tracks pane does.
            app.draw_mixer(ui);
            app.draw_bottom_panel(ui);
            app.draw_central_panel(ui);
        });
    }
    let mixer = ctx
        .data(|d| {
            d.get_temp::<Vec<(u64, egui::Rect)>>(egui::Id::new(crate::ui::mixer::ROWS_PROBE_ID))
        })
        .expect("the Mixer was drawn");
    (TracksLayoutProbe::last(ctx), mixer)
}

/// Every piece of text one frame paints, in paint order, with where.
pub(super) fn painted_texts(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> Vec<(String, egui::Pos2)> {
    fn collect(shape: &egui::Shape, out: &mut Vec<(String, egui::Pos2)>) {
        match shape {
            egui::Shape::Text(text) => out.push((text.galley.text().to_string(), text.pos)),
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| collect(s, out)),
            _ => {}
        }
    }
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(ctx, input, |ui| {
        app.draw_central_panel(ui);
    });
    let mut texts = Vec::new();
    for clipped in &output.shapes {
        collect(&clipped.shape, &mut texts);
    }
    texts
}

/// One frame with Ctrl held and D pressed (egui reads `modifiers` from the
/// frame's input, not from the key event).
pub(super) fn frame_ctrl_d(app: &mut SlimphonicApp, ctx: &egui::Context) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        modifiers: egui::Modifiers::COMMAND,
        events: ctrl_d(),
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        app.draw_central_panel(ui);
    });
}

pub(super) fn ctrl_d() -> Vec<egui::Event> {
    let event = |pressed| egui::Event::Key {
        key: egui::Key::D,
        physical_key: Some(egui::Key::D),
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::COMMAND,
    };
    vec![event(true), event(false)]
}

/// Draws the pane at `width` and returns its measured layout.
pub(super) fn layout_at(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    width: f32,
) -> TracksLayoutProbe {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(width, 700.0));
    // Twice: the first frame of a fresh context has no layout memory yet.
    for _ in 0..2 {
        let input = egui::RawInput {
            screen_rect: Some(screen),
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            app.draw_central_panel(ui);
        });
    }
    TracksLayoutProbe::last(ctx)
}

pub(super) fn view_of(app: &SlimphonicApp) -> TimelineView {
    TimelineView::new(
        app.tracks_view.tracks_visible_bars,
        app.tracks_view.tracks_scroll_beats,
        app.bar_beats(),
    )
}

/// `n` Bus tracks, laid out, nothing selected.
pub(super) fn buses(n: usize) -> (SlimphonicApp, egui::Context, TracksLayoutProbe) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    for _ in 0..n {
        app.add_track(InstrumentKind::Bus);
    }
    app.selection = crate::Selection::None;
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    (app, ctx, probe)
}

/// A press and release of `button` at `pos` with `modifiers` held, set
/// on the frame's own input as `ui.input` reads them.
pub(super) fn click_with(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    pos: egui::Pos2,
    button: egui::PointerButton,
    modifiers: egui::Modifiers,
) {
    let run = |app: &mut SlimphonicApp, events| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            modifiers,
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            app.draw_central_panel(ui);
        });
    };
    let event = |pressed| egui::Event::PointerButton {
        pos,
        button,
        pressed,
        modifiers,
    };
    run(app, vec![egui::Event::PointerMoved(pos), event(true)]);
    run(app, vec![event(false)]);
    run(app, Vec::new());
}

/// The middle of row `i`'s name button.
/// egui's default horizontal item spacing, between a row's columns.
pub(super) const ITEM_SPACING: f32 = 8.0;

/// The middle of row `i`'s name button.
pub(super) fn name_pos(probe: &TracksLayoutProbe, i: usize) -> egui::Pos2 {
    let row = probe.rows[i].0;
    let left = HEADER_GUTTER_WIDTH + INPUT_KNOB_COL_WIDTH + 2.0 * ITEM_SPACING;
    egui::pos2(row.left() + left + NAME_COL_WIDTH / 2.0, row.center().y)
}

pub(super) fn selected_rows(app: &SlimphonicApp) -> Vec<usize> {
    (0..app.tracks.len())
        .filter(|&i| app.selection.contains(app.tracks[i].id))
        .collect()
}

/// One frame at `time` seconds, so a held press can outlast the
/// long-press-to-rename delay.
pub(super) fn frame_at(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    time: f64,
    events: Vec<egui::Event>,
) {
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(1200.0, 700.0),
        )),
        time: Some(time),
        events,
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        app.draw_central_panel(ui);
    });
}

/// A primary-button drag from `start` to `end`, a few pixels a frame so
/// egui registers it, over `seconds` of input time.
pub(super) fn drag(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    start: egui::Pos2,
    end: egui::Pos2,
    seconds: f64,
) {
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let t0 = 100.0;
    frame_at(
        app,
        ctx,
        t0,
        vec![egui::Event::PointerMoved(start), button(start, true)],
    );
    const STEPS: usize = 20;
    for step in 1..=STEPS {
        let f = step as f32 / STEPS as f32;
        let time = t0 + seconds * f as f64;
        let pos = start + (end - start) * f;
        frame_at(app, ctx, time, vec![egui::Event::PointerMoved(pos)]);
    }
    frame_at(app, ctx, t0 + seconds + 0.01, vec![button(end, false)]);
    frame_at(app, ctx, t0 + seconds + 0.02, Vec::new());
}

/// `n` empty Instrument tracks (an empty lane each), laid out, nothing
/// selected.
pub(super) fn empty_instruments(n: usize) -> (SlimphonicApp, egui::Context, TracksLayoutProbe) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    for _ in 0..n {
        app.add_empty_instrument_track();
    }
    app.selection = crate::Selection::None;
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    (app, ctx, probe)
}

/// Where the empty lane of row `i` can be clicked: right of any clip.
pub(super) fn empty_lane_pos(probe: &TracksLayoutProbe, i: usize) -> egui::Pos2 {
    let lane = probe.rows[i].1;
    egui::pos2(lane.right() - 40.0, lane.center().y)
}

/// Every shape of `shapes`, nested `Vec`s flattened.
pub(super) fn flat_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Shape> {
    fn walk(shape: &egui::Shape, out: &mut Vec<egui::Shape>) {
        match shape {
            egui::Shape::Vec(shapes) => shapes.iter().for_each(|s| walk(s, out)),
            other => out.push(other.clone()),
        }
    }
    let mut out = Vec::new();
    shapes.iter().for_each(|s| walk(&s.shape, &mut out));
    out
}

/// A Ctrl+click on each of `spots`' placements after a plain click on
/// the first: the selection, as the ids it holds.
pub(super) fn select_placements(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    spots: &[egui::Pos2],
    mods: egui::Modifiers,
) {
    click(app, ctx, spots[0]);
    for pos in &spots[1..] {
        click_with(app, ctx, *pos, egui::PointerButton::Primary, mods);
    }
}

/// A primary drag from `start` to `end` with `mods` held throughout; returns the shapes the
/// last frame before the release painted.
pub(super) fn drag_with(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    start: egui::Pos2,
    end: egui::Pos2,
    mods: egui::Modifiers,
) -> Vec<egui::Shape> {
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: mods,
    };
    let run = |app: &mut SlimphonicApp, time: f64, events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1200.0, 700.0),
            )),
            time: Some(time),
            modifiers: mods,
            events,
            ..Default::default()
        };
        let output = crate::headless_frame::run_frame(ctx, input, |ui| {
            app.draw_central_panel(ui);
        });
        flat_shapes(&output.shapes)
    };
    let t0 = ctx.input(|i| i.time) + 1.0;
    run(
        app,
        t0,
        vec![egui::Event::PointerMoved(start), button(start, true)],
    );
    let mut moving = Vec::new();
    for step in 1..=20 {
        let pos = start + (end - start) * (step as f32 / 20.0);
        moving = run(
            app,
            t0 + step as f64 * 0.05,
            vec![egui::Event::PointerMoved(pos)],
        );
    }
    run(app, t0 + 1.1, vec![button(end, false)]);
    run(app, t0 + 1.2, Vec::new());
    moving
}

/// A point on row `row`'s lane at `beat`.
pub(super) fn lane_point(
    view: &TimelineView,
    probe: &TracksLayoutProbe,
    row: usize,
    beat: f32,
) -> egui::Pos2 {
    let lane = probe.rows[row].1;
    egui::pos2(view.beat_to_x(lane, beat), lane.center().y)
}

/// A clip with a note, placed at beat 0 on track `idx`, its piano roll
/// closed and nothing loaded on the cursor.
pub(super) fn place_closed_clip(app: &mut SlimphonicApp, idx: usize) -> u64 {
    let clip = app.create_midi_clip(Some(idx));
    let entry = app.midi_library.iter_mut().find(|c| c.id == clip).unwrap();
    entry.show_piano_roll = false;
    entry.discard_if_closed_empty = false;
    app.create_midi_instance(idx, clip, 0.0);
    app.loaded_clip = None;
    clip
}

/// Three empty Instrument tracks with one 2-beat clip placed at each
/// `(track, start)`; the clips are returned as selection entries,
/// unselected, with a clip on the cursor.
pub(super) fn clips_on_three_tracks(
    placements: &[(usize, f32)],
) -> (
    SlimphonicApp,
    egui::Context,
    Vec<crate::app_clips::SelectedClipInstance>,
) {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.grid_division = 4;
    for _ in 0..3 {
        app.add_empty_instrument_track();
    }
    let clip = place_closed_clip(&mut app, 0);
    app.tracks[0].midi_instances.clear();
    let mut sels = Vec::new();
    for &(row, start) in placements {
        app.create_midi_instance(row, clip, start);
        let track_id = app.tracks[row].id;
        let inst = app.tracks[row].midi_instances.last_mut().unwrap();
        inst.placement.length = crate::clip_placement::PlacementLength::Pinned(2.0);
        sels.push(crate::app_clips::SelectedClipInstance::on_track(
            track_id,
            ClipKind::Midi,
            inst.id,
        ));
    }
    app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(clip)));
    app.selection = crate::Selection::None;
    app.snap_enabled = true;
    (app, crate::fonts::context(), sels)
}

pub(super) fn midi_starts(app: &SlimphonicApp, row: usize) -> Vec<f32> {
    app.tracks[row]
        .midi_instances
        .iter()
        .map(|i| i.placement.start_beat)
        .collect()
}

/// Presses at the middle of the clip starting at `from` on `row` and
/// drops with the cursor at beat `to` on `to_row`.
pub(super) fn drag_clip(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    (row, from): (usize, f32),
    (to_row, to): (usize, f32),
    mods: egui::Modifiers,
) {
    let probe = layout_at(app, ctx, 1200.0);
    let view = view_of(app);
    let start = lane_point(&view, &probe, row, from + 1.0);
    let end = lane_point(&view, &probe, to_row, to);
    drag_with(app, ctx, start, end, mods);
}
