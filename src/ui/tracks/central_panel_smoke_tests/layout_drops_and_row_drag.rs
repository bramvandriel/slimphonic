use super::*;

/// Unscrolled, the separator's right edge is beat 0 of every lane and
/// of the ruler, at any pane width and zoom, and it spans the pane
/// from the ruler past the add-track row.
#[test]
fn the_separator_ends_exactly_at_beat_zero_of_every_lane() {
    let (mut app, path) = populated_app();
    for width in [800.0, 1200.0, 1920.0] {
        for visible_bars in [2.0, 8.0, 32.0] {
            app.tracks_view.tracks_visible_bars = visible_bars;
            app.tracks_view.tracks_scroll_beats = 0.0;
            let ctx = crate::fonts::context();
            let probe = layout_at(&mut app, &ctx, width);
            let view = view_of(&app);
            assert_eq!(probe.rows.len(), app.tracks.len());
            assert_eq!(probe.split_x, probe.split_x.round(), "on a pixel boundary");
            assert_eq!(probe.separator.right(), probe.split_x);
            assert_eq!(probe.separator.width(), TRACKS_SEPARATOR_WIDTH);
            assert_eq!(view.beat_to_x(probe.ruler, 0.0), probe.split_x);
            assert!(probe.separator.top() <= probe.ruler.top());
            assert!(probe.separator.bottom() > probe.add_slot.bottom());
            assert_eq!(
                probe.separator.bottom(),
                probe.footer.top(),
                "stops at the scrollbar strip"
            );
            for (row_rect, lane_rect) in &probe.rows {
                assert_eq!(view.beat_to_x(*lane_rect, 0.0), probe.split_x);
                assert!(row_rect.x_range().contains(probe.split_x));
                // The lane fills the row right of the split, so the
                // lane zone is exactly the old lane-rect hit test.
                assert_eq!(lane_rect.y_range(), row_rect.y_range());
                assert_eq!(lane_rect.right(), row_rect.right());
            }
        }
    }
    let _ = std::fs::remove_file(path);
}

/// Scrolled right, beat 0 leaves the view but the separator stays on
/// the lanes' left edge: it marks the header/lane boundary.
#[test]
fn scrolled_the_separator_stays_on_the_lane_edge() {
    let (mut app, path) = populated_app();
    app.tracks_view.tracks_visible_bars = 2.0;
    app.tracks_view.tracks_scroll_beats = 4.0;
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(
        app.tracks_view.tracks_scroll_beats, 4.0,
        "the scroll was not clamped away"
    );
    let view = view_of(&app);
    for (_, lane_rect) in &probe.rows {
        assert_eq!(lane_rect.left(), probe.split_x);
        assert!(view.beat_to_x(*lane_rect, 0.0) < probe.split_x);
        assert_eq!(view.beat_to_x(*lane_rect, 4.0), probe.split_x);
    }
    assert_eq!(probe.separator.right(), probe.split_x);
    let _ = std::fs::remove_file(path);
}

/// On the real layout, the lane side of each zone is the lane rect,
/// the header side the rest of the row, nothing between rows, and
/// below the tracks both sides reach from the add row's top down to
/// the footer.
#[test]
fn the_zones_match_the_row_and_lane_rects() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let mut sides = (0, 0);
    for y in (0..700).step_by(3) {
        for x in (0..1200).step_by(7) {
            let pos = egui::pos2(x as f32, y as f32);
            for (i, (row_rect, lane_rect)) in probe.rows.iter().enumerate() {
                let zone = tracks_drop_zone(
                    pos,
                    TracksRow::Track(i),
                    *row_rect,
                    probe.split_x,
                    view,
                    *lane_rect,
                );
                match zone {
                    Some(TracksDropZone::Lane { track_idx, beat }) => {
                        assert_eq!(track_idx, i);
                        assert!(lane_rect.contains(pos));
                        assert_eq!(beat, view.x_to_beat(*lane_rect, pos.x));
                        sides.1 += 1;
                    }
                    Some(TracksDropZone::Header { track_idx }) => {
                        assert_eq!(track_idx, i);
                        assert!(row_rect.contains(pos) && !lane_rect.contains(pos));
                        sides.0 += 1;
                    }
                    None => assert!(!row_rect.contains(pos)),
                    Some(other) => panic!("a track row gave {other:?}"),
                }
            }
            let below = tracks_drop_zone(
                pos,
                TracksRow::BelowTracks {
                    lanes_bottom: probe.footer.top(),
                },
                probe.add_slot,
                probe.split_x,
                view,
                probe.ruler,
            );
            // From the add row's left edge to the ruler's (the lanes')
            // right edge, split at the separator.
            let area = egui::Rect::from_x_y_ranges(
                probe.add_slot.left()..=probe.ruler.right(),
                probe.add_slot.top()..=probe.footer.top(),
            );
            assert_eq!(below.is_some(), area.contains(pos), "{pos:?}");
            match below {
                Some(TracksDropZone::EmptyHeaders) => assert!(pos.x < probe.split_x),
                Some(TracksDropZone::EmptyLanes { .. }) => assert!(pos.x >= probe.split_x),
                Some(other) => panic!("below the tracks gave {other:?}"),
                None => {}
            }
        }
    }
    assert!(sides.0 > 0 && sides.1 > 0, "both sides were hit: {sides:?}");
    let _ = std::fs::remove_file(path);
}

/// Releases `payload` at `pos` through the real Tracks pane.
pub(super) fn release_drag_at(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    payload: DragPayload,
    pos: egui::Pos2,
) {
    app.dragging = Some(payload);
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    frame(app, ctx, vec![egui::Event::PointerMoved(pos)]);
    frame(app, ctx, vec![button(true)]);
    frame(app, ctx, vec![button(false)]);
}

/// A `.mid` file released from the Browser on an Instrument lane lands
/// there; on a Samples lane (or any row taking no MIDI clips) it is
/// refused with a status-bar line and nothing changes.
#[test]
fn a_midi_file_drop_lands_on_an_instrument_lane_and_a_samples_lane_refuses_it() {
    let path = super::actions::drop_below_tracks_tests::temp_midi_file("lane_drop");
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let inst = app.add_empty_instrument_track();
    let sample = app.add_track(crate::InstrumentKind::Sample);
    app.selection = crate::Selection::None;
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let on_lane = |row: usize| probe.rows[row].1.center();

    let undo_depth = app.undo.undo_stack.len();
    release_drag_at(
        &mut app,
        &ctx,
        DragPayload::MidiFile(path.clone()),
        on_lane(sample),
    );
    let msg = app.status.text().unwrap_or_default().to_string();
    assert!(msg.contains("takes no MIDI clips"), "{msg}");
    assert!(app.midi_library.is_empty());
    assert_eq!(app.undo.undo_stack.len(), undo_depth);
    assert!(app.dragging.is_none());

    app.status.clear();
    release_drag_at(
        &mut app,
        &ctx,
        DragPayload::MidiFile(path.clone()),
        on_lane(inst),
    );
    assert_eq!(app.midi_library.len(), 1);
    assert_eq!(app.tracks[inst].midi_instances.len(), 1);
    assert_eq!(app.undo.undo_stack.len(), undo_depth + 1);
    assert_eq!(app.status.text(), None);
    std::fs::remove_file(&path).ok();
}

/// `release_drag_at`, with the ROOT window's content rect known (as on a real display)
/// and the instrument editor of `editor_track` open over `editor_rect`.
fn release_wav_with_editor(
    app: &mut SlimphonicApp,
    ctx: &egui::Context,
    path: std::path::PathBuf,
    pos: egui::Pos2,
    editor_track: usize,
    editor_rect: egui::Rect,
) {
    let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
    let viewport = |rect| egui::ViewportInfo {
        inner_rect: Some(rect),
        ..Default::default()
    };
    // What the editor's own viewport pass records each frame.
    let editor_id = app.tracks[editor_track].editor_viewport_id();
    ctx.memory_mut(|m| {
        m.data.insert_temp(
            egui::Id::new("editor_inner_rect").with(editor_id),
            editor_rect,
        )
    });
    app.tracks[editor_track].view.show_editor = true;
    app.dragging = Some(DragPayload::Wav(path));
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    for events in [
        vec![egui::Event::PointerMoved(pos)],
        vec![button(true)],
        vec![button(false)],
    ] {
        let mut viewports = egui::viewport::ViewportIdMap::default();
        viewports.insert(egui::ViewportId::ROOT, viewport(screen));
        let _ = crate::headless_frame::run_frame(
            ctx,
            egui::RawInput {
                viewports,
                screen_rect: Some(screen),
                events,
                ..Default::default()
            },
            |ui| {
                app.draw_central_panel(ui);
            },
        );
    }
}

/// An open editor window over the release point takes the sample drop alone: the lane
/// below it (X11 routes the release to the ROOT window) creates nothing; with no editor
/// there, or just outside its rect, the drop lands as before.
#[test]
fn a_sample_released_over_an_open_editor_is_not_also_dropped_on_the_tracks_pane() {
    let ctx = crate::fonts::context();
    let setup = || {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.add_empty_instrument_track();
        app.add_track(crate::InstrumentKind::Sample);
        let probe = layout_at(&mut app, &ctx, 1200.0);
        (app, probe)
    };
    let (mut app, probe) = setup();
    let sample_row = app.tracks.len() - 1;
    let lane_pos = egui::pos2(probe.ruler.center().x, probe.add_slot.top() - 10.0);
    let path = temp_wav("editor_claims_drop", 44100, 4410);
    let covering = egui::Rect::from_center_size(lane_pos, egui::vec2(100.0, 100.0));
    let below = egui::pos2(probe.ruler.center().x, probe.add_slot.bottom() + 150.0);
    let tracks_before = app.tracks.len();
    let clips_before = app.tracks[sample_row].sample_instances.len();

    // (2) over the editor: nothing on the lane.
    release_wav_with_editor(&mut app, &ctx, path.clone(), lane_pos, 0, covering);
    assert_eq!(app.tracks.len(), tracks_before);
    assert_eq!(app.tracks[sample_row].sample_instances.len(), clips_before);
    // (3) the new-track zone obeys the same rule.
    let zone = egui::Rect::from_center_size(below, egui::vec2(100.0, 100.0));
    release_wav_with_editor(&mut app, &ctx, path.clone(), below, 0, zone);
    assert_eq!(app.tracks.len(), tracks_before);

    // (1) no editor open: the same release creates a clip.
    let (mut app, _) = setup();
    app.dragging = None;
    release_drag_at(&mut app, &ctx, DragPayload::Wav(path.clone()), lane_pos);
    assert_eq!(
        app.tracks[sample_row].sample_instances.len(),
        clips_before + 1
    );
    // (4) an editor ending just short of the release point does not claim it.
    let (mut app, _) = setup();
    let beside = egui::Rect::from_min_max(
        covering.min - egui::vec2(200.0, 0.0),
        egui::pos2(lane_pos.x - 1.0, covering.max.y),
    );
    release_wav_with_editor(&mut app, &ctx, path.clone(), lane_pos, 0, beside);
    assert_eq!(
        app.tracks[sample_row].sample_instances.len(),
        clips_before + 1
    );
    let _ = std::fs::remove_file(path);
}

#[test]
fn drop_claim_follows_the_editor_rects() {
    let rect = egui::Rect::from_min_max(egui::pos2(10.0, 10.0), egui::pos2(50.0, 50.0));
    let claimed = |c| super::super::super::effects_ui::drop_claimed_by_viewport(c, [rect]);
    assert!(claimed(Some(egui::pos2(20.0, 20.0))));
    assert!(!claimed(Some(egui::pos2(60.0, 20.0))));
    assert!(!claimed(None));
}

/// Through the real layout: an automation clip released well below the
/// add row, right of the separator, lands on a new Automation track at
/// the snapped beat under the pointer; an effect released there, or a
/// clip on the "+ Add" side, creates nothing.
#[test]
fn a_clip_released_in_the_empty_lanes_lands_on_a_new_track() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.add_empty_instrument_track();
    app.grid_division = 1;
    app.snap_enabled = true;
    let clip_id = app.create_automation_clip(4.0);
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let x = view.beat_to_x(probe.ruler, 4.3);
    let below = egui::pos2(x, probe.add_slot.bottom() + 100.0);

    let effect = DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(
        crate::clap_host::ClapPluginInfo {
            path: "x.clap".into(),
            plugin_id: "x".into(),
            name: "X".into(),
            vendor: String::new(),
            features: vec!["audio-effect".into()],
            ..Default::default()
        },
    )));
    release_drag_at(&mut app, &ctx, effect.clone(), below);
    let header = egui::pos2(probe.add_slot.left() + 5.0, probe.add_slot.center().y);
    let below_header = egui::pos2(probe.add_slot.left() + 5.0, below.y);
    for pos in [header, below_header] {
        let clip = DragPayload::AutomationFromLibrary(clip_id);
        release_drag_at(&mut app, &ctx, clip, pos);
        release_drag_at(&mut app, &ctx, effect.clone(), pos);
    }
    assert_eq!(app.tracks.len(), 1, "no drop created a track");

    release_drag_at(
        &mut app,
        &ctx,
        DragPayload::AutomationFromLibrary(clip_id),
        below,
    );
    assert_eq!(app.tracks.len(), 2);
    let track = &app.tracks[1];
    assert_eq!(track.kind, crate::TrackKind::Automation);
    assert_eq!(track.automation_instances.len(), 1);
    assert_eq!(track.automation_instances[0].start_beat, 4.0);
}

/// On the real layout, with room below the last track, the empty
/// headers' hint shows, inside its zone, clear of the "+ Add"
/// row, and the lanes' hint is level with its first line.
#[test]
fn the_headers_hint_shows_under_the_add_button_on_the_real_layout() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.add_empty_instrument_track();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let zone = below_tracks_headers_rect(probe.add_slot, probe.split_x, probe.footer.top());
    let input = egui::RawInput {
        screen_rect: Some(ctx.content_rect()),
        ..Default::default()
    };
    let output = crate::headless_frame::run_frame(&ctx, input, |ui| app.draw_central_panel(ui));
    let drawn = |key| {
        crate::ui::panel_probe::find_text(&output.shapes, crate::texts::text(key)).expect(key)
    };
    let rect = drawn("tracks.empty_headers_hint");
    assert!(zone.contains_rect(rect));
    assert!(rect.top() >= probe.add_slot.bottom());
    assert!(rect.right() <= probe.split_x - DROP_HINT_MARGIN);
    let lanes = drawn("tracks.empty_lanes_hint");
    assert!(
        (lanes.top() - rect.top()).abs() <= 0.01,
        "lanes' hint at {}, headers' at {}",
        lanes.top(),
        rect.top()
    );
}

/// Through the real layout: a sample released well below the "+ Add
/// track" button, left of the separator, makes a new Instrument track
/// whose Sampler holds it.
#[test]
fn a_sample_released_below_the_add_button_makes_a_sampler_track() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.add_empty_instrument_track();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let pos = egui::pos2(
        (probe.add_slot.left() + probe.split_x) / 2.0,
        probe.add_slot.bottom() + 150.0,
    );
    assert!(pos.y < probe.footer.top());
    let path = temp_wav("below_add_button", 44100, 4410);
    release_drag_at(&mut app, &ctx, DragPayload::Wav(path.clone()), pos);
    assert_eq!(app.tracks.len(), 2);
    let track = &app.tracks[1];
    assert_eq!(track.kind, crate::TrackKind::Instrument);
    assert!(matches!(track.slot, crate::InstrumentSlot::Plugin(_)));
    assert!(track.sample_instances.is_empty(), "nothing on the lane");
    let _ = std::fs::remove_file(path);
}

/// One track per clip kind, each holding one clip from beat 1 (a temp wav
/// for the sample, removed on drop).
struct PlacedClipsRig {
    app: SlimphonicApp,
    ctx: egui::Context,
    wav: std::path::PathBuf,
}

impl PlacedClipsRig {
    fn new() -> Self {
        let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
        app.grid_division = 1;
        app.snap_enabled = true;
        let midi = app.add_empty_instrument_track();
        place_closed_clip(&mut app, midi);
        let inst = &mut app.tracks[midi].midi_instances[0].placement;
        inst.start_beat = 1.0;
        inst.length = crate::clip_placement::PlacementLength::Pinned(2.0);
        let samples = app.add_track(InstrumentKind::Sample);
        // One file per rig: tests run in parallel and each deletes its own.
        static NEXT: std::sync::atomic::AtomicUsize = std::sync::atomic::AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let wav = temp_wav(&format!("placed_clip_below_tracks_{n}"), 44100, 44100);
        app.create_sample_instance(samples, &wav, 1.0);
        let automation = app.add_automation_track();
        let clip = app.create_automation_clip(4.0);
        app.create_automation_instance(automation, clip, 1.0);
        app.selection = crate::Selection::None;
        Self {
            app,
            ctx: crate::fonts::context(),
            wav,
        }
    }

    /// Every clip on every track: `(track, kind, id, start beat)`.
    fn clips(&self) -> Vec<(usize, ClipKind, u64, f32)> {
        let mut out = Vec::new();
        for (i, t) in self.app.tracks.iter().enumerate() {
            out.extend(
                t.midi_instances
                    .iter()
                    .map(|c| (i, ClipKind::Midi, c.id, c.start_beat)),
            );
            out.extend(
                t.sample_instances
                    .iter()
                    .map(|c| (i, ClipKind::Sample, c.id, c.start_beat)),
            );
            out.extend(
                t.automation_instances
                    .iter()
                    .map(|c| (i, ClipKind::Automation, c.id, c.start_beat)),
            );
        }
        out
    }

    /// A drag from the middle of row `row`'s clip to `end` in the empty
    /// lanes with `mods` held: whether the empty lanes lit up while it
    /// hovered there.
    fn drag_below(&mut self, row: usize, mods: egui::Modifiers) -> bool {
        let probe = layout_at(&mut self.app, &self.ctx, 1200.0);
        let view = view_of(&self.app);
        let start = lane_point(&view, &probe, row, 2.0);
        let end = self.empty_lanes_point();
        let button = |pos, pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: mods,
        };
        let t0 = self.ctx.input(|i| i.time) + 1.0;
        self.run(
            t0,
            mods,
            vec![egui::Event::PointerMoved(start), button(start, true)],
        );
        let mut lit = false;
        for step in 1..=20 {
            let pos = start + (end - start) * (step as f32 / 20.0);
            let out = self.run(
                t0 + step as f64 * 0.05,
                mods,
                vec![egui::Event::PointerMoved(pos)],
            );
            lit = lights_up_at(&out, end);
        }
        self.run(t0 + 1.1, mods, vec![button(end, false)]);
        // `update`'s catch-all after the release frame, which these frames do not run.
        self.app.end_unclaimed_drag();
        self.run(t0 + 1.2, mods, Vec::new());
        lit
    }

    /// Every id handed out so far: a copy made at a press advances it, and taking the copy
    /// back leaves it advanced.
    fn ids_handed_out(&self) -> u64 {
        crate::app_state::test_ids_made()
    }

    /// Well below the "+ Add" row, right of the separator, at beat 6.
    fn empty_lanes_point(&mut self) -> egui::Pos2 {
        let probe = layout_at(&mut self.app, &self.ctx, 1200.0);
        let x = view_of(&self.app).beat_to_x(probe.ruler, 6.0);
        let pos = egui::pos2(x, probe.add_slot.bottom() + 100.0);
        assert!(pos.y < probe.footer.top(), "room below the tracks");
        pos
    }

    fn run(
        &mut self,
        time: f64,
        mods: egui::Modifiers,
        events: Vec<egui::Event>,
    ) -> egui::FullOutput {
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
        let app = &mut self.app;
        crate::headless_frame::run_frame(&self.ctx, input, |ui| app.draw_central_panel(ui))
    }
}

impl Drop for PlacedClipsRig {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.wav);
    }
}

/// Whether one frame drew the drop highlight around `pos`.
fn lights_up_at(out: &egui::FullOutput, pos: egui::Pos2) -> bool {
    let highlight = theme::palette().drag_drop_highlight;
    flat_shapes(&out.shapes).iter().any(|s| match s {
        egui::Shape::Rect(r) => r.stroke.color == highlight && r.rect.contains(pos),
        _ => false,
    })
}

/// Through the real layout: a placed clip of each kind dragged into the
/// empty lanes below the last track never lights them up and, released
/// there, stays where it was: no new track, no undo step.
#[test]
fn a_placed_clip_released_in_the_empty_lanes_stays_on_its_track() {
    for row in 0..3 {
        let mut rig = PlacedClipsRig::new();
        let before = rig.clips();
        let tracks = rig.app.tracks.len();
        let undo_depth = rig.app.undo.undo_stack.len();
        let lit = rig.drag_below(row, egui::Modifiers::NONE);
        let kind = before[row].1;
        assert!(!lit, "{kind:?}: the empty lanes stay unlit");
        assert_eq!(rig.app.tracks.len(), tracks, "{kind:?}: no new track");
        assert_eq!(rig.clips(), before, "{kind:?}: every clip where it was");
        assert_eq!(rig.app.undo.undo_stack.len(), undo_depth, "{kind:?}");
    }
}

/// A Browser MIDI clip hovering at the same spot lights the empty lanes up
/// (the highlight check above sees it) and, released, lands on a new empty
/// Instrument track at the snapped beat.
#[test]
fn a_browser_midi_clip_lights_the_empty_lanes_and_lands_on_a_new_track() {
    let mut rig = PlacedClipsRig::new();
    let clip = rig.app.create_midi_clip(None);
    let tracks = rig.app.tracks.len();
    let pos = rig.empty_lanes_point();
    rig.app.dragging = Some(DragPayload::MidiFromLibrary(clip));
    let t = rig.ctx.input(|i| i.time) + 1.0;
    let none = egui::Modifiers::NONE;
    let out = rig.run(t, none, vec![egui::Event::PointerMoved(pos)]);
    assert!(lights_up_at(&out, pos));
    let button = |pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: none,
    };
    rig.run(t + 0.1, none, vec![button(true)]);
    rig.run(t + 0.2, none, vec![button(false)]);
    assert_eq!(rig.app.tracks.len(), tracks + 1);
    let track = &rig.app.tracks[tracks];
    assert!(matches!(track.slot, crate::InstrumentSlot::Empty));
    assert_eq!(track.midi_instances.len(), 1);
    assert_eq!(track.midi_instances[0].start_beat, 6.0);
}

/// A Ctrl+drag of a placed clip released in the empty lanes takes its copy
/// back, the same for every kind: no new track, every clip where it was, the
/// undo history as before the press and nothing to redo.
#[test]
fn a_ctrl_dragged_placed_clip_released_in_the_empty_lanes_takes_its_copy_back() {
    for row in 0..3 {
        let mut rig = PlacedClipsRig::new();
        let before = rig.clips();
        let tracks = rig.app.tracks.len();
        rig.app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
        rig.app.mark_saved();
        let undo_depth = rig.app.undo.undo_stack.len();
        let ids = rig.ids_handed_out();
        let lit = rig.drag_below(row, egui::Modifiers::COMMAND);
        let kind = before[row].1;
        assert!(!lit, "{kind:?}");
        assert_eq!(
            rig.ids_handed_out(),
            ids + 1,
            "{kind:?}: the press made a copy"
        );
        assert_eq!(rig.app.tracks.len(), tracks, "{kind:?}: no new track");
        assert_eq!(rig.clips(), before, "{kind:?}: the copy is gone");
        assert_eq!(rig.app.undo.undo_stack.len(), undo_depth, "{kind:?}");
        assert!(rig.app.undo.redo_stack.is_empty(), "{kind:?}");
        assert!(rig.app.duplicating_instance.is_none(), "{kind:?}");
        assert!(
            !rig.app.has_unsaved_work(),
            "{kind:?}: the project is as saved"
        );
    }
}

/// A selected set Ctrl+dragged into the empty lanes: every copy goes, and
/// the originals are the selection again.
#[test]
fn a_ctrl_dragged_set_released_in_the_empty_lanes_takes_every_copy_back() {
    let mut rig = PlacedClipsRig::new();
    let before = rig.clips();
    let set: Vec<_> = before[..2]
        .iter()
        .map(|&(i, kind, id, _)| {
            crate::app_clips::SelectedClipInstance::on_track(rig.app.tracks[i].id, kind, id)
        })
        .collect();
    rig.app.clip_selection.replace(set.clone());
    rig.app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
    rig.app.mark_saved();
    let undo_depth = rig.app.undo.undo_stack.len();
    let ids = rig.ids_handed_out();
    rig.drag_below(0, egui::Modifiers::COMMAND);
    assert_eq!(rig.ids_handed_out(), ids + 2, "the press copied both");
    assert_eq!(rig.clips(), before, "both copies gone");
    assert_eq!(rig.app.undo.undo_stack.len(), undo_depth);
    assert!(rig.app.undo.redo_stack.is_empty());
    assert!(!rig.app.has_unsaved_work(), "the project is as saved");
    let selected: Vec<_> = rig.app.clip_selection.iter().copied().collect();
    assert_eq!(selected, set);
}

fn rects_of_in(ctx: &egui::Context, id: u64) -> Option<(egui::Rect, egui::Rect)> {
    ctx.data(|d| d.get_temp(egui::Id::new(("input_knob_rects", id))))
}

/// A Recording track with a bound input draws its Input gain and Input pan knobs again (the
/// gain knob carries the input's VU disc, the same code as the input Bus's); unbound it draws
/// none, though the knobs stay in the model.
#[test]
fn a_recording_track_shows_its_input_knobs_and_their_vu_again() {
    let (mut app, path) = populated_app();
    let recording = app
        .tracks
        .iter()
        .position(|t| t.kind == crate::TrackKind::Recording)
        .unwrap();
    app.tracks[recording].audio_input = Some(crate::AudioInputBinding {
        origin: crate::InputOrigin::Device {
            source_id: "s".to_string(),
            source_channels: 2,
            source_name: None,
        },
        channels: crate::audio_input::InputChannels::Stereo(0, 1),
        display_name: "Test".to_string(),
        arm: crate::ArmState::Off,
    });
    let ctx = crate::fonts::context();
    layout_at(&mut app, &ctx, 1200.0);
    let rects_of = |id: u64| rects_of_in(&ctx, id);
    assert!(app.tracks[recording].shows_input_knobs());
    assert!(rects_of(app.tracks[recording].id).is_some(), "knobs drawn");
    let instrument = app
        .tracks
        .iter()
        .find(|t| t.kind == crate::TrackKind::Instrument)
        .unwrap();
    assert!(rects_of(instrument.id).is_some(), "an Instrument has them");
    app.tracks[recording].audio_input = None;
    let ctx = crate::fonts::context();
    layout_at(&mut app, &ctx, 1200.0);
    assert!(!app.tracks[recording].shows_input_knobs());
    assert!(app.tracks[recording].has_input_knobs());
    assert!(
        rects_of_in(&ctx, app.tracks[recording].id).is_none(),
        "unbound: none drawn"
    );
    std::fs::remove_file(path).ok();
}

/// The two input knobs sit side by side inside the row, Pan first then
/// Gain (the Mixer's order), right-aligned in their column; rows
/// without them keep the same columns.
#[test]
fn the_input_knobs_sit_side_by_side_pan_first_inside_the_row() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    assert_eq!(ctx.global_style().spacing.item_spacing.x, ITEM_SPACING);
    let mut with_knobs = 0;
    for (i, track) in app.tracks.iter().enumerate() {
        let rects: Option<(egui::Rect, egui::Rect)> =
            ctx.data(|d| d.get_temp(egui::Id::new(("input_knob_rects", track.id))));
        assert_eq!(rects.is_some(), track.shows_input_knobs(), "{}", track.name);
        let Some((pan, gain)) = rects else {
            continue;
        };
        with_knobs += 1;
        let row = probe.rows[i].0;
        let size = INPUT_KNOB_SIZE.px();
        assert_eq!((gain.width(), gain.height()), (size, size));
        assert_eq!((pan.width(), pan.height()), (size, size));
        assert_eq!(gain.left() - pan.right(), INPUT_KNOB_GAP, "side by side");
        assert_eq!(pan.top(), gain.top());
        assert!(
            gain.top() >= row.top() && gain.bottom() <= row.bottom(),
            "inside the row"
        );
        let column_right = row.left() + HEADER_GUTTER_WIDTH + ITEM_SPACING + INPUT_KNOB_COL_WIDTH;
        assert_eq!(gain.right(), column_right);
        assert_eq!(pan.left(), column_right - INPUT_KNOB_COL_WIDTH);
        assert!(
            (gain.top() - row.top() - (row.bottom() - gain.bottom())).abs() < 0.5,
            "centered in the row"
        );
    }
    assert!(with_knobs >= 2, "the Instrument tracks show them");
    let _ = std::fs::remove_file(path);
}

#[test]
fn ctrl_and_shift_clicks_on_rows_build_a_multi_selection() {
    let (mut app, ctx, probe) = buses(5);
    let lane = |i: usize| probe.rows[i].1.center();
    let primary = egui::PointerButton::Primary;
    click_with(&mut app, &ctx, lane(0), primary, egui::Modifiers::NONE);
    assert_eq!(selected_rows(&app), vec![0]);
    click_with(
        &mut app,
        &ctx,
        name_pos(&probe, 2),
        primary,
        egui::Modifiers::COMMAND,
    );
    assert_eq!(selected_rows(&app), vec![0, 2], "Ctrl/Cmd adds");
    // Shift alone is the rename click in the default scheme: Ctrl+Shift ranges.
    click_with(
        &mut app,
        &ctx,
        lane(4),
        primary,
        egui::Modifiers::COMMAND | egui::Modifiers::SHIFT,
    );
    assert_eq!(
        selected_rows(&app),
        vec![2, 3, 4],
        "Ctrl+Shift ranges from the anchor"
    );
    assert_eq!(app.focus_track_idx(), Some(4));
    click_with(
        &mut app,
        &ctx,
        name_pos(&probe, 3),
        primary,
        egui::Modifiers::COMMAND,
    );
    assert_eq!(selected_rows(&app), vec![2, 4], "Ctrl/Cmd removes");
    // A plain click on a selected track selects just it.
    click_with(
        &mut app,
        &ctx,
        name_pos(&probe, 4),
        primary,
        egui::Modifiers::NONE,
    );
    assert_eq!(selected_rows(&app), vec![4]);
}

#[test]
fn a_right_click_keeps_a_selection_it_lands_in_and_replaces_one_it_misses() {
    let (mut app, ctx, probe) = buses(4);
    app.click_track(0, crate::track_selection::ClickMods::Plain);
    app.click_track(2, crate::track_selection::ClickMods::Toggle);
    let secondary = egui::PointerButton::Secondary;
    click_with(
        &mut app,
        &ctx,
        name_pos(&probe, 1),
        secondary,
        egui::Modifiers::NONE,
    );
    assert_eq!(selected_rows(&app), vec![1]);
    app.click_track(0, crate::track_selection::ClickMods::Plain);
    app.click_track(2, crate::track_selection::ClickMods::Toggle);
    click_with(
        &mut app,
        &ctx,
        name_pos(&probe, 0),
        secondary,
        egui::Modifiers::NONE,
    );
    assert_eq!(selected_rows(&app), vec![0, 2]);
}

/// Where a track drag can start: the name, the header background (the
/// indentation gutter at the row's left edge) and an empty lane spot.
#[derive(Clone, Copy, Debug)]
enum Grip {
    Name,
    Background,
}

// An empty lane is no grip: it starts no reorder.
const GRIPS: [Grip; 2] = [Grip::Name, Grip::Background];

fn grip_pos(probe: &TracksLayoutProbe, i: usize, grip: Grip) -> egui::Pos2 {
    let row = probe.rows[i].0;
    match grip {
        Grip::Name => name_pos(probe, i),
        Grip::Background => egui::pos2(row.left() + HEADER_GUTTER_WIDTH / 2.0, row.center().y),
    }
}

/// `grip`'s x on row `i`, in the row's upper fifth: a drop there lands
/// above the row.
fn upper_part(probe: &TracksLayoutProbe, i: usize, grip: Grip) -> egui::Pos2 {
    let row = probe.rows[i].0;
    egui::pos2(grip_pos(probe, i, grip).x, row.top() + row.height() * 0.2)
}

#[test]
fn dragging_a_selected_track_by_any_grip_moves_the_whole_selection() {
    for grip in GRIPS {
        for (mut app, ctx, probe) in [buses(5), empty_instruments(5)] {
            let ids = app.track_order();
            app.click_track(1, crate::track_selection::ClickMods::Plain);
            app.click_track(3, crate::track_selection::ClickMods::Toggle);
            app.undo.undo_stack.clear();
            // Grab track 3 and drop it on the upper part of row 0.
            let (start, end) = (grip_pos(&probe, 3, grip), upper_part(&probe, 0, grip));
            drag(&mut app, &ctx, start, end, 0.2);
            assert_eq!(
                app.track_order(),
                vec![ids[1], ids[3], ids[0], ids[2], ids[4]],
                "{grip:?}: the two selected tracks gather above row 0"
            );
            assert_eq!(selected_rows(&app), vec![0, 1], "{grip:?}");
            assert_eq!(app.undo.undo_stack.len(), 1, "{grip:?}: one undo step");
            app.undo();
            assert_eq!(app.track_order(), ids, "{grip:?}");
            assert_eq!(selected_rows(&app), vec![1, 3], "{grip:?}");
        }
    }
}

#[test]
fn dragging_an_unselected_track_moves_it_alone_and_selects_it() {
    for grip in GRIPS {
        for (mut app, ctx, probe) in [buses(5), empty_instruments(5)] {
            let ids = app.track_order();
            app.click_track(1, crate::track_selection::ClickMods::Plain);
            app.undo.undo_stack.clear();
            let (start, end) = (grip_pos(&probe, 3, grip), upper_part(&probe, 0, grip));
            drag(&mut app, &ctx, start, end, 0.2);
            assert_eq!(
                app.track_order(),
                vec![ids[3], ids[0], ids[1], ids[2], ids[4]],
                "{grip:?}: only the grabbed track moves"
            );
            assert_eq!(
                selected_rows(&app),
                vec![0],
                "{grip:?}: it is the selection"
            );
            assert_eq!(app.undo.undo_stack.len(), 1, "{grip:?}: one undo step");
        }
    }
}

/// A real drag onto a Group's header puts the track in the group (its
/// Master route to the Group); dragged below the group's last child it
/// leaves again, rerouted to the Group's output. Nothing moves until
/// release.
#[test]
fn a_track_dragged_into_and_out_of_a_group() {
    let (mut app, ctx, _) = buses(4);
    let ids = app.track_order();
    let g = app.group_tracks(&[ids[0], ids[1]]).unwrap();
    app.selection = crate::Selection::None;
    app.undo.undo_stack.clear();
    // Rows: g, 0, 1, 2, 3.
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = |i: usize, f: f32| {
        let row = probe.rows[i].0;
        egui::pos2(probe.rows[i].1.center().x, row.top() + row.height() * f)
    };
    drag(&mut app, &ctx, at(4, 0.5), at(0, 0.5), 0.2);
    assert_eq!(app.track_order(), vec![g, ids[0], ids[1], ids[3], ids[2]]);
    let track = |id: u64| app.tracks.iter().find(|t| t.id == id).unwrap();
    assert_eq!(track(ids[3]).parent_id, Some(g));
    assert_eq!(
        track(ids[3]).route_targets,
        vec![crate::RouteEdge {
            target: crate::RouteTarget::Track(g),
            gain: 100.0
        }]
    );
    assert_eq!(app.undo.undo_stack.len(), 1);

    // Out: below the group's last child (row 3, now ids[3]).
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let at = |i: usize, f: f32| {
        let row = probe.rows[i].0;
        egui::pos2(probe.rows[i].1.center().x, row.top() + row.height() * f)
    };
    drag(&mut app, &ctx, at(1, 0.5), at(3, 0.9), 0.2);
    let track = |id: u64| app.tracks.iter().find(|t| t.id == id).unwrap();
    assert_eq!(track(ids[0]).parent_id, None);
    assert_eq!(app.track_order(), vec![g, ids[1], ids[3], ids[0], ids[2]]);
    assert_eq!(
        track(ids[0]).route_targets,
        vec![crate::RouteEdge {
            target: crate::RouteTarget::Master,
            gain: 100.0
        }],
        "to the Group's own output"
    );
}

/// A drag that starts on a clip still moves the clip, never the track.
#[test]
fn a_drag_starting_on_a_clip_moves_the_clip_not_the_track() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    let view = view_of(&app);
    let ids = app.track_order();
    let lane = probe.rows[0].1;
    let y = lane.center().y;
    let start = egui::pos2(view.beat_to_x(lane, 0.5), y);
    let end = egui::pos2(view.beat_to_x(lane, 8.5), y);
    assert_eq!(app.tracks[0].midi_instances[0].start_beat, 0.0);
    drag(&mut app, &ctx, start, end, 0.2);
    assert_eq!(app.track_order(), ids, "no track moved");
    assert_eq!(app.tracks[0].midi_instances.len(), 1);
    assert_eq!(
        app.tracks[0].midi_instances[0].start_beat, 8.0,
        "the clip moved"
    );
    let _ = std::fs::remove_file(path);
}

/// A drag on Mute neither moves the track nor toggles it.
#[test]
fn a_drag_starting_on_mute_does_not_move_the_track() {
    let (mut app, ctx, probe) = buses(3);
    let ids = app.track_order();
    let mute = |i: usize| {
        let row = probe.rows[i].0;
        let x = probe.split_x - MUTE_COL_WIDTH / 2.0 - 4.0;
        egui::pos2(x, row.center().y - 5.0)
    };
    drag(&mut app, &ctx, mute(2), mute(0), 0.2);
    assert_eq!(app.track_order(), ids);
    assert!(app.tracks.iter().all(|t| !t.muted));
    assert!(app.dragging.is_none());
}

/// Mute is an undo step, taken before the flip, and undo restores it.
#[test]
fn mute_is_one_step() {
    let (mut app, ctx, probe) = buses(2);
    app.save.home = crate::app_state::ProjectHome::Saved(std::env::temp_dir());
    app.undo.undo_stack.clear();
    app.mark_saved();
    let row = probe.rows[1].0;
    let at = egui::pos2(
        probe.split_x - MUTE_COL_WIDTH / 2.0 - 4.0,
        row.center().y - 5.0,
    );
    click(&mut app, &ctx, at);
    assert!(app.tracks[1].muted);
    assert_eq!(app.undo.undo_stack.len(), 1);
    assert!(app.has_unsaved_work());
    app.undo();
    assert!(!app.tracks[1].muted);
    app.redo();
    assert!(app.tracks[1].muted);
}

/// A plain click on the name still selects, and on a selected
/// instrument track opens its editor; neither starts a drag.
#[test]
fn a_click_on_the_name_still_selects_then_opens() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    app.selection = crate::Selection::None;
    let ids = app.track_order();
    let undo_depth = app.undo.undo_stack.len();
    click(&mut app, &ctx, name_pos(&probe, 0));
    assert_eq!(selected_rows(&app), vec![0]);
    assert!(
        !app.tracks[0].view.show_editor,
        "the first click only selects"
    );
    frame(&mut app, &ctx, Vec::new());
    click(&mut app, &ctx, name_pos(&probe, 0));
    assert!(
        app.tracks[0].view.show_editor,
        "a click on the selected name opens it"
    );
    assert!(app.dragging.is_none());
    assert_eq!(app.track_order(), ids);
    assert_eq!(app.undo.undo_stack.len(), undo_depth);
    let _ = std::fs::remove_file(path);
}

/// A slow drag by the name moves the track without opening the editor
/// or starting a rename.
#[test]
fn a_slow_name_drag_never_opens_or_renames() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    let probe = layout_at(&mut app, &ctx, 1200.0);
    // Selected, so a click would open the editor.
    app.click_track(0, crate::track_selection::ClickMods::Plain);
    let synth = app.tracks[0].id;
    drag(
        &mut app,
        &ctx,
        name_pos(&probe, 0),
        name_pos(&probe, 2),
        2.0,
    );
    assert_eq!(app.tracks[2].id, synth, "the track moved");
    assert!(!app.tracks[2].view.show_editor, "no editor");
    assert!(!app.renames.track_rename.is(&synth), "no rename");
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_plain_click_on_an_empty_lane_switches_the_browser_to_clips() {
    let (mut app, ctx, probe) = empty_instruments(2);
    app.left_tab = crate::ui::LeftTab::Samples;
    click(&mut app, &ctx, empty_lane_pos(&probe, 1));
    assert_eq!(app.left_tab, crate::ui::LeftTab::Clips);
}

#[test]
fn a_click_on_a_clip_leaves_the_browser_tab_alone() {
    let (mut app, path) = populated_app();
    let ctx = crate::fonts::context();
    frame(&mut app, &ctx, Vec::new());
    let centres = placement_centres(&mut app, &ctx);
    app.left_tab = crate::ui::LeftTab::Samples;
    click(&mut app, &ctx, centres[0]);
    assert_eq!(app.left_tab, crate::ui::LeftTab::Samples);
    let _ = std::fs::remove_file(path);
}

#[test]
fn a_modified_click_on_an_empty_lane_leaves_the_browser_tab_alone() {
    for modifiers in [egui::Modifiers::CTRL, egui::Modifiers::SHIFT] {
        let (mut app, ctx, probe) = empty_instruments(2);
        app.left_tab = crate::ui::LeftTab::Samples;
        click_with(
            &mut app,
            &ctx,
            empty_lane_pos(&probe, 1),
            egui::PointerButton::Primary,
            modifiers,
        );
        assert_eq!(app.left_tab, crate::ui::LeftTab::Samples);
    }
}

#[test]
fn a_click_below_the_last_track_switches_the_browser_to_instruments() {
    let (mut app, ctx, probe) = empty_instruments(2);
    app.left_tab = crate::ui::LeftTab::Samples;
    let pos = egui::pos2(probe.add_slot.left() + 5.0, probe.add_slot.bottom() + 100.0);
    click(&mut app, &ctx, pos);
    assert_eq!(app.left_tab, crate::ui::LeftTab::Instruments);
}

#[test]
fn a_header_background_click_selects_without_touching_the_browser_tab() {
    let (mut app, ctx, probe) = empty_instruments(2);
    app.left_tab = crate::ui::LeftTab::Samples;
    let row = probe.rows[1].0;
    click(&mut app, &ctx, egui::pos2(row.left() + 3.0, row.center().y));
    assert_eq!(app.left_tab, crate::ui::LeftTab::Samples);
    assert!(app.focus_track_idx().is_some(), "the click selected");
}

#[test]
fn the_add_track_button_opens_its_picker_without_touching_the_browser_tab() {
    let (mut app, ctx, probe) = empty_instruments(1);
    app.left_tab = crate::ui::LeftTab::Samples;
    click(&mut app, &ctx, probe.add_slot.center());
    assert_eq!(app.left_tab, crate::ui::LeftTab::Samples);
    assert!(egui::Popup::is_any_open(&ctx), "the picker opened");
    assert_eq!(app.tracks.len(), 1);
}

#[test]
fn a_primary_drag_from_an_empty_lane_reorders_nothing() {
    let (mut app, ctx, probe) = empty_instruments(3);
    let ids = app.track_order();
    let start = empty_lane_pos(&probe, 0);
    let end = empty_lane_pos(&probe, 2);
    let button = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    frame_at(
        &mut app,
        &ctx,
        100.0,
        vec![egui::Event::PointerMoved(start), button(start, true)],
    );
    for step in 1..=10 {
        let pos = start + (end - start) * (step as f32 / 10.0);
        frame_at(
            &mut app,
            &ctx,
            100.0 + step as f64 * 0.05,
            vec![egui::Event::PointerMoved(pos)],
        );
        assert!(
            !matches!(app.dragging, Some(DragPayload::TrackReorder { .. })),
            "no reorder drag"
        );
    }
    frame_at(&mut app, &ctx, 101.0, vec![button(end, false)]);
    assert_eq!(app.track_order(), ids);
}

/// A Reference is outside the mix, so its row has no Mute and no Solo (the A/B button takes
/// their place in a later unit); every other kind but Automation keeps them.
#[test]
fn a_reference_shows_no_mute_or_solo() {
    use crate::TrackKind as K;
    assert!(!super::super::header::track_shows_mute_solo(K::Reference));
    for kind in [K::Instrument, K::Sample, K::Recording, K::Bus, K::Group] {
        assert!(
            super::super::header::track_shows_mute_solo(kind),
            "{kind:?}"
        );
    }
}
