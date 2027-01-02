use super::edit_ops::tests::note;
use super::note_grid::{held_key_pitch, note_label_fits};
use super::rulers::apply_editor_ruler;
use super::*;
use std::cell::RefCell;

/// Drives the window's first row and `draw_panel` through real `ctx.run` frames, recording
/// every preview note-on it sends.
pub(super) struct Harness {
    pub(super) ctx: egui::Context,
    time: f64,
    pub(super) snap_enabled: bool,
    /// What the caller keeps as the window's mode.
    pub(super) mode: EditTool,
    pub(super) modifiers: egui::Modifiers,
    pub(super) ons: RefCell<Vec<u8>>,
    /// The set the window holds sounding.
    held: Vec<(u8, u8)>,
    /// Whether an editor window reporting Escape after the panel drew would have seen one.
    escape_reported: bool,
    /// The window's inner size.
    screen: egui::Vec2,
    /// What the caller hands `draw_panel` as the played notes.
    pub(super) played: Option<crate::midi_performance::PlayedNotes>,
    /// What the last frame painted.
    pub(super) shapes: Vec<egui::epaint::ClippedShape>,
    /// What the caller hands `draw_panel` as the song's playhead, in content beats.
    pub(super) playhead: Option<f32>,
    /// The pitches the caller reports sounding.
    pub(super) sounding: Vec<u8>,
    /// Every window size the panel asked for, oldest first; the harness's window takes each,
    /// as a real one would.
    pub(super) size_requests: Vec<egui::Vec2>,
    /// What the caller hands `draw_panel` as the project's key.
    pub(super) project_key: crate::midi_clip::NoteKey,
    /// What the caller hands `draw_panel` as the other clips' ghost notes.
    pub(super) ghosts: Vec<GhostClip>,
    /// What the caller hands the first row as the clip's placements (track id, name).
    pub(super) placements: Vec<(u64, String)>,
    /// The name the Name field let go of in the last frame.
    pub(super) name: Option<String>,
    /// What the caller hands `draw_panel` as the instrument's named notes (a Drum Kit's pads).
    pub(super) note_names: Vec<crate::clap_host::ClapNoteNameEntry>,
    /// The cursor the last frame asked for.
    pub(super) cursor: egui::CursorIcon,
    /// What the caller hands `draw_panel` as "the song or the clip audition is playing".
    pub(super) playing: bool,
}

impl Harness {
    pub(super) fn new() -> Self {
        Self::with(egui::Context::default(), egui::vec2(900.0, 700.0))
    }

    /// A harness on `ctx` (`fonts::context()` to measure as the window does) in a window
    /// `screen` large.
    pub(super) fn with(ctx: egui::Context, screen: egui::Vec2) -> Self {
        Self {
            ctx,
            time: 0.0,
            snap_enabled: true,
            mode: EditTool::Edit,
            modifiers: egui::Modifiers::NONE,
            ons: RefCell::new(Vec::new()),
            held: Vec::new(),
            escape_reported: false,
            screen,
            played: None,
            shapes: Vec::new(),
            playhead: None,
            sounding: Vec::new(),
            size_requests: Vec::new(),
            project_key: crate::computer_keyboard::DEFAULT_KEY,
            ghosts: Vec::new(),
            placements: Vec::new(),
            name: None,
            note_names: Vec::new(),
            cursor: egui::CursorIcon::Default,
            playing: false,
        }
    }

    /// The window's inner size now.
    pub(super) fn screen(&self) -> egui::Vec2 {
        self.screen
    }

    /// Gives the Name field the keyboard, as a click in it does.
    pub(super) fn focus_name(&mut self, clip: &mut MidiClip) {
        let owner = crate::editor_window::EditorWindow::PianoRoll(clip.id);
        let id = crate::ui::widgets::name_field_id(owner);
        self.ctx.memory_mut(|m| m.request_focus(id));
        self.frame(clip, Vec::new());
    }

    pub(super) fn frame(&mut self, clip: &mut MidiClip, events: Vec<egui::Event>) -> PanelResult {
        self.time += 0.05;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, self.screen)),
            time: Some(self.time),
            events,
            modifiers: self.modifiers,
            ..Default::default()
        };
        let mut result = PanelResult::default();
        let snap_enabled = &mut self.snap_enabled;
        let mode = &mut self.mode;
        let played = self.played.as_ref();
        let (playhead, sounding) = (self.playhead, &self.sounding);
        let project_key = self.project_key;
        let ghosts = &self.ghosts;
        let (placements, name) = (&self.placements, &mut self.name);
        let note_names = &self.note_names;
        let time = EditorTime {
            transport_playing: self.playing,
            ..EditorTime::default()
        };
        let output = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let resolved = placements.first().map(|(id, _)| *id);
                *name = draw_name_row(ui, clip, placements, resolved);
                result = draw_panel(
                    ui,
                    clip,
                    TimeSignature::COMMON,
                    ghosts,
                    playhead,
                    time,
                    played,
                    120.0,
                    &[],
                    note_names,
                    4,
                    None,
                    project_key,
                    snap_enabled,
                    mode,
                    |note: u8| sounding.contains(&note),
                );
            });
            self.escape_reported = crate::app_tracks::EditorEscape::report_if_pressed(ctx);
        });
        let ons = &self.ons;
        crate::app_clip_preview::step_held_set(
            &mut self.held,
            result.sounding.clone(),
            |pitch, _| ons.borrow_mut().push(pitch),
            |_| {},
        );
        self.shapes = output.shapes;
        self.cursor = output.platform_output.cursor_icon;
        // egui reports a headless viewport's commands under the root.
        let commands = output
            .viewport_output
            .get(&egui::ViewportId::ROOT)
            .map(|v| v.commands.clone())
            .unwrap_or_default();
        for command in commands {
            if let egui::ViewportCommand::InnerSize(size) = command {
                self.size_requests.push(size);
                self.screen = size;
            }
        }
        result
    }
}

#[test]
fn an_empty_clip_opens_on_the_c_of_the_named_notes_lowest_octave() {
    assert_eq!(
        initial_bottom_note(true, &(36..=51).collect::<Vec<u8>>(), 4),
        Some(36)
    );
    assert_eq!(initial_bottom_note(true, &[38, 40, 45], 4), Some(36));
}

#[test]
fn an_empty_clip_without_named_notes_opens_on_the_keyboards_root_octave() {
    assert_eq!(initial_bottom_note(true, &[], 4), Some(60));
    assert_eq!(initial_bottom_note(true, &[], 2), Some(36));
}

#[test]
fn a_clip_with_notes_keeps_the_centred_view() {
    assert_eq!(initial_bottom_note(false, &[36, 37], 4), None);
}

#[test]
fn the_bottom_row_offset_puts_the_c_on_the_viewport_floor() {
    let viewport_h = 10.0 * ROW_H;
    let offset = bottom_row_offset(PitchAxis::Piano, 36, viewport_h);
    let row_bottom = (HIGH_NOTE - 36 + 1) as f32 * ROW_H;
    assert_eq!(row_bottom - offset, viewport_h);
    assert_eq!(
        bottom_row_offset(PitchAxis::Piano, HIGH_NOTE, 1000.0),
        0.0,
        "never negative"
    );
}

#[test]
fn the_key_column_labels_its_c_rows_by_the_key() {
    use crate::computer_keyboard::KeyboardScale;
    let ctx = crate::fonts::context();
    let mut clip = MidiClip::new(1, "Keys".to_string());
    let mut label_in = |key: Option<crate::midi_clip::NoteKey>| -> (bool, bool) {
        let mut snap_enabled = true;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        // The first pass lays out; the labels are the last pass's.
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_panel(
                    ui,
                    &mut clip,
                    TimeSignature::COMMON,
                    &[],
                    None,
                    EditorTime::default(),
                    None,
                    120.0,
                    &[],
                    &[],
                    4,
                    key,
                    crate::computer_keyboard::DEFAULT_KEY,
                    &mut snap_enabled,
                    &mut EditTool::Edit,
                    |_note: u8| false,
                );
            });
        });
        fn painted(shape: &egui::Shape, text: &str) -> bool {
            match shape {
                egui::Shape::Vec(v) => v.iter().any(|s| painted(s, text)),
                egui::Shape::Text(t) => t.galley.text() == text,
                _ => false,
            }
        }
        let has = |text| out.shapes.iter().any(|c| painted(&c.shape, text));
        (has("B#3"), has("C4"))
    };
    // The column labels only the C rows (and `clap.note-name` rows): in C#
    // harmonic minor MIDI 60 is B#, in no key it is C.
    assert_eq!(
        label_in(Some((1, KeyboardScale::HarmonicMinor))),
        (true, false)
    );
    assert_eq!(label_in(None), (false, true));
}

#[test]
fn a_note_shows_its_name_inside_its_rect_and_a_pad_its_pad_name() {
    use crate::computer_keyboard::KeyboardScale;
    fn texts(shape: &egui::Shape, out: &mut Vec<(egui::Pos2, String)>) {
        match shape {
            egui::Shape::Vec(v) => v.iter().for_each(|s| texts(s, out)),
            egui::Shape::Text(t) => out.push((t.pos, t.galley.text().to_string())),
            _ => {}
        }
    }
    let ctx = crate::fonts::context();
    let grid_labels = |key: Option<crate::midi_clip::NoteKey>,
                       names: &[crate::clap_host::ClapNoteNameEntry]| {
        let mut clip = MidiClip::new(1, "Keys".to_string());
        clip.notes.push(note(1, 61, 0.0, 2.0));
        clip.selected_notes.clear();
        let mut snap_enabled = true;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_panel(
                    ui,
                    &mut clip,
                    TimeSignature::COMMON,
                    &[],
                    None,
                    EditorTime::default(),
                    None,
                    120.0,
                    &[],
                    names,
                    4,
                    key,
                    crate::computer_keyboard::DEFAULT_KEY,
                    &mut snap_enabled,
                    &mut EditTool::Edit,
                    |_note: u8| false,
                );
            });
        });
        let mut all = Vec::new();
        out.shapes.iter().for_each(|c| texts(&c.shape, &mut all));
        // Right of the key column: the note area, not the key labels.
        all.into_iter()
            .filter(|(p, _)| p.x > 8.0 + KEY_COL_WIDTH)
            .map(|(_, t)| t)
            .collect::<Vec<_>>()
    };
    assert!(grid_labels(None, &[]).contains(&"C#".to_string()));
    assert!(grid_labels(Some((1, KeyboardScale::Major)), &[]).contains(&"Db".to_string()));
    let kick = [crate::clap_host::ClapNoteNameEntry {
        name: "Kick".to_string(),
        key: 61,
    }];
    assert!(grid_labels(None, &kick).contains(&"Kick".to_string()));
}

#[test]
fn a_note_name_needs_room_in_its_rect() {
    let text = egui::vec2(10.0, 11.0);
    assert!(note_label_fits(egui::vec2(40.0, 14.0), text));
    assert!(!note_label_fits(egui::vec2(40.0, 6.0), text));
    assert!(!note_label_fits(egui::vec2(12.0, 14.0), text));
}

pub(super) fn button(pressed: bool, pos: egui::Pos2) -> egui::Event {
    egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

pub(super) fn holding(m: crate::controls::Modifier) -> egui::Modifiers {
    use crate::controls::Modifier;
    egui::Modifiers {
        shift: m == Modifier::Shift,
        alt: m == Modifier::Alt,
        ctrl: m == Modifier::Ctrl,
        command: m == Modifier::Ctrl,
        ..Default::default()
    }
}

pub(super) fn key(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// The clip-local ruler above the loop strip, driven through real
/// pointer events.
mod editor_ruler {
    use super::*;

    /// Eight bars long, so a range has room to the right of the click.
    fn long_clip() -> MidiClip {
        let mut clip = MidiClip::new(1, "R".to_string());
        clip.notes.push(note(1, 60, 0.0, 32.0));
        clip
    }

    fn drag(h: &mut Harness, clip: &mut MidiClip, from: egui::Pos2, to: egui::Pos2) {
        h.frame(
            clip,
            vec![egui::Event::PointerMoved(from), button(true, from)],
        );
        h.frame(
            clip,
            vec![egui::Event::PointerMoved(from + egui::vec2(12.0, 0.0))],
        );
        h.frame(clip, vec![egui::Event::PointerMoved(to)]);
        h.frame(clip, vec![button(false, to)]);
    }

    fn click(h: &mut Harness, clip: &mut MidiClip, at: egui::Pos2, primary: bool) {
        let ev = |pressed| egui::Event::PointerButton {
            pos: at,
            button: if primary {
                egui::PointerButton::Primary
            } else {
                egui::PointerButton::Secondary
            },
            pressed,
            modifiers: egui::Modifiers::NONE,
        };
        h.frame(clip, vec![egui::Event::PointerMoved(at), ev(true)]);
        h.frame(clip, vec![ev(false)]);
    }

    /// The new ruler's row: the first height where a drag makes a range.
    fn ruler_y() -> f32 {
        (0..200)
            .step_by(2)
            .map(|y| y as f32)
            .find(|&y| {
                let mut h = Harness::new();
                let mut clip = long_clip();
                h.frame(&mut clip, Vec::new());
                drag(
                    &mut h,
                    &mut clip,
                    egui::pos2(300.0, y),
                    egui::pos2(500.0, y),
                );
                clip.play_range.is_some()
            })
            .expect("a drag on the ruler creates a range")
    }

    #[test]
    fn a_drag_on_the_ruler_creates_a_snapped_range_and_places_the_playhead_at_its_start() {
        let y = ruler_y();
        let mut h = Harness::new();
        let mut clip = long_clip();
        clip.editor_playhead = 5.0;
        h.frame(&mut clip, Vec::new());
        drag(
            &mut h,
            &mut clip,
            egui::pos2(300.0, y),
            egui::pos2(500.0, y),
        );
        let (start, end) = clip.play_range.expect("a range");
        assert!(end - start >= 1.0, "{start}..{end}");
        assert_eq!((start * 4.0).fract(), 0.0, "snapped: {start}");
        assert_eq!(clip.editor_playhead, start, "stopped: the playhead follows");
    }

    #[test]
    fn a_click_on_the_ruler_places_the_playhead_snapped() {
        let y = ruler_y();
        let mut h = Harness::new();
        let mut clip = long_clip();
        h.frame(&mut clip, Vec::new());
        click(&mut h, &mut clip, egui::pos2(437.0, y), true);
        assert!(clip.editor_playhead > 0.0);
        assert_eq!((clip.editor_playhead * 4.0).fract(), 0.0);
        assert_eq!(clip.play_range, None, "a click makes no range");
    }

    #[test]
    fn a_ruler_click_reports_its_snapped_beat_for_a_seek_only_while_something_plays() {
        let grid = SnapGrid::new(4, TimeSignature::COMMON);
        for (playing, expected) in [(true, Some(2.25)), (false, None)] {
            let mut playhead = 0.0;
            let click = crate::ui::RulerOutput {
                click_at: Some(2.3),
                ..Default::default()
            };
            let seek = apply_editor_ruler(
                click,
                &mut None,
                &mut playhead,
                None,
                grid,
                true,
                8.0,
                playing,
            );
            assert_eq!(seek, expected);
            assert_eq!(playhead, 2.25);
        }
    }

    #[test]
    fn comma_and_period_move_the_editor_playhead_a_bar_or_with_the_grid_key_a_grid_step() {
        let grid = holding(crate::controls::current().grid());
        let none = egui::Modifiers::NONE;
        // (start, key, modifiers, expected): 4/4, grid 1/4; the table is the main window's.
        for (start, key, mods, expected) in [
            (2.0, egui::Key::Comma, none, 0.0),
            (2.0, egui::Key::Period, grid, 2.25),
        ] {
            let mut h = Harness::new();
            let mut clip = long_clip();
            clip.editor_playhead = start;
            h.modifiers = mods;
            // Shift makes the logical key `<`: only the physical key says Comma.
            let event = egui::Event::Key {
                key: egui::Key::F20,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers: mods,
            };
            h.frame(&mut clip, vec![event]);
            assert_eq!(clip.editor_playhead, expected, "{key:?} from {start}");
        }
        // AZERTY: the physical M key, a note key, types a logical comma.
        let mut h = Harness::new();
        let mut clip = long_clip();
        clip.editor_playhead = 2.0;
        let event = egui::Event::Key {
            key: egui::Key::Comma,
            physical_key: Some(egui::Key::M),
            pressed: true,
            repeat: false,
            modifiers: none,
        };
        h.frame(&mut clip, vec![event]);
        assert_eq!(clip.editor_playhead, 2.0);
    }

    #[test]
    fn while_playing_the_keys_seek_from_the_playing_position_and_a_held_key_acts_once() {
        let mut h = Harness::new();
        let mut clip = long_clip();
        h.playing = true;
        h.playhead = Some(6.0);
        let comma = |repeat| egui::Event::Key {
            key: egui::Key::Comma,
            physical_key: Some(egui::Key::Comma),
            pressed: true,
            repeat,
            modifiers: egui::Modifiers::NONE,
        };
        let result = h.frame(&mut clip, vec![comma(false)]);
        assert_eq!(result.seek_to, Some(2.0));
        assert_eq!(clip.editor_playhead, 2.0);
        h.playhead = Some(10.0);
        assert_eq!(h.frame(&mut clip, vec![comma(true)]).seek_to, None);
        assert_eq!(clip.editor_playhead, 2.0, "the repeat did not jump");
    }

    #[test]
    fn a_right_click_on_the_band_removes_the_range_and_beside_it_does_not() {
        let y = ruler_y();
        let mut h = Harness::new();
        let mut clip = long_clip();
        h.frame(&mut clip, Vec::new());
        drag(
            &mut h,
            &mut clip,
            egui::pos2(300.0, y),
            egui::pos2(500.0, y),
        );
        click(&mut h, &mut clip, egui::pos2(850.0, y), false);
        assert!(clip.play_range.is_some(), "off the band nothing happens");
        click(&mut h, &mut clip, egui::pos2(400.0, y), false);
        assert_eq!(clip.play_range, None);
    }

    #[test]
    fn a_range_dragged_past_the_clip_end_stops_there() {
        let y = ruler_y();
        let mut h = Harness::new();
        let mut clip = MidiClip::new(1, "R".to_string());
        h.frame(&mut clip, Vec::new());
        let natural = clip.length_beats(TimeSignature::COMMON.bar_beats());
        drag(
            &mut h,
            &mut clip,
            egui::pos2(100.0, y),
            egui::pos2(890.0, y),
        );
        let (_, end) = clip.play_range.expect("a range");
        assert!(end <= natural, "{end} > {natural}");
    }

    #[test]
    fn the_loop_strip_below_still_sets_the_clip_loop_not_the_play_range() {
        let strip = ruler_y() + crate::RULER_HEIGHT + 7.0;
        let mut h = Harness::new();
        let mut clip = long_clip();
        h.frame(&mut clip, Vec::new());
        drag(
            &mut h,
            &mut clip,
            egui::pos2(8.0 + KEY_COL_WIDTH + 6.0, strip),
            egui::pos2(600.0, strip),
        );
        assert!(clip.loop_end > 0.0);
        assert_eq!(clip.play_range, None);
    }

    #[test]
    fn a_new_range_leaves_the_playhead_while_the_transport_plays() {
        let mut range = None;
        let mut playhead = 3.0;
        let out = crate::ui::RulerOutput {
            range: Some(crate::ui::RangeGesture {
                begin: false,
                range: crate::loop_range::LoopRange::new(1.0, 2.0),
                end: true,
            }),
            ..Default::default()
        };
        let grid = SnapGrid::new(4, TimeSignature::COMMON);
        let seek = apply_editor_ruler(out, &mut range, &mut playhead, None, grid, true, 8.0, true);
        assert_eq!(range, Some((1.0, 2.0)));
        assert_eq!(playhead, 3.0);
        assert_eq!(seek, None, "no click, no seek: playback runs on");
    }
}

/// The loop ruler's two handles, driven through real pointer drags.
mod loop_ruler {
    use super::*;

    /// The left margin, where an unset marker's handle waits: the
    /// panel margin, the key column, then the handle's radius.
    const MARGIN_X: f32 = 8.0 + KEY_COL_WIDTH + 6.0;

    fn drag(h: &mut Harness, clip: &mut MidiClip, from: egui::Pos2, to: egui::Pos2) {
        h.frame(
            clip,
            vec![egui::Event::PointerMoved(from), button(true, from)],
        );
        h.frame(
            clip,
            vec![egui::Event::PointerMoved(from + egui::vec2(12.0, 0.0))],
        );
        h.frame(clip, vec![egui::Event::PointerMoved(to)]);
        h.frame(clip, vec![button(false, to)]);
    }

    /// The ruler's row, found by dragging from the left margin at
    /// each height until one sets a loop end.
    fn ruler_y() -> f32 {
        (0..200)
            .step_by(2)
            .map(|y| y as f32)
            .find(|&y| {
                let mut h = Harness::new();
                let mut clip = MidiClip::new(1, "Loop".to_string());
                h.frame(&mut clip, Vec::new());
                drag(
                    &mut h,
                    &mut clip,
                    egui::pos2(MARGIN_X, y),
                    egui::pos2(600.0, y),
                );
                clip.loop_end > 0.0
            })
            .expect("a drag from the left margin of the ruler sets a loop end")
    }

    /// What the toolbar's undo does (`draw_toolbar`); the harness
    /// can't hold Ctrl.
    fn undo(clip: &mut MidiClip) {
        let current = UndoSnapshot {
            notes: Vec::clone(&clip.notes),
            selected: clip.selected_notes.clone(),
            loop_markers: Some(clip.loop_markers()),
            performance: None,
        };
        let prev = clip.history.undo(current).expect("an undo step");
        *clip.notes = prev.notes;
        if let Some((start, end)) = prev.loop_markers {
            clip.loop_start = start;
            clip.loop_end = end;
        }
    }

    #[test]
    fn loop_end_then_loop_start_from_the_left_margin_snapped_and_undoable() {
        let y = ruler_y();
        let mut h = Harness::new();
        let mut clip = MidiClip::new(1, "Loop".to_string());
        h.frame(&mut clip, Vec::new());
        drag(
            &mut h,
            &mut clip,
            egui::pos2(MARGIN_X, y),
            egui::pos2(600.0, y),
        );
        let end = clip.loop_end;
        assert!(end >= 1.0, "at least one beat: {end}");
        let step = 1.0 / clip.grid_division as f32;
        assert_eq!((end / step).fract(), 0.0, "snapped to the grid: {end}");
        assert_eq!(clip.loop_start, 0.0);

        // The darker start handle now waits on the same margin; drag
        // it far past the end: it stops a beat before it.
        drag(
            &mut h,
            &mut clip,
            egui::pos2(MARGIN_X, y),
            egui::pos2(880.0, y),
        );
        assert_eq!(clip.loop_end, end, "the end handle stays put");
        assert_eq!(clip.loop_start, end - 1.0, "one beat before the loop end");

        // One undo per marker drag, newest first.
        undo(&mut clip);
        assert_eq!(clip.loop_markers(), (0.0, end));
        undo(&mut clip);
        assert_eq!(clip.loop_markers(), (0.0, 0.0));
        assert!(!clip.history.can_undo(), "exactly one entry per drag");
    }
}

/// A clip with two notes placed by real clicks, one above the other
/// at x = 500 (rows at y = 200 and y = 260).
pub(super) fn two_clicked_notes(h: &mut Harness) -> MidiClip {
    let mut clip = MidiClip::new(1, "Drag".to_string());
    h.frame(&mut clip, Vec::new());
    for y in [200.0, 260.0] {
        let pos = egui::pos2(500.0, y);
        h.frame(
            &mut clip,
            vec![egui::Event::PointerMoved(pos), button(true, pos)],
        );
        h.frame(&mut clip, vec![button(false, pos)]);
    }
    assert_eq!(clip.notes.len(), 2, "both clicks must place a note");
    h.ons.borrow_mut().clear();
    clip
}

/// Grabs the note at (540, 200) and drags it three rows down.
pub(super) fn drag_down_from_upper_note(h: &mut Harness, clip: &mut MidiClip) {
    let from = egui::pos2(540.0, 200.0);
    h.frame(
        clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    let mut to = from;
    for _ in 0..6 {
        to += egui::vec2(0.0, 7.0);
        h.frame(clip, vec![egui::Event::PointerMoved(to)]);
    }
    h.frame(clip, vec![button(false, to)]);
}

fn pitches(clip: &MidiClip) -> Vec<u8> {
    clip.notes.iter().map(|n| n.note).collect()
}

/// Presses at `from`, moves to `to` over a few frames, releases.
pub(super) fn press_move_release(
    h: &mut Harness,
    clip: &mut MidiClip,
    from: egui::Pos2,
    to: egui::Pos2,
) {
    h.frame(
        clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    for t in [0.5, 1.0] {
        h.frame(
            clip,
            vec![egui::Event::PointerMoved(from + (to - from) * t)],
        );
    }
    h.frame(clip, vec![button(false, to)]);
}

/// A press and release at `at`, as one click.
fn click_at(h: &mut Harness, clip: &mut MidiClip, at: egui::Pos2) {
    h.frame(clip, vec![egui::Event::PointerMoved(at), button(true, at)]);
    h.frame(clip, vec![button(false, at)]);
}

/// Past egui's own 6 px click distance, short of the box threshold.
fn sloppy_click(h: &mut Harness, clip: &mut MidiClip, from: egui::Pos2) {
    press_move_release(h, clip, from, from + egui::vec2(7.0, 0.0));
}

/// The undo steps `clip` holds, counted by undoing them all.
pub(super) fn undo_depth(clip: &MidiClip) -> usize {
    let mut probe = clip.clone();
    let mut depth = 0;
    while probe.history.can_undo() {
        probe.step_history(crate::edit_history::UndoStep::Undo);
        depth += 1;
    }
    depth
}

#[test]
fn a_short_drag_on_empty_space_is_still_a_click() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    sloppy_click(&mut h, &mut clip, egui::pos2(300.0, 320.0));
    assert_eq!(clip.notes.len(), 3, "the sloppy click places a note");
}

#[test]
fn a_short_drag_on_empty_space_with_a_selection_only_deselects() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    sloppy_click(&mut h, &mut clip, egui::pos2(300.0, 320.0));
    assert_eq!(clip.notes.len(), 2, "the sloppy click places nothing");
    assert!(clip.selected_notes.is_empty(), "it clears the selection");
}

#[test]
fn in_edit_with_two_notes_selected_a_click_on_empty_space_only_deselects_and_takes_no_undo_step() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    let depth = undo_depth(&clip);
    click_at(&mut h, &mut clip, egui::pos2(300.0, 320.0));
    assert_eq!(clip.notes.len(), 2, "no note placed");
    assert!(clip.selected_notes.is_empty(), "the selection is gone");
    assert_eq!(undo_depth(&clip), depth, "the undo history is untouched");
    assert!(h.ons.borrow().is_empty(), "nothing auditioned");
}

#[test]
fn a_second_click_on_empty_space_after_deselecting_two_notes_places_a_note() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    let empty = egui::pos2(300.0, 320.0);
    click_at(&mut h, &mut clip, empty);
    assert_eq!(clip.notes.len(), 2, "the first click places nothing");
    click_at(&mut h, &mut clip, empty);
    assert_eq!(clip.notes.len(), 3, "the second click places the note");
}

#[test]
fn in_edit_with_one_note_selected_a_click_on_empty_space_places_a_note_at_once() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    click_at(&mut h, &mut clip, egui::pos2(540.0, 200.0));
    assert_eq!(clip.selected_notes.len(), 1);
    let old = *clip.selected_notes.iter().next().unwrap();
    let depth = undo_depth(&clip);
    click_at(&mut h, &mut clip, egui::pos2(300.0, 320.0));
    assert_eq!(clip.notes.len(), 3, "the one click places the note");
    assert!(
        !clip.selected_notes.contains(&old),
        "the old note is deselected"
    );
    assert!(
        clip.selected_notes.is_empty(),
        "the new note is not selected"
    );
    assert_eq!(undo_depth(&clip), depth + 1, "one undo step");
}

#[test]
fn in_edit_with_one_note_selected_and_the_selection_modifier_held_a_click_still_places_a_note() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    click_at(&mut h, &mut clip, egui::pos2(540.0, 200.0));
    assert_eq!(clip.selected_notes.len(), 1);
    h.modifiers = holding(crate::controls::current().select());
    click_at(&mut h, &mut clip, egui::pos2(300.0, 320.0));
    assert_eq!(clip.notes.len(), 3, "the click places the note");
    assert!(
        clip.selected_notes.is_empty(),
        "as before, the selection is dropped"
    );
}

#[test]
fn with_nothing_selected_the_first_click_on_empty_space_places_a_note() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    assert!(clip.selected_notes.is_empty());
    let depth = undo_depth(&clip);
    click_at(&mut h, &mut clip, egui::pos2(300.0, 320.0));
    assert_eq!(clip.notes.len(), 3);
    assert_eq!(undo_depth(&clip), depth + 1, "one undo step for the note");
}

#[test]
fn with_the_selection_modifier_held_a_click_on_empty_space_still_clears_and_places_a_note() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    click_at(&mut h, &mut clip, egui::pos2(540.0, 200.0));
    h.modifiers = holding(crate::controls::current().select());
    click_at(&mut h, &mut clip, egui::pos2(300.0, 320.0));
    assert_eq!(clip.notes.len(), 3, "placed in the same click");
    assert!(clip.selected_notes.is_empty());
}

#[test]
fn a_click_on_a_note_with_another_note_selected_selects_the_clicked_note() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let upper = clip.notes[0].id;
    let lower = clip.notes[1].id;
    click_at(&mut h, &mut clip, egui::pos2(540.0, 200.0));
    click_at(&mut h, &mut clip, egui::pos2(540.0, 260.0));
    assert_eq!(clip.notes.len(), 2);
    assert_eq!(
        clip.selected_notes.iter().copied().collect::<Vec<_>>(),
        vec![lower]
    );
    assert_ne!(upper, lower);
}

#[test]
fn a_long_drag_on_empty_space_box_selects() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    press_move_release(
        &mut h,
        &mut clip,
        egui::pos2(450.0, 180.0),
        egui::pos2(600.0, 280.0),
    );
    assert_eq!(clip.notes.len(), 2, "a box-select places nothing");
    assert_eq!(clip.selected_notes.len(), 2, "both notes caught");
}

#[test]
fn dragging_one_note_auditions_it() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let before = pitches(&clip);
    drag_down_from_upper_note(&mut h, &mut clip);
    let after = pitches(&clip);
    assert_ne!(before[0], after[0], "the grabbed note must move");
    assert_eq!(before[1], after[1], "the other note stays put");
    assert!(!h.ons.borrow().is_empty(), "a lone moved note rings");
}

#[test]
fn arrow_up_rings_a_lone_selected_note_but_not_a_group() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    let before = pitches(&clip);
    h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
    assert_eq!(pitches(&clip)[0], before[0] + 1, "the group moved");
    assert!(h.ons.borrow().is_empty(), "a transposed group stays silent");

    clip.selected_notes = [clip.notes[0].id].into_iter().collect();
    h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
    assert_eq!(h.ons.borrow().len(), 1, "a lone transposed note rings");
}

#[test]
fn the_grid_modifier_nudges_notes_by_a_fine_step_and_plain_by_the_grid() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    clip.selected_notes = [clip.notes[0].id].into_iter().collect();
    let start = clip.notes[0].start_beat;
    h.frame(&mut clip, vec![key(egui::Key::ArrowRight)]);
    let grid = 1.0 / clip.grid_division as f32;
    assert!((clip.notes[0].start_beat - (start + grid)).abs() < 1e-5);

    let start = clip.notes[0].start_beat;
    h.modifiers = holding(crate::controls::current().grid());
    h.frame(&mut clip, vec![key(egui::Key::ArrowRight)]);
    let fine = crate::span_edit::FINE_NUDGE_BEATS as f32;
    assert!((clip.notes[0].start_beat - (start + fine)).abs() < 1e-5);
}

#[test]
fn dragging_a_selection_of_several_notes_stays_silent() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    let before = pitches(&clip);
    drag_down_from_upper_note(&mut h, &mut clip);
    let after = pitches(&clip);
    assert!(
        before.iter().zip(&after).all(|(b, a)| b != a),
        "both selected notes must move"
    );
    assert!(h.ons.borrow().is_empty(), "a moved group must not ring");
}

#[test]
fn held_key_pitch_follows_the_pointer_only_on_the_visible_keys() {
    let keys = egui::Rect::from_min_max(egui::pos2(0.0, 100.0), egui::pos2(44.0, 300.0));
    // The column's own top (scrolled away above) is at y = 0.
    let at =
        |x: f32, y: f32| held_key_pitch(PitchAxis::Piano, true, Some(egui::pos2(x, y)), keys, 0.0);
    assert_eq!(at(10.0, 100.0), Some(HIGH_NOTE - 7));
    assert_eq!(at(10.0, 100.0 + ROW_H), Some(HIGH_NOTE - 8));
    assert_eq!(at(60.0, 150.0), None, "right of the keys: released");
    assert_eq!(at(10.0, 50.0), None, "scrolled out of view");
    assert_eq!(
        held_key_pitch(
            PitchAxis::Piano,
            false,
            Some(egui::pos2(10.0, 150.0)),
            keys,
            0.0
        ),
        None,
        "not pressed on the keys"
    );
    assert_eq!(
        held_key_pitch(PitchAxis::Piano, true, None, keys, 0.0),
        None
    );
}

/// Press, glide down two keys, slide off, release: each frame reports
/// the key under the pointer, and no note is added or moved -- even
/// right after a note drag, whose state must not replay here.
#[test]
fn clicking_and_gliding_on_the_key_column_holds_the_key_under_the_pointer() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    drag_down_from_upper_note(&mut h, &mut clip);
    let notes_before = Vec::clone(&clip.notes);

    let press = egui::pos2(20.0, 200.0);
    let first = h
        .frame(
            &mut clip,
            vec![egui::Event::PointerMoved(press), button(true, press)],
        )
        .held_piano_key
        .expect("a pressed key is held");
    let lower = press + egui::vec2(0.0, ROW_H);
    let r = h.frame(&mut clip, vec![egui::Event::PointerMoved(lower)]);
    assert_eq!(r.held_piano_key, Some(first - 1), "gliding down a row");
    let lower2 = lower + egui::vec2(0.0, ROW_H);
    let r = h.frame(&mut clip, vec![egui::Event::PointerMoved(lower2)]);
    assert_eq!(r.held_piano_key, Some(first - 2));
    let off = egui::pos2(600.0, lower2.y);
    let r = h.frame(&mut clip, vec![egui::Event::PointerMoved(off)]);
    assert_eq!(r.held_piano_key, None, "sliding off the keys releases");
    let r = h.frame(&mut clip, vec![button(false, off)]);
    assert_eq!(r.held_piano_key, None);

    let back = egui::pos2(20.0, 300.0);
    let r = h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(back), button(true, back)],
    );
    assert!(r.held_piano_key.is_some());
    let r = h.frame(&mut clip, vec![button(false, back)]);
    assert_eq!(r.held_piano_key, None, "releasing on the key releases it");

    assert_eq!(clip.notes.len(), notes_before.len(), "keys add no notes");
    for (a, b) in clip.notes.iter().zip(&notes_before) {
        assert_eq!(
            (a.note, a.start_beat),
            (b.note, b.start_beat),
            "nor move them"
        );
    }
    // Beside the grid its Ctrl+wheel still zooms, and a middle-drag from the grid still pans.
    let grid = |h: &Harness| super::performance_pane::GEOMETRY.get(&h.ctx, "note_grid");
    let at = egui::pos2(grid(&h).left() - 5.0, 300.0);
    let (bars, top) = (clip.visible_bars, grid(&h).top());
    h.modifiers = egui::Modifiers::CTRL | egui::Modifiers::COMMAND;
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(at), alt_notch(true)],
    );
    assert!(clip.visible_bars < bars, "zoomed");
    h.modifiers = egui::Modifiers::NONE;
    clip.scroll_beats = 8.0;
    let from = at + egui::vec2(100.0, 0.0);
    let middle = |pos, pressed| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Middle,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(from), middle(from, true)],
    );
    let to = at + egui::vec2(-20.0, 60.0);
    h.frame(&mut clip, vec![egui::Event::PointerMoved(to)]);
    h.frame(&mut clip, Vec::new());
    assert!(clip.scroll_beats > 8.0, "panned in time");
    assert!(grid(&h).top() > top, "and in pitch");
    // A drag pressed on the performance pane is the pane's, even out over the grid.
    clip.show_performance_pane = true;
    h.frame(&mut clip, vec![middle(to, false)]);
    h.frame(&mut clip, Vec::new());
    let on_pane = super::performance_pane::GEOMETRY
        .get(&h.ctx, "pane")
        .center();
    let (beats, top) = (clip.scroll_beats, grid(&h).top());
    let press = vec![egui::Event::PointerMoved(on_pane), middle(on_pane, true)];
    h.frame(&mut clip, press);
    h.frame(&mut clip, vec![egui::Event::PointerMoved(from)]);
    h.frame(&mut clip, Vec::new());
    assert_eq!((clip.scroll_beats, grid(&h).top()), (beats, top));
}

#[test]
fn delete_and_backspace_each_remove_the_selection_in_one_undo_step() {
    for k in [egui::Key::Delete, egui::Key::Backspace] {
        let mut h = Harness::new();
        let mut clip = MidiClip::new(1, "Del".to_string());
        *clip.notes = vec![
            note(1, 60, 0.0, 1.0),
            note(2, 64, 0.0, 1.0),
            note(3, 67, 1.0, 1.0),
        ];
        clip.selected_notes = [1u64, 2].into_iter().collect();
        h.frame(&mut clip, Vec::new());
        h.frame(&mut clip, vec![key(k)]);
        let left: Vec<u64> = clip.notes.iter().map(|n| n.id).collect();
        assert_eq!(left, vec![3], "{k:?} deletes the selected notes");
        let current = UndoSnapshot {
            notes: Vec::clone(&clip.notes),
            selected: clip.selected_notes.clone(),
            loop_markers: Some(clip.loop_markers()),
            performance: None,
        };
        let restored = clip.history.undo(current).expect("one undo step");
        assert_eq!(restored.notes.len(), 3, "{k:?}: one undo restores both");
        assert!(!clip.history.can_undo());
    }
}

#[test]
fn alt_v_steps_the_ghost_notes_the_way_a_click_does() {
    let mut h = Harness::new();
    let mut clip = MidiClip::new(1, "Ghost".to_string());
    h.frame(&mut clip, Vec::new());
    h.modifiers = egui::Modifiers::ALT;
    for want in [GhostNotes::Expand, GhostNotes::Off, GhostNotes::On] {
        h.frame(&mut clip, vec![key(egui::Key::V)]);
        h.frame(&mut clip, Vec::new());
        assert_eq!(clip.ghost_notes, want);
    }
}

#[test]
fn alt_s_toggles_snap_but_not_ctrl_shift_s_nor_while_typing() {
    let mut h = Harness::new();
    let mut clip = MidiClip::new(1, "Snap".to_string());
    // A press then its release: egui reads a second press of a key
    // it still thinks is held as a repeat.
    let chord = |modifiers: egui::Modifiers| {
        let press = |pressed| egui::Event::Key {
            key: egui::Key::S,
            physical_key: Some(egui::Key::S),
            pressed,
            repeat: false,
            modifiers,
        };
        vec![press(true), press(false)]
    };
    h.frame(&mut clip, Vec::new());
    assert!(h.snap_enabled);
    h.frame(
        &mut clip,
        chord(egui::Modifiers::COMMAND | egui::Modifiers::SHIFT),
    );
    assert!(h.snap_enabled, "Ctrl+Shift+S is Save As, not snap");
    h.frame(&mut clip, chord(egui::Modifiers::ALT));
    assert!(!h.snap_enabled, "Alt+S turns snap off");
    h.frame(&mut clip, chord(egui::Modifiers::ALT));
    assert!(h.snap_enabled, "and back on");
    h.focus_name(&mut clip);
    h.frame(&mut clip, chord(egui::Modifiers::ALT));
    assert!(h.snap_enabled, "not while the name field has the keyboard");
}

#[test]
fn backspace_while_typing_the_name_leaves_the_notes_alone() {
    let mut h = Harness::new();
    let mut clip = MidiClip::new(1, "Typing".to_string());
    *clip.notes = vec![note(1, 60, 0.0, 1.0)];
    clip.selected_notes = [1u64].into_iter().collect();
    h.focus_name(&mut clip);
    h.frame(&mut clip, vec![key(egui::Key::Backspace)]);
    h.frame(&mut clip, vec![key(egui::Key::Delete)]);
    assert_eq!(clip.notes.len(), 1, "the keys edit the name, not the notes");
}

/// A generator clip's notes are its renderer's: handing one to the piano
/// roll is a bug the debug build refuses.
#[test]
#[cfg(debug_assertions)]
#[should_panic(expected = "the piano roll got a generator clip")]
fn the_piano_roll_refuses_a_generator_clip() {
    let mut clip = MidiClip::new(1, "Gen".to_string());
    clip.generator = Some(crate::midi_generator::GeneratorKind::Schrittmacher.init());
    Harness::new().frame(&mut clip, Vec::new());
}

/// The rects the panel paints for `clip` in a real frame (the second pass, after layout).
fn painted_rects(clip: &mut MidiClip) -> Vec<egui::epaint::RectShape> {
    let ctx = crate::fonts::context();
    let mut snap_enabled = true;
    let mut rects = Vec::new();
    for _ in 0..2 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 700.0),
            )),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_panel(
                    ui,
                    clip,
                    TimeSignature::COMMON,
                    &[],
                    None,
                    EditorTime::default(),
                    None,
                    120.0,
                    &[],
                    &[],
                    4,
                    None,
                    crate::computer_keyboard::DEFAULT_KEY,
                    &mut snap_enabled,
                    &mut EditTool::Edit,
                    |_note: u8| false,
                );
            });
        });
        rects = out
            .shapes
            .into_iter()
            .filter_map(|s| match s.shape {
                egui::Shape::Rect(r) => Some(r),
                _ => None,
            })
            .collect();
    }
    rects
}

/// A velocity-127 note, whose fill is near-white and so identifies its rect in the shapes.
fn loud_clip(selected: bool) -> MidiClip {
    let mut clip = MidiClip::new(1, "Keys".to_string());
    let mut loud = note(1, 60, 0.0, 1.0);
    loud.velocity = 127;
    *clip.notes = vec![loud];
    if selected {
        clip.selected_notes = [1].into_iter().collect();
    }
    clip
}

#[test]
fn a_selected_note_keeps_its_velocity_fill() {
    let rects = painted_rects(&mut loud_clip(true));
    let filled = rects
        .iter()
        .find(|r| r.fill == crate::ui::widgets::level_top(crate::theme::palette().clip_fill))
        .expect("a selected velocity-127 note is filled near-white");
    assert!(
        rects
            .iter()
            .any(|r| r.rect == filled.rect
                && r.stroke.color == crate::theme::palette().selection_stroke),
        "and outlined as selected"
    );
}

#[test]
fn the_outline_never_draws_outside_the_note() {
    let rects = painted_rects(&mut loud_clip(false));
    let filled = rects
        .iter()
        .find(|r| r.fill == crate::ui::widgets::level_top(crate::theme::palette().clip_fill))
        .expect("the note is filled");
    let outline = rects
        .iter()
        .find(|r| r.rect == filled.rect && r.stroke.width > 0.0)
        .expect("and outlined");
    assert_eq!(outline.stroke_kind, egui::StrokeKind::Inside);
    assert_eq!(outline.stroke.width, crate::theme::BORDER_WIDTH);
}

#[test]
fn a_selected_note_is_outlined_near_white_and_an_unselected_one_in_the_accent() {
    let palette = crate::theme::palette();
    for (selected, colour) in [(true, palette.selection_stroke), (false, palette.clip_fill)] {
        let rects = painted_rects(&mut loud_clip(selected));
        let filled = rects
            .iter()
            .find(|r| r.fill == crate::ui::widgets::level_top(crate::theme::palette().clip_fill))
            .expect("the note is filled");
        assert!(
            rects
                .iter()
                .any(|r| r.rect == filled.rect && r.stroke.color == colour),
            "selected {selected}: outline colour"
        );
    }
}

/// The keys of the scheme's value drag held down, whatever the scheme and desktop.
pub(super) fn value_mods() -> egui::Modifiers {
    let keys = crate::controls::current().value_keys();
    egui::Modifiers {
        shift: keys.contains("Shift"),
        alt: keys.contains("Alt"),
        ctrl: keys.contains("Ctrl"),
        command: keys.contains("Ctrl"),
        ..Default::default()
    }
}

fn velocities(clip: &MidiClip) -> Vec<u8> {
    clip.notes.iter().map(|n| n.velocity).collect()
}

/// A value drag from the upper note (540, 200) by `by`, the value keys held.
fn value_drag(h: &mut Harness, clip: &mut MidiClip, by: egui::Vec2) {
    h.modifiers = value_mods();
    let from = egui::pos2(540.0, 200.0);
    press_move_release(h, clip, from, from + by);
    h.modifiers = egui::Modifiers::NONE;
}

#[test]
fn ctrl_shift_drag_on_a_note_sets_velocity_not_copies() {
    // Alt with the mouse reserved: the value drag is the Ctrl+Shift chord, which used to be a
    // copy-drag that ignored the grid.
    crate::controls::with_scheme(crate::controls::Controls::default(), || {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        let pitches_before = pitches(&clip);
        value_drag(&mut h, &mut clip, egui::vec2(0.0, -20.0));
        assert_eq!(clip.notes.len(), 2, "no copy was made");
        assert_eq!(pitches(&clip), pitches_before, "and nothing moved");
        assert_eq!(
            velocities(&clip),
            vec![110, 100],
            "20 px up is +10, on the grabbed note"
        );
        assert_eq!(clip.lower_lane, LowerLane::Velocity);
    });
}

#[test]
fn a_value_drag_moves_the_selection_by_one_delta() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    clip.notes[1].velocity = 120;
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    value_drag(&mut h, &mut clip, egui::vec2(0.0, -20.0));
    assert_eq!(
        velocities(&clip),
        vec![110, 127],
        "+10 each, clamped per note"
    );
    let top = clip.history.peek_undo().expect("one undo step");
    assert_eq!(top.notes.len(), 2);
    let restored = clip.history.undo(top.clone()).expect("undoes");
    assert_eq!(
        restored
            .notes
            .iter()
            .map(|n| n.velocity)
            .collect::<Vec<_>>(),
        vec![100, 120],
        "one undo restores both"
    );
}

#[test]
fn the_lower_lane_follows_the_value_drag_axis() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    clip.lower_lane = LowerLane::Release;
    value_drag(&mut h, &mut clip, egui::vec2(0.0, 20.0));
    assert_eq!(
        clip.lower_lane,
        LowerLane::Velocity,
        "up / down is velocity"
    );
    assert_eq!(clip.notes[0].velocity, 90);

    value_drag(&mut h, &mut clip, egui::vec2(40.0, 0.0));
    let pan = LowerLane::Expression(NoteExpressionKind::Pan);
    assert_eq!(clip.lower_lane, pan, "left / right is pan");
    assert!((clip.notes[0].expression(NoteExpressionKind::Pan) - 0.5).abs() < 1e-4);
    assert_eq!(
        clip.notes[0].velocity, 90,
        "the sideways drag left velocity alone"
    );
}

#[test]
fn escape_cancels_a_value_drag() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let steps_before = clip.history.peek_undo().map(|s| s.notes.len());
    h.modifiers = value_mods();
    let from = egui::pos2(540.0, 200.0);
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    let to = from + egui::vec2(0.0, -30.0);
    h.frame(&mut clip, vec![egui::Event::PointerMoved(to)]);
    assert_eq!(clip.notes[0].velocity, 115, "the drag was live");
    h.frame(&mut clip, vec![key(egui::Key::Escape)]);
    h.frame(&mut clip, vec![button(false, to)]);
    assert_eq!(velocities(&clip), vec![100, 100], "restored");
    assert_eq!(
        clip.history.peek_undo().map(|s| s.notes.len()),
        steps_before,
        "and no undo step was added"
    );
}

/// Runs `f` under a scheme where Alt with the mouse works, so Alt is the velocity wheel's key.
pub(super) fn alt_usable<R>(f: impl FnOnce() -> R) -> R {
    crate::controls::with_scheme(
        crate::controls::Controls::preset_with(crate::controls::Preset::Slimphonic, true),
        f,
    )
}

pub(super) fn alt_notch(up: bool) -> egui::Event {
    egui::Event::MouseWheel {
        unit: egui::MouseWheelUnit::Line,
        phase: egui::TouchPhase::Move,
        delta: egui::vec2(0.0, if up { 1.0 } else { -1.0 }),
        modifiers: egui::Modifiers {
            alt: true,
            ..Default::default()
        },
    }
}

#[test]
fn alt_wheel_over_a_note_changes_velocity_and_does_not_scroll() {
    alt_usable(|| {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        let over = egui::pos2(540.0, 200.0);
        h.frame(&mut clip, vec![egui::Event::PointerMoved(over)]);
        h.modifiers = egui::Modifiers {
            alt: true,
            ..Default::default()
        };
        // A view that scrolled under the wheel would carry the note away from the pointer, so
        // the later notches would miss it.
        for _ in 0..3 {
            h.frame(&mut clip, vec![alt_notch(true)]);
        }
        assert_eq!(
            velocities(&clip),
            vec![115, 100],
            "+5 a notch, the note alone"
        );
        let top = clip.history.peek_undo().expect("an undo step").clone();
        let restored = clip.history.undo(top).expect("undoes");
        assert_eq!(
            restored
                .notes
                .iter()
                .map(|n| n.velocity)
                .collect::<Vec<_>>(),
            vec![100, 100],
            "the three notches were one step"
        );
        h.modifiers.shift = true;
        h.frame(&mut clip, vec![alt_notch(false)]);
        assert_eq!(velocities(&clip), vec![114, 100], "1 with the fine key");

        clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
        h.modifiers.shift = false;
        h.frame(&mut clip, vec![alt_notch(true)]);
        assert_eq!(
            velocities(&clip),
            vec![119, 105],
            "a selected note moves its selection"
        );
    });
}

#[test]
fn shift_wheel_over_a_note_changes_velocity_when_alt_is_reserved() {
    let scheme = crate::controls::Controls::preset_with(crate::controls::Preset::Slimphonic, false);
    if scheme.alt_press_usable() {
        return; // this desktop lets Alt through, so Alt is the key (the test above)
    }
    crate::controls::with_scheme(scheme, || {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        let over = egui::pos2(540.0, 200.0);
        h.frame(&mut clip, vec![egui::Event::PointerMoved(over)]);
        let shift = egui::Modifiers {
            shift: true,
            ..Default::default()
        };
        h.modifiers = shift;
        // egui hands a Shift + wheel over as an x delta.
        let notch = |up: bool| egui::Event::MouseWheel {
            unit: egui::MouseWheelUnit::Line,
            phase: egui::TouchPhase::Move,
            delta: egui::vec2(if up { 1.0 } else { -1.0 }, 0.0),
            modifiers: shift,
        };
        for _ in 0..3 {
            h.frame(&mut clip, vec![notch(true)]);
        }
        assert_eq!(
            velocities(&clip),
            vec![115, 100],
            "+5 a notch, no fine step"
        );
        h.modifiers = egui::Modifiers::NONE;
        h.frame(&mut clip, vec![alt_notch(true)]);
        assert_eq!(velocities(&clip), vec![115, 100], "Alt is not the key here");
    });
}

#[test]
fn escape_mid_value_drag_cancels_without_closing_the_editor() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    h.modifiers = value_mods();
    let from = egui::pos2(540.0, 200.0);
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(from + egui::vec2(0.0, -30.0))],
    );
    h.frame(&mut clip, vec![key(egui::Key::Escape)]);
    assert_eq!(velocities(&clip), vec![100, 100], "the drag was cancelled");
    assert!(!h.escape_reported, "and Escape was spent on it");
}

/// Two quick clicks at `at`, a frame apart each.
fn double_click(h: &mut Harness, clip: &mut MidiClip, at: egui::Pos2) {
    h.frame(clip, vec![egui::Event::PointerMoved(at)]);
    for _ in 0..2 {
        h.frame(clip, vec![button(true, at)]);
        h.frame(clip, vec![button(false, at)]);
    }
}

fn with_double_click(action: crate::controls::NoteDoubleClick, f: impl FnOnce()) {
    let mut scheme = crate::controls::Controls::default();
    scheme.set_note_double_click(action);
    crate::controls::with_scheme(scheme, f);
}

#[test]
fn double_click_on_a_note_deletes_it_in_one_undo_step() {
    with_double_click(crate::controls::NoteDoubleClick::Delete, || {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        let before = Vec::clone(&clip.notes);
        let gone = before[0].id;
        double_click(&mut h, &mut clip, egui::pos2(540.0, 200.0));
        assert_eq!(clip.notes.len(), 1, "only the double-clicked note goes");
        assert_ne!(clip.notes[0].id, gone);
        let top = clip.history.peek_undo().expect("an undo step").clone();
        let restored = clip.history.undo(top).expect("undoes");
        assert_eq!(restored.notes, before, "one undo brings it back unmoved");
    });
}

#[test]
fn double_click_on_a_note_does_nothing_in_the_default_scheme() {
    with_double_click(crate::controls::NoteDoubleClick::Nothing, || {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        let before = clip.notes.clone();
        double_click(&mut h, &mut clip, egui::pos2(540.0, 200.0));
        assert_eq!(clip.notes, before);
    });
}

#[test]
fn double_click_on_empty_space_leaves_one_new_note() {
    with_double_click(crate::controls::NoteDoubleClick::Delete, || {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        double_click(&mut h, &mut clip, egui::pos2(300.0, 320.0));
        assert_eq!(clip.notes.len(), 3, "the first click's note stays");
    });
}

/// Draws the panel into `size` of a larger screen, so anything past the window's bottom is still
/// painted (and found), twice (the second frame has settled sizes). Returns the lowest painted
/// bottom (each shape cut to its clip) and the bottom of the space the panel used.
fn panel_bottoms(lane: LowerLane, size: egui::Vec2) -> (f32, f32) {
    let ctx = crate::fonts::context();
    let mut clip = MidiClip::new(1, "fit".into());
    clip.lower_lane = lane;
    let mut snap = true;
    let mut used_bottom = 0.0;
    let mut shapes = Vec::new();
    for frame in 0..2 {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1000.0, 1000.0),
            )),
            time: Some(frame as f64 * 0.05),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
            let window = egui::Rect::from_min_size(egui::Pos2::ZERO, size);
            let used = ui.scope_builder(egui::UiBuilder::new().max_rect(window), |ui| {
                draw_panel(
                    ui,
                    &mut clip,
                    TimeSignature::COMMON,
                    &[],
                    None,
                    EditorTime::default(),
                    None,
                    120.0,
                    &[],
                    &[],
                    4,
                    None,
                    crate::computer_keyboard::DEFAULT_KEY,
                    &mut snap,
                    &mut EditTool::Edit,
                    |_| false,
                );
            });
            used_bottom = used.response.rect.bottom();
        });
        shapes = out.shapes;
    }
    let lowest = shapes
        .iter()
        .map(|s| {
            s.shape
                .visual_bounding_rect()
                .bottom()
                .min(s.clip_rect.bottom())
        })
        .fold(0.0, f32::max);
    (lowest, used_bottom)
}

fn every_lower_lane() -> Vec<LowerLane> {
    use crate::midi_clip::NoteExpressionKind::{Pan, Tuning};
    vec![
        LowerLane::Velocity,
        LowerLane::Release,
        LowerLane::Expression(Pan),
        LowerLane::Expression(Tuning),
        LowerLane::Automation(MidiAutomationTarget::PitchBend),
        LowerLane::Automation(MidiAutomationTarget::Cc(11)),
    ]
}

#[test]
fn every_lower_lane_and_its_row_fit_inside_the_window() {
    for size in [WINDOW_SIZE, egui::vec2(700.0, 420.0)] {
        for lane in every_lower_lane() {
            let (lowest, _) = panel_bottoms(lane, size);
            assert!(
                lowest <= size.y + 0.5,
                "{lane:?} at {size:?}: painted down to {lowest}"
            );
        }
    }
}

#[test]
fn the_note_grid_gets_the_rest_of_the_height() {
    for size in [WINDOW_SIZE, egui::vec2(700.0, 420.0)] {
        for lane in every_lower_lane() {
            let (_, used) = panel_bottoms(lane, size);
            assert!(
                (used - size.y).abs() <= 1.0,
                "{lane:?} at {size:?}: the panel used down to {used}"
            );
        }
    }
}

/// The notes' generation is what `publish_midi_notes` keys on: a frame that edits nothing must
/// leave it alone, or every open piano roll rebuilds the notes each frame.
#[test]
fn an_open_piano_roll_without_edits_does_not_rebuild_the_notes() {
    let mut h = Harness::new();
    let mut clip = MidiClip::new(1, "R".to_string());
    clip.notes.push(note(1, 60, 0.0, 1.0));
    clip.notes.push(note(2, 64, 1.0, 1.0));
    clip.selected_notes = [1u64].into_iter().collect();
    h.frame(&mut clip, vec![]);
    let generation = clip.notes.generation();
    for _ in 0..20 {
        h.frame(&mut clip, vec![]);
    }
    assert_eq!(clip.notes.generation(), generation);
}

/// A drag's frames: press at `from`, then each pointer position in `moves`, each one frame.
/// Returns the notes' generation after the press and after every move.
fn drag_generations(
    h: &mut Harness,
    clip: &mut MidiClip,
    from: egui::Pos2,
    moves: &[egui::Pos2],
) -> Vec<u64> {
    h.frame(
        clip,
        vec![egui::Event::PointerMoved(from), button(true, from)],
    );
    let mut generations = vec![clip.notes.generation()];
    for to in moves {
        h.frame(clip, vec![egui::Event::PointerMoved(*to)]);
        generations.push(clip.notes.generation());
    }
    generations
}

/// How many times the generation changed along `generations`.
fn bumps(generations: &[u64]) -> usize {
    generations.windows(2).filter(|w| w[0] != w[1]).count()
}

#[test]
fn a_move_drag_writes_the_notes_only_when_the_snapped_result_changes() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let from = egui::pos2(540.0, 200.0);
    let small = from + egui::vec2(0.0, 5.0); // under half a row
    let one_row = from + egui::vec2(0.0, ROW_H);
    let two_rows = from + egui::vec2(0.0, 2.0 * ROW_H);
    let mut moves = vec![small; 3];
    moves.extend([one_row; 9]);
    moves.extend([two_rows; 4]);
    let g = drag_generations(&mut h, &mut clip, from, &moves);
    assert_eq!(bumps(&g[..4]), 0, "a sub-step drag changes nothing");
    assert_eq!(
        bumps(&g[3..13]),
        1,
        "one row is one write, held still adds none"
    );
    assert_eq!(bumps(&g[12..]), 1, "the next row is one more");
}

#[test]
fn a_move_drag_still_ends_where_it_did_and_takes_one_undo_step() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let depth = undo_depth(&clip);
    let before = pitches(&clip);
    drag_down_from_upper_note(&mut h, &mut clip);
    assert_eq!(undo_depth(&clip), depth + 1);
    assert_eq!(pitches(&clip)[0], before[0] - 3, "three rows down");
}

#[test]
fn a_mostly_sideways_drag_also_changes_the_pitch_and_a_pitch_drag_keeps_a_played_start() {
    let from = egui::pos2(540.0, 200.0);
    let dragged = |h: &mut Harness, clip: &mut MidiClip, by: egui::Vec2| {
        let before = (clip.notes[0].note, clip.notes[0].start_beat);
        press_move_release(h, clip, from, from + by);
        let (note, start) = (clip.notes[0].note, clip.notes[0].start_beat);
        (i32::from(note) - i32::from(before.0), start - before.1)
    };
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let (rows, beats) = dragged(&mut h, &mut clip, egui::vec2(-200.0, ROW_H));
    assert_eq!(rows, -1, "one row down");
    assert!(beats < 0.0, "and earlier");
    // Off the grid as it was played: a few points sideways are no move in time.
    let mut clip = two_clicked_notes(&mut h);
    clip.notes_mut()[0].start_beat += 0.03;
    assert_eq!(
        dragged(&mut h, &mut clip, egui::vec2(3.0, ROW_H)),
        (-1, 0.0)
    );
}

/// A note on pitch 69 from beat 2 for 4 beats, with `curves` (kind, (offset, value) points).
fn curved_clip(curves: &[(NoteExpressionKind, &[(f32, f32)])]) -> MidiClip {
    use crate::midi_clip::{ExpressionPoint, NoteExpression};
    let mut clip = MidiClip::new(1, "Curves".to_string());
    let mut n = note(1, 69, 2.0, 4.0);
    n.expressions = curves
        .iter()
        .map(|(kind, points)| NoteExpression {
            kind: *kind,
            points: points
                .iter()
                .map(|&(offset_beats, value)| ExpressionPoint {
                    offset_beats,
                    value,
                })
                .collect(),
        })
        .collect();
    clip.notes.push(n);
    clip
}

#[test]
fn a_left_edge_resize_keeps_a_rhythm_in_place_and_one_drag_in_and_out_loses_nothing() {
    const POINTS: &[(f32, f32)] = &[(0.0, 0.2), (1.0, 0.6), (2.0, 0.9)];
    let ctx = egui::Context::default();
    let mut clip = curved_clip(&[(NoteExpressionKind::Pressure, POINTS)]);
    let frame = |events: Vec<egui::Event>, clip: &mut MidiClip| {
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
            draw_practice_grid(ui, clip, 71, egui::vec2(500.0, 168.0), None);
        });
    };
    frame(Vec::new(), &mut clip);
    let grid = super::performance_pane::GEOMETRY.get(&ctx, "note_grid");
    let beat = grid.width() / 8.0;
    let row = PitchAxis::Piano.span(69);
    let from = grid.min + egui::vec2(2.0 * beat + 2.0, (row.0 + row.1) / 2.0);
    let inward = from + egui::vec2(1.5 * beat, 0.0);
    let points = |clip: &MidiClip| -> Vec<(f32, f32)> {
        let e = &clip.notes[0].expressions[0];
        e.points.iter().map(|p| (p.offset_beats, p.value)).collect()
    };
    for (release_at, start, want) in [
        (from, 2.0, POINTS),
        (inward, 3.5, &[(0.0, 0.6), (0.5, 0.9)][..]),
    ] {
        frame(
            vec![egui::Event::PointerMoved(from), button(true, from)],
            &mut clip,
        );
        frame(vec![egui::Event::PointerMoved(inward)], &mut clip);
        assert_eq!(clip.notes[0].start_beat, 3.5);
        frame(vec![egui::Event::PointerMoved(release_at)], &mut clip);
        frame(vec![button(false, release_at)], &mut clip);
        assert_eq!(clip.notes[0].start_beat, start);
        assert_eq!(points(&clip), want);
    }
}

#[test]
fn a_notes_curves_are_lines_in_it_and_a_note_without_them_draws_as_before() {
    use NoteExpressionKind as K;
    let shapes = |mut clip: MidiClip| {
        let ctx = egui::Context::default();
        let mut out = Vec::new();
        for _ in 0..2 {
            let run = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
                draw_practice_grid(ui, &mut clip, 71, egui::vec2(500.0, 168.0), None);
            });
            out = run.shapes;
        }
        out.into_iter().map(|s| s.shape).collect::<Vec<_>>()
    };
    let plain = shapes(curved_clip(&[]));
    assert_eq!(shapes(curved_clip(&[(K::Pan, &[(0.0, 0.5)])])), plain);
    let mut drawn = shapes(curved_clip(&[
        (K::Tuning, &[(0.0, 0.0)]),
        (K::Pressure, &[(0.0, 0.0), (2.0, 1.0)]),
        (K::Brightness, &[(0.0, 0.5)]),
    ]));
    let lines: Vec<egui::epaint::PathShape> = drawn
        .iter()
        .filter(|s| !plain.contains(s))
        .filter_map(|s| match s {
            egui::Shape::Path(p) => Some(p.clone()),
            _ => None,
        })
        .collect();
    drawn.retain(|s| !matches!(s, egui::Shape::Path(p) if lines.contains(p)));
    assert_eq!(drawn, plain, "only the lines are added");
    let [tuning, pressure, brightness] = &lines[..] else {
        panic!("one line each: {lines:?}");
    };
    let ys = |p: &egui::epaint::PathShape| p.points.iter().map(|p| p.y).collect::<Vec<_>>();
    let flat = ys(tuning);
    assert_eq!(flat.len(), 2, "one value is a flat line");
    assert_eq!(
        flat,
        ys(brightness),
        "both neutral values sit in the middle"
    );
    // Held to the next point, then to the note's end.
    let at = &pressure.points;
    let (first, last) = (at[0], at[at.len() - 1]);
    let half_way = (first.x + last.x) / 2.0;
    assert!(first.y > last.y, "{at:?}");
    assert!(
        at.iter().all(|p| p.y == first.y || p.y == last.y),
        "steps, no slope: {at:?}"
    );
    assert!(
        at.iter().all(|p| p.x >= half_way - 1.0 || p.y == first.y),
        "{at:?}"
    );
    assert_ne!(
        pressure.stroke.color, tuning.stroke.color,
        "pressure is bright"
    );
}

/// Presses the upper of `two_clicked_notes` and drags `rows` rows (up when negative) in one
/// pointer jump, past the grid's edge when `rows` is large.
fn drag_rows(h: &mut Harness, clip: &mut MidiClip, rows: f32) {
    let from = egui::pos2(540.0, 200.0);
    let to = from + egui::vec2(0.0, rows * ROW_H);
    press_move_release(h, clip, from, to);
}

/// The two clicked notes, both selected, the pitches `before`.
fn selected_chord(h: &mut Harness) -> (MidiClip, Vec<u8>) {
    let mut clip = two_clicked_notes(h);
    clip.selected_notes = clip.notes.iter().map(|n| n.id).collect();
    let before = pitches(&clip);
    (clip, before)
}

#[test]
fn a_chord_dragged_past_the_top_keeps_its_shape() {
    let mut h = Harness::new();
    let (mut clip, before) = selected_chord(&mut h);
    drag_rows(&mut h, &mut clip, -300.0);
    let top = *before.iter().max().unwrap();
    let lift = HIGH_NOTE - top;
    assert_eq!(
        pitches(&clip),
        before.iter().map(|p| p + lift).collect::<Vec<_>>(),
        "the top note stops on 127 and the other keeps its distance"
    );
}

#[test]
fn a_chord_dragged_past_the_bottom_keeps_its_shape() {
    let mut h = Harness::new();
    let (mut clip, before) = selected_chord(&mut h);
    drag_rows(&mut h, &mut clip, 300.0);
    let low = *before.iter().min().unwrap();
    let drop = low - LOW_NOTE;
    assert_eq!(
        pitches(&clip),
        before.iter().map(|p| p - drop).collect::<Vec<_>>(),
        "the bottom note stops on 12 and the other keeps its distance"
    );
}

#[test]
fn undo_restores_the_pitches_after_an_edge_stopped_drag() {
    let mut h = Harness::new();
    let (mut clip, before) = selected_chord(&mut h);
    drag_rows(&mut h, &mut clip, -300.0);
    assert_ne!(pitches(&clip), before);
    clip.step_history(crate::edit_history::UndoStep::Undo);
    assert_eq!(pitches(&clip), before);
}

#[test]
fn a_selection_holding_a_note_below_12_moves_up_and_not_down() {
    let mut h = Harness::new();
    let (mut clip, before) = selected_chord(&mut h);
    clip.notes[1].note = 5;
    drag_rows(&mut h, &mut clip, 3.0);
    assert_eq!(pitches(&clip), vec![before[0], 5], "down: nothing moves");
    drag_rows(&mut h, &mut clip, -3.0);
    assert_eq!(
        pitches(&clip),
        vec![before[0] + 3, 8],
        "up: the stray note rises with the rest"
    );
    clip.notes[1].note = 5;
    clip.notes[0].note = before[0];
    h.frame(&mut clip, vec![key(egui::Key::ArrowDown)]);
    assert_eq!(
        pitches(&clip),
        vec![before[0], 5],
        "the arrow refuses it too"
    );
    h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
    assert_eq!(pitches(&clip), vec![before[0] + 1, 6], "and moves it up");
}

#[test]
fn the_arrow_keys_stop_the_whole_selection_at_the_edge() {
    let mut h = Harness::new();
    let (mut clip, _) = selected_chord(&mut h);
    clip.notes[0].note = 120;
    clip.notes[1].note = 114;
    h.modifiers = holding(crate::controls::Modifier::Ctrl);
    h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
    assert_eq!(
        pitches(&clip),
        vec![127, 121],
        "an octave up goes as far as the whole chord can"
    );
    h.frame(&mut clip, vec![key(egui::Key::ArrowUp)]);
    assert_eq!(pitches(&clip), vec![127, 121], "at the edge nothing moves");
    h.modifiers = egui::Modifiers::NONE;
    clip.notes[0].note = 20;
    clip.notes[1].note = 14;
    h.frame(&mut clip, vec![key(egui::Key::ArrowDown)]);
    h.frame(&mut clip, vec![key(egui::Key::ArrowDown)]);
    h.frame(&mut clip, vec![key(egui::Key::ArrowDown)]);
    assert_eq!(pitches(&clip), vec![18, 12], "the low note stops on 12");
}

#[test]
fn a_resize_drag_writes_the_notes_only_when_the_snapped_result_changes() {
    let mut h = Harness::new();
    let mut clip = MidiClip::new(1, "Resize".to_string());
    clip.notes.push(note(1, 60, 0.0, 1.0));
    h.frame(&mut clip, vec![]);
    h.frame(&mut clip, vec![]);
    let from = super::paint_mode_tests::at(&h, &clip, 0.99, 60);
    let wide = from + egui::vec2(60.0, 0.0);
    let mut moves = vec![from + egui::vec2(1.0, 0.0); 3];
    moves.extend([wide; 9]);
    let g = drag_generations(&mut h, &mut clip, from, &moves);
    assert_eq!(bumps(&g[..4]), 0, "a sub-step resize changes nothing");
    assert_eq!(bumps(&g[3..]), 1, "one write, held still adds none");
    assert!(clip.notes[0].length_beats > 1.0, "the edge was grabbed");
    assert_eq!(clip.notes[0].start_beat, 0.0);
}

#[test]
fn a_value_drag_writes_the_notes_only_when_the_value_changes() {
    crate::controls::with_scheme(crate::controls::Controls::default(), || {
        let mut h = Harness::new();
        let mut clip = two_clicked_notes(&mut h);
        h.modifiers = value_mods();
        let from = egui::pos2(540.0, 200.0);
        let up = from + egui::vec2(0.0, -20.0);
        let mut moves = vec![up];
        moves.extend([up; 8]);
        let g = drag_generations(&mut h, &mut clip, from, &moves);
        h.modifiers = egui::Modifiers::NONE;
        assert_eq!(bumps(&g), 1, "the value moved once, held still adds none");
        assert_eq!(velocities(&clip)[0], 110);
    });
}

#[test]
fn ctrl_plus_and_ctrl_minus_zoom_the_time_axis_one_step_and_back() {
    let mut h = Harness::new();
    let mut clip = MidiClip::new(1, "Zoom".to_string());
    h.modifiers = egui::Modifiers::COMMAND;
    // The layout takes a frame or two to settle after a zoom (a width change rescales it).
    for _ in 0..3 {
        h.frame(&mut clip, Vec::new());
    }
    let before = clip.visible_bars;
    for (zoom_key, narrower) in [(egui::Key::Plus, true), (egui::Key::Minus, false)] {
        let press = |pressed| egui::Event::Key {
            key: zoom_key,
            physical_key: Some(zoom_key),
            pressed,
            repeat: false,
            modifiers: egui::Modifiers::COMMAND,
        };
        h.frame(&mut clip, vec![press(true), press(false)]);
        for _ in 0..2 {
            h.frame(&mut clip, Vec::new());
        }
        assert_eq!(clip.visible_bars < before, narrower, "{zoom_key:?}");
    }
    assert!((clip.visible_bars - before).abs() < 1e-4);
}

#[test]
fn the_note_edge_a_press_would_resize_lights_a_short_line_inside_the_note() {
    let mut h = Harness::new();
    let mut clip = two_clicked_notes(&mut h);
    let light = crate::theme::palette().selection_stroke;
    // The light outlines of the last frame (a note's own outline drawn again, clipped to its
    // edge), with the clip rect each was drawn in.
    let lines = |h: &Harness| -> Vec<(egui::epaint::RectShape, egui::Rect)> {
        (h.shapes.iter())
            .filter_map(|s| match &s.shape {
                egui::Shape::Rect(r) if r.stroke.color == light && r.fill.a() == 0 => {
                    Some((r.clone(), s.clip_rect))
                }
                _ => None,
            })
            .collect()
    };
    let at = |x: f32| egui::pos2(x, 200.0);
    h.frame(&mut clip, vec![egui::Event::PointerMoved(at(540.0))]);
    let note = (h.shapes.iter())
        .find_map(|s| match &s.shape {
            egui::Shape::Rect(r) if r.rect.contains(at(540.0)) && r.stroke.width > 0.0 => {
                Some(r.rect)
            }
            _ => None,
        })
        .expect("the note is outlined");
    assert!(lines(&h).is_empty(), "the body lights no edge");
    let edge = at(note.right() - 1.5);
    h.frame(&mut clip, vec![egui::Event::PointerMoved(edge)]);
    let [(r, clip_rect)] = &lines(&h)[..] else {
        panic!("one light outline on the edge");
    };
    // The note's own outline again (same rect, radius, stroke kind: the same pixels at any
    // scale), clipped to the right edge's strip along the straight part.
    assert_eq!(
        (r.rect, r.corner_radius, r.stroke.width, r.stroke_kind),
        (
            note,
            2.0.into(),
            crate::theme::BORDER_WIDTH,
            egui::StrokeKind::Inside
        )
    );
    assert_eq!(
        *clip_rect,
        egui::Rect::from_x_y_ranges(
            note.right() - 2.0..=note.right() + 1.0,
            note.top() + 2.0..=note.bottom() - 2.0
        )
    );
    h.frame(
        &mut clip,
        vec![egui::Event::PointerMoved(edge), button(true, edge)],
    );
    for dx in [-10.0, -25.0] {
        h.frame(
            &mut clip,
            vec![egui::Event::PointerMoved(edge + egui::vec2(dx, 0.0))],
        );
    }
    assert_eq!(lines(&h).len(), 1, "lit while dragged");
}

/// Two beats right and two rows down, or far off the lower right corner, by the middle of the
/// note or (the last case) its right edge. None of it is an edit of the song.
#[test]
fn a_practice_note_moves_copies_with_ctrl_and_stays_inside() {
    let (none, ctrl) = (
        egui::Modifiers::NONE,
        holding(crate::controls::Modifier::Ctrl),
    );
    let revision = crate::edit_history::edit_revision();
    let (near, far) = (egui::vec2(2.0, 28.0), egui::vec2(20.0, 400.0));
    for (modifiers, grab, by, expected) in [
        (none, 1.5, near, vec![(67, 3.0, 1.0)]),
        (ctrl, 1.5, near, vec![(69, 1.0, 1.0), (67, 3.0, 1.0)]),
        (none, 1.5, far, vec![(60, 7.0, 1.0)]),
        (none, 1.97, far, vec![(69, 1.0, 7.0)]),
    ] {
        let ctx = egui::Context::default();
        let mut clip = MidiClip::new(1, String::new());
        clip.notes.push(note(1, 69, 1.0, 1.0));
        clip.next_note_id = 2;
        let mut frame = |events| {
            let input = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::vec2(900.0, 700.0),
                )),
                events,
                modifiers,
                ..Default::default()
            };
            crate::headless_frame::run_frame(&ctx, input, |ui| {
                draw_practice_grid(ui, &mut clip, 71, egui::vec2(500.0, 168.0), None);
            });
        };
        frame(Vec::new());
        let grid = super::performance_pane::GEOMETRY.get(&ctx, "note_grid");
        let beat = grid.width() / 8.0;
        let row = PitchAxis::Piano.span(69);
        let from = grid.min + egui::vec2(grab * beat, (row.0 + row.1) / 2.0);
        let to = from + egui::vec2(by.x * beat, by.y);
        frame(vec![egui::Event::PointerMoved(from), button(true, from)]);
        frame(vec![egui::Event::PointerMoved(from + (to - from) * 0.5)]);
        frame(vec![egui::Event::PointerMoved(to)]);
        frame(vec![button(false, to)]);
        let place = |n: &MidiNote| (n.note, n.start_beat, n.length_beats);
        assert_eq!(clip.notes.iter().map(place).collect::<Vec<_>>(), expected);
        assert!(clip.history.can_undo(), "the drag made a step");
    }
    assert_eq!(crate::edit_history::edit_revision(), revision);
}
