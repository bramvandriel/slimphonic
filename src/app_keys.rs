//! The DAW-wide keys of the main window, fixed in every control scheme
//! (`plans/20261019.ControlSchemes.md`, section E): never a bare letter,
//! because the computer keyboard plays notes; only Ctrl/Shift chords,
//! function keys and navigation keys. Each handler runs once per frame
//! from `update()`, main window only, never while a text field has the
//! keyboard. A piano roll or plugin window is its own viewport and keeps
//! its own keys. The action keys are rows of `actions::ROWS`; `FIXED_KEYS` holds the F1 rows
//! no action covers, and the gesture rows in braces read the scheme (`controls::shortcut_keys`).

use crate::SlimphonicApp;
use eframe::egui;

/// The F1 rows no action covers: the fixed keys and the scheme's gestures, listed after each
/// group's actions (`actions::help_groups`). The groups are the table's.
pub(crate) const FIXED_KEYS: crate::ui::ShortcutGroups = &[
    ("Project", &[]),
    (
        "Transport",
        &[
            ("Space", "Play, or stop while playing"),
            ("`", "A/B: the song, or the last selected reference track"),
        ],
    ),
    (
        "Selection",
        &[
            ("Esc", "Drop the clip selection"),
            ("Tab", "Move the keyboard between the Browser and Tracks"),
            ("{select}", "Toggle one track into or out of the selection"),
            ("{range}", "Select the tracks from the anchor to the click"),
        ],
    ),
    (
        "Clips",
        &[
            ("{rename}", "Rename the name under the pointer"),
            ("Ctrl + C", "Copy the selected clips"),
            ("Ctrl + X", "Cut the selected clips"),
            (
                "Ctrl + V",
                "Paste at the playhead on the selected track, keeping the clips' row offsets",
            ),
            (
                "Left / Right",
                "Move the selected clips by a grid step; with no clip selected, make the selected track smaller / larger (Right on a folded track's member unfolds it)",
            ),
            ("Up / Down", "Select the previous / next track"),
            (
                "{fine_nudge}",
                "Move the selected clips by a fine step (1/48 beat)",
            ),
            ("{copy}", "Drag a copy of a clip"),
            ("{snap}", "Ignore the grid while dragging"),
            (
                "{delete}",
                "Delete a clip, note or automation point; the eraser",
            ),
            ("{menu}", "A clip's menu (Open, Rename, Remove)"),
            (
                "Click a clip on a layer",
                "Hear it: it plays and comes to the front",
            ),
            ("Right-click a heard clip on a layer", "Silence it"),
            (
                "Drag a sample clip's lower corner",
                "Stretch it (the edge crops)",
            ),
        ],
    ),
    (
        "Tracks tools",
        &[
            ("1", "Edit: select, move and trim clips"),
            ("2", "Paint: with a clip picked up, a drag from empty space stamps copies end to start (one undo step); copies skip clips in the way"),
            ("3", "Cut: a click on a clip cuts it at the line; a drag from one lane to another cuts every clip the line crosses (frozen tracks and the tempo row are left alone); the right button also removes each shorter part; Esc drops the line"),
            ("{cut_repeat}", "In Cut: cut on every grid line from the click to the clip's end"),
            ("4", "Listen: press and hold on a lane to hear the song from the grid line at or left of the pointer; letting go stops it and puts the playhead back; nothing is edited"),
        ],
    ),
    (
        "View",
        &[
            ("Ctrl + Scroll", "Zoom around the pointer"),
            ("Middle-drag", "Pan"),
            ("Alt + S", "Snap on or off"),
        ],
    ),
    ("Undo", &[]),
];

impl SlimphonicApp {
    /// Every action key of the main window (`actions::ROWS`) and the keys that stay fixed
    /// (the tool keys, the arrows, Escape, A/B), once per frame.
    pub(crate) fn handle_fixed_keys(&mut self, ctx: &egui::Context) {
        let mods = ctx.input(|i| i.modifiers);
        let pressed = |key: egui::Key| ctx.input(|i| i.key_pressed(key));
        let key = |action| crate::actions::pressed(ctx, action);
        use crate::actions::Action;
        // An open popup (the add-track popup, the Automation targets) answers Up / Down and Esc
        // itself.
        let popup_open = egui::Popup::is_any_open(ctx);
        // Tab only moves the keyboard between the regions, whatever has focus; egui's own
        // traversal would step into the rows.
        if !popup_open && !mods.command && !mods.alt && pressed(egui::Key::Tab) {
            self.browser_active = !self.browser_active;
            ctx.memory_mut(|m| {
                if let Some(id) = m.focused() {
                    m.surrender_focus(id);
                }
                m.move_focus(egui::FocusDirection::None);
            });
            return;
        }
        // A tab switch focuses the new tab's Filter box, so the tab keys pass a focused field.
        if self.browser_active {
            for (action, steps) in [(Action::BrowserTabPrev, -1), (Action::BrowserTabNext, 1)] {
                if key(action) {
                    self.left_tab = self.left_tab.stepped(steps);
                }
            }
        }
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let plain = !mods.command && !mods.shift && !mods.alt;
        if let Some(tool) = crate::ui::widgets::EditTool::pressed(ctx) {
            self.tracks_view.tool = tool;
        }

        // Project.
        if key(Action::NewProject) {
            self.file_new();
        }
        if key(Action::Open) {
            self.file_open();
        }
        if key(Action::SaveAs) {
            self.file_save_as();
        } else if key(Action::Save) {
            self.file_save();
        }
        if key(Action::SaveVersion) {
            self.open_save_version_dialog();
        }

        if plain {
            self.handle_ab_key(ctx);
        }

        // Transport.
        if key(Action::SongStart) {
            self.click_ruler_at(0.0);
        }
        if key(Action::SongEnd) {
            let end = self.song_length_beats_on(&self.played_map());
            self.click_ruler_at(end);
        }
        if let Some(step) =
            crate::actions::start_step(ctx, !self.playing, self.bar_beats(), self.grid_division)
        {
            self.step_start_position(step);
        }
        if key(Action::Record) {
            self.toggle_record_button();
        }
        if key(Action::Metronome) {
            self.metronome_enabled = !self.metronome_enabled;
        }

        // Selection.
        if key(Action::SelectAll) {
            self.select_all_clips();
        }
        if key(Action::DeselectAll) {
            self.deselect_everything();
        }
        if plain && pressed(egui::Key::Escape) && self.link.launch.is_some() {
            self.cancel_link_launch();
        }
        if plain && pressed(egui::Key::Escape) && self.dragging.is_none() && !popup_open {
            self.deselect_clips_and_section();
        }

        // Clips.
        if self.dragging.is_none() {
            if key(Action::DeleteTracks) {
                self.request_delete_tracks(&self.selected_track_indices());
            }
            if key(Action::Split) {
                self.split_selected_clips_at_playhead();
            }
            if key(Action::Quantize) {
                self.quantize_selected_clips_start();
            }
            // The Browser reads the arrows itself while it has the keyboard.
            if !self.browser_active && !popup_open && !self.clip_selection.is_empty() {
                let fine = crate::controls::current().grid_held(&mods);
                let step = if fine {
                    crate::span_edit::FINE_NUDGE_BEATS as f32
                } else {
                    1.0 / self.grid_division as f32
                };
                if pressed(egui::Key::ArrowRight) {
                    self.nudge_selected_clips(step);
                } else if pressed(egui::Key::ArrowLeft) {
                    self.nudge_selected_clips(-step);
                }
            }
        }

        // Tracks: the arrows walk and resize the tracks unless the Browser has them; with clips
        // selected Left / Right nudge those instead (above).
        if plain && !self.browser_active && !popup_open {
            use crate::track_layout::HeightStep;
            if pressed(egui::Key::ArrowDown) {
                self.select_adjacent_track(1);
            } else if pressed(egui::Key::ArrowUp) {
                self.select_adjacent_track(-1);
            } else if self.clip_selection.is_empty() && pressed(egui::Key::ArrowRight) {
                self.step_focus_track_height(HeightStep::Larger);
            } else if self.clip_selection.is_empty() && pressed(egui::Key::ArrowLeft) {
                self.step_focus_track_height(HeightStep::Smaller);
            }
        }

        // View.
        if let Some(factor) = crate::ui::key_zoom_factor(ctx) {
            self.zoom_tracks(factor);
        }
        if key(Action::ResetView) {
            self.reset_view();
        }
        for (action, step) in [
            (Action::GridFiner, grid_finer as fn(u32) -> u32),
            (Action::GridCoarser, grid_coarser),
            (Action::GridTriplet, grid_triplets_toggled),
        ] {
            if key(action) {
                self.grid_division = step(self.grid_division);
                crate::edit_history::note_view_change();
            }
        }
        if key(Action::NewTrack) {
            // The Browser reads the same keys without consuming them.
            self.browser_active = false;
            crate::ui::tracks::open_add_track_popup(ctx);
        }
        if key(Action::Fullscreen) {
            let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
        }
        if key(Action::Help) {
            self.dialogs.show_shortcuts_help = !self.dialogs.show_shortcuts_help;
        }
    }

    /// The start-position keys: stopped, the start position (and the playhead) moves by `step`
    /// beats, at most to the song's start; playing, the playhead jumps by it, the start
    /// position stays.
    fn step_start_position(&mut self, step: f32) {
        if self.playing {
            self.seek_transport((self.playhead_beats + step).max(0.0));
        } else {
            self.click_ruler_at((self.transport_start.start_beat + step).max(0.0));
        }
    }

    /// The main window's F1 list, drawn after the panes.
    pub(crate) fn draw_shortcuts_help(&mut self, ctx: &egui::Context) {
        let open = self.dialogs.show_shortcuts_help;
        let groups = if open {
            crate::actions::help_groups(ctx, FIXED_KEYS, crate::actions::Window::Main)
        } else {
            Vec::new()
        };
        crate::ui::shortcuts_window(
            ctx,
            "main_window",
            "Shortcuts",
            &mut self.dialogs.show_shortcuts_help,
            &groups,
        );
    }

    /// No track and no clip selected.
    pub(crate) fn deselect_everything(&mut self) {
        self.deselect_clips_and_section();
        self.selection = crate::Selection::None;
    }

    /// Ctrl + / Ctrl -: the visible span of the Tracks pane divided by
    /// `factor`, around the view's centre, within the pane's own limits.
    pub(crate) fn zoom_tracks(&mut self, factor: f32) {
        let bar = self.bar_beats();
        let total = crate::ui::tracks::tracks_timeline_bars(
            self.timeline_reach_bars(),
            self.song_length_bars(),
        ) * bar;
        let min = crate::ui::tracks::tracks_min_visible_bars(self.tempo_bpm, bar) * bar;
        let mut visible = (self.tracks_view.tracks_visible_bars * bar).max(0.01);
        let scroll = &mut self.tracks_view.tracks_scroll_beats;
        crate::ui::zoom_span_around_centre(total, min, factor, &mut visible, scroll);
        self.tracks_view.tracks_visible_bars = visible / bar;
    }

    /// Reset view: the zoom and scroll of a fresh project and every track at
    /// its standard height.
    pub(crate) fn reset_view(&mut self) {
        self.tracks_view.tracks_visible_bars = crate::audio::TIMELINE_BARS as f32;
        self.tracks_view.tracks_scroll_beats = 0.0;
        self.reset_track_heights();
    }
}

/// The straight grid divisions, finest last; the triplet ones beside each.
const STRAIGHT: [u32; 4] = [1, 2, 4, 8];
const TRIPLET: [u32; 3] = [3, 6, 12];

fn is_triplet(division: u32) -> bool {
    TRIPLET.contains(&division)
}

/// Ctrl + 1: the next finer division of the same family, or the finest.
pub(crate) fn grid_finer(division: u32) -> u32 {
    let family: &[u32] = if is_triplet(division) {
        &TRIPLET
    } else {
        &STRAIGHT
    };
    family
        .iter()
        .copied()
        .find(|d| *d > division)
        .unwrap_or(*family.last().unwrap())
}

/// Ctrl + 2: the next coarser division of the same family, or the coarsest.
pub(crate) fn grid_coarser(division: u32) -> u32 {
    let family: &[u32] = if is_triplet(division) {
        &TRIPLET
    } else {
        &STRAIGHT
    };
    family
        .iter()
        .rev()
        .copied()
        .find(|d| *d < division)
        .unwrap_or(family[0])
}

/// Ctrl + 3: the triplet of a straight division and back (1/2 <-> 1/3,
/// 1/4 <-> 1/6, 1/8 <-> 1/12; 1/1 takes 1/3, the coarsest triplet).
pub(crate) fn grid_triplets_toggled(division: u32) -> u32 {
    match division {
        1 | 2 => 3,
        3 => 2,
        4 => 6,
        6 => 4,
        8 => 12,
        12 => 8,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::InstrumentKind;

    fn app() -> (SlimphonicApp, egui::Context) {
        let ctx = crate::fonts::context();
        let app = SlimphonicApp::new(ctx.clone(), None, None);
        (app, ctx)
    }

    fn key_event(key: egui::Key, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::Key {
            key,
            physical_key: Some(key),
            pressed,
            repeat: false,
            modifiers,
        }
    }

    /// One frame of the keys with `events`, then the F1 window, or with `panel` the Tracks pane
    /// (a popup lives only while the pane draws it).
    fn frame(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
        panel: bool,
    ) {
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
            let ctx = &ui.ctx().clone();
            app.handle_fixed_keys(ctx);
            if panel {
                app.draw_central_panel(ui);
            } else {
                app.draw_shortcuts_help(ctx);
            }
        });
    }

    /// One frame with `key` pressed under `modifiers`, then its release and a plain frame.
    fn press(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        let events = |pressed| vec![key_event(key, pressed, modifiers)];
        frame(app, ctx, events(true), modifiers, false);
        frame(app, ctx, events(false), modifiers, false);
        frame(app, ctx, Vec::new(), egui::Modifiers::NONE, false);
    }

    fn press_in_panel(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        frame(
            app,
            ctx,
            vec![key_event(key, true, modifiers)],
            modifiers,
            true,
        );
    }

    const CTRL: egui::Modifiers = egui::Modifiers::COMMAND;
    const CTRL_SHIFT: egui::Modifiers = egui::Modifiers {
        command: true,
        shift: true,
        ..egui::Modifiers::NONE
    };

    #[test]
    fn ctrl_a_selects_every_clip_and_ctrl_shift_a_deselects() {
        let (mut app, ctx) = app();
        let a = app.add_track(InstrumentKind::TriadicSynth);
        let b = app.add_track(InstrumentKind::TriadicSynth);
        let lib = app.create_kept_midi_clip(Some(a));
        app.create_midi_instance(a, lib, 0.0);
        app.create_midi_instance(a, lib, 8.0);
        let lib_b = app.create_kept_midi_clip(Some(b));
        app.create_midi_instance(b, lib_b, 4.0);
        app.select_track(b);
        let tracks_before = app.selection.clone();
        press(&mut app, &ctx, egui::Key::A, CTRL);
        assert_eq!(app.clip_selection.len(), 3);
        assert_eq!(app.selection, tracks_before, "the track selection stays");
        assert!(
            app.loaded_clip.is_none(),
            "the selection needs no loaded clip"
        );
        press(&mut app, &ctx, egui::Key::A, CTRL_SHIFT);
        assert!(app.clip_selection.is_empty());
        assert_eq!(app.selection, crate::Selection::None);
    }

    #[test]
    fn ctrl_e_splits_the_selected_clip_at_the_playhead_as_one_undo_step() {
        let (mut app, ctx) = app();
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let midi_id = app.create_kept_midi_clip(Some(synth));
        app.create_midi_instance(synth, midi_id, 4.0);
        let inst = app.tracks[synth].midi_instances[0].id;
        let length = app.tracks[synth].midi_instances[0]
            .effective_length(&app.midi_library, app.bar_beats());
        assert!(length > 2.0, "{length}");
        // As a click on the placement leaves it: selected and loaded.
        app.loaded_clip = Some(crate::app_clips::LoadedClip::new(crate::ClipRef::Midi(
            midi_id,
        )));
        app.clip_selection
            .single(crate::app_clips::SelectedClipInstance::on_track(
                app.tracks[synth].id,
                crate::ClipKind::Midi,
                inst,
            ));
        app.playhead_beats = 5.0;
        let depth = app.undo.undo_stack.len();
        press(&mut app, &ctx, egui::Key::E, CTRL);
        let instances = &app.tracks[synth].midi_instances;
        assert_eq!(instances.len(), 2);
        let left = instances
            .iter()
            .find(|i| i.id == inst)
            .expect("the original stays");
        assert_eq!(left.placement.start_beat, 4.0);
        assert_eq!(
            left.placement.length,
            crate::clip_placement::PlacementLength::Pinned(1.0)
        );
        let right = instances.iter().find(|i| i.id != inst).unwrap();
        assert_eq!(right.placement.start_beat, 5.0);
        assert_eq!(right.placement.trim_start, 1.0);
        assert_eq!(
            right.placement.length,
            crate::clip_placement::PlacementLength::Pinned(length - 1.0)
        );
        assert_eq!(
            app.selected_clip_instance().map(|(_, s)| s.instance_id),
            Some(right.id),
            "the right half is selected"
        );
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
        app.undo();
        assert_eq!(app.tracks[synth].midi_instances.len(), 1);

        // Off the clip the playhead splits nothing.
        app.playhead_beats = 1.0;
        press(&mut app, &ctx, egui::Key::E, CTRL);
        assert_eq!(app.tracks[synth].midi_instances.len(), 1);
    }

    #[test]
    fn ctrl_e_selects_both_halves() {
        let (mut app, ctx) = app();
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let midi_id = app.create_kept_midi_clip(Some(synth));
        app.create_midi_instance(synth, midi_id, 4.0);
        let inst = app.tracks[synth].midi_instances[0].id;
        let sel = crate::app_clips::SelectedClipInstance::on_track(
            app.tracks[synth].id,
            crate::ClipKind::Midi,
            inst,
        );
        app.clip_selection.single(sel);
        app.playhead_beats = 5.0;
        press(&mut app, &ctx, egui::Key::E, CTRL);
        let ids: Vec<u64> = app.tracks[synth]
            .midi_instances
            .iter()
            .map(|i| i.id)
            .collect();
        assert_eq!(ids.len(), 2);
        assert!(ids.iter().all(|id| {
            let half = crate::app_clips::SelectedClipInstance {
                instance_id: *id,
                ..sel
            };
            app.clip_selection.contains(&half)
        }));
    }

    #[test]
    fn ctrl_e_splits_every_selected_clip_under_the_playhead_as_one_undo_step() {
        let (mut app, ctx) = app();
        let a = app.add_track(InstrumentKind::TriadicSynth);
        let b = app.add_track(InstrumentKind::TriadicSynth);
        let midi_id = app.create_kept_midi_clip(Some(a));
        app.create_midi_instance(a, midi_id, 4.0);
        app.create_midi_instance(b, midi_id, 4.0);
        app.loaded_clip = Some(crate::app_clips::LoadedClip::new(crate::ClipRef::Midi(
            midi_id,
        )));
        for idx in [a, b] {
            let sel = crate::app_clips::SelectedClipInstance::on_track(
                app.tracks[idx].id,
                crate::ClipKind::Midi,
                app.tracks[idx].midi_instances[0].id,
            );
            app.clip_selection.extend([sel]);
        }
        app.playhead_beats = 5.0;
        let depth = app.undo.undo_stack.len();
        press(&mut app, &ctx, egui::Key::E, CTRL);
        assert_eq!(app.tracks[a].midi_instances.len(), 2);
        assert_eq!(app.tracks[b].midi_instances.len(), 2);
        let resolved = app.clip_selection_resolved();
        assert_eq!(resolved.len(), 4, "both halves of both clips are selected");
        let right_halves = resolved.iter().filter(|(_, _, p)| p.start_beat == 5.0);
        assert_eq!(right_halves.count(), 2);
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
        app.undo();
        assert_eq!(app.tracks[a].midi_instances.len(), 1);
        assert_eq!(app.tracks[b].midi_instances.len(), 1);
    }

    /// Two synth clips at `starts`, both selected, the Browser not active.
    fn two_selected_clips(starts: [f32; 2]) -> (SlimphonicApp, egui::Context, [usize; 2]) {
        let (mut app, ctx) = app();
        let a = app.add_track(InstrumentKind::TriadicSynth);
        let b = app.add_track(InstrumentKind::TriadicSynth);
        let midi_id = app.create_kept_midi_clip(Some(a));
        app.create_midi_instance(a, midi_id, starts[0]);
        app.create_midi_instance(b, midi_id, starts[1]);
        for idx in [a, b] {
            let sel = crate::app_clips::SelectedClipInstance::on_track(
                app.tracks[idx].id,
                crate::ClipKind::Midi,
                app.tracks[idx].midi_instances[0].id,
            );
            app.clip_selection.extend([sel]);
        }
        app.browser_active = false;
        app.grid_division = 4;
        (app, ctx, [a, b])
    }

    fn start_of(app: &SlimphonicApp, idx: usize) -> f32 {
        app.tracks[idx].midi_instances[0].placement.start_beat
    }

    #[test]
    fn right_moves_the_selected_clips_by_a_grid_step_as_one_undo_step() {
        let (mut app, ctx, [a, b]) = two_selected_clips([4.0, 6.0]);
        let depth = app.undo.undo_stack.len();
        press(&mut app, &ctx, egui::Key::ArrowRight, egui::Modifiers::NONE);
        assert_eq!((start_of(&app, a), start_of(&app, b)), (4.25, 6.25));
        assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
        app.undo();
        assert_eq!((start_of(&app, a), start_of(&app, b)), (4.0, 6.0));
    }

    #[test]
    fn the_grid_modifier_with_right_moves_the_clips_by_a_fine_step() {
        use crate::controls::{with_scheme, Controls, Preset};
        // Ableton's Shift is its fine key, not its grid key: a whole grid step.
        for (preset, mods, fine) in [
            (Preset::Slimphonic, egui::Modifiers::SHIFT, true),
            (Preset::Ableton, egui::Modifiers::ALT, true),
            (Preset::Ableton, egui::Modifiers::SHIFT, false),
        ] {
            let (mut app, ctx, [a, b]) = two_selected_clips([4.0, 6.0]);
            with_scheme(Controls::preset_with(preset, true), || {
                press(&mut app, &ctx, egui::Key::ArrowRight, mods)
            });
            let step = if fine {
                crate::span_edit::FINE_NUDGE_BEATS as f32
            } else {
                1.0 / app.grid_division as f32
            };
            for (id, start) in [(a, 4.0), (b, 6.0)] {
                let moved = start_of(&app, id) - start;
                assert!((moved - step).abs() < 1e-5, "{preset:?} {mods:?}: {moved}");
            }
        }
    }

    #[test]
    fn left_moves_nothing_when_a_selected_clip_is_at_the_start() {
        let (mut app, ctx, [a, b]) = two_selected_clips([0.0, 6.0]);
        let depth = app.undo.undo_stack.len();
        press(&mut app, &ctx, egui::Key::ArrowLeft, egui::Modifiers::NONE);
        assert_eq!((start_of(&app, a), start_of(&app, b)), (0.0, 6.0));
        assert_eq!(app.undo.undo_stack.len(), depth, "no undo step");
    }

    #[test]
    fn the_arrows_leave_the_clips_alone_while_the_browser_is_active() {
        let (mut app, ctx, [a, _]) = two_selected_clips([4.0, 6.0]);
        app.browser_active = true;
        press(&mut app, &ctx, egui::Key::ArrowRight, egui::Modifiers::NONE);
        assert_eq!(start_of(&app, a), 4.0);
    }

    /// `count` instrument tracks `[a, G, t1, t2, c, ...]`: the middle two grouped under G.
    fn tracks_with_a_group(count: usize) -> (SlimphonicApp, egui::Context, Vec<u64>) {
        let (mut app, ctx) = app();
        app.browser_active = false;
        for _ in 0..count {
            app.add_empty_instrument_track();
        }
        let ids = app.track_order();
        app.group_tracks(&ids[1..3]).expect("grouped");
        app.selection = crate::Selection::default();
        app.refresh_track_layout();
        let ids = app.track_order();
        (app, ctx, ids)
    }

    fn focus_index(app: &SlimphonicApp) -> Option<usize> {
        let id = app.selection.focus()?;
        app.track_order().iter().position(|t| *t == id)
    }

    #[test]
    fn up_and_down_walk_every_track_in_order_through_a_folded_group_and_stop_at_the_ends() {
        let (mut app, ctx, ids) = tracks_with_a_group(4);
        let (group, last) = (ids[1], ids.len() - 1);
        assert!(app.toggle_fold(group));
        let depth = app.undo.undo_stack.len();
        let (down, up) = (egui::Key::ArrowDown, egui::Key::ArrowUp);
        for (start, key, want) in [
            (None, down, 0),
            (None, up, last),
            (Some(0), down, 1),
            (Some(1), down, 2),
            (Some(last - 1), down, last),
            (Some(last), down, last),
            (Some(2), up, 1),
            (Some(0), up, 0),
        ] {
            app.selection = start.map_or(crate::Selection::default(), |i| {
                crate::Selection::single(ids[i])
            });
            press(&mut app, &ctx, key, egui::Modifiers::NONE);
            assert_eq!(focus_index(&app), Some(want), "{start:?} {key:?}");
        }
        assert_eq!(app.undo.undo_stack.len(), depth, "selection only");
        // Up / Down act as a click on the header: the clips selected before are let go.
        let (mut app, ctx, ids) = tracks_with_a_group(4);
        let (a, track) = (app.add_track(InstrumentKind::TriadicSynth), ids[0]);
        let clip = app.create_kept_midi_clip(Some(a));
        app.create_midi_instance(a, clip, 0.0);
        let inst = app.tracks[a].midi_instances[0].id;
        app.clip_selection
            .single(crate::app_clips::SelectedClipInstance::on_track(
                app.tracks[a].id,
                crate::ClipKind::Midi,
                inst,
            ));
        app.selection = crate::Selection::single(track);
        press(&mut app, &ctx, egui::Key::ArrowDown, egui::Modifiers::NONE);
        assert!(app.clip_selection.is_empty());
        press(&mut app, &ctx, egui::Key::Delete, egui::Modifiers::NONE);
        assert_eq!(
            app.tracks[a].midi_instances.len(),
            1,
            "Delete removed no clip"
        );
    }

    #[test]
    fn right_and_left_step_the_height_one_undo_step_each_and_a_selected_group_steps_its_members() {
        use crate::track_layout::HeightState::*;
        let (mut app, ctx, ids) = tracks_with_a_group(4);
        let state =
            |app: &SlimphonicApp, i: usize| app.tracks_view.track_layout.row(i).unwrap().state;
        app.selection = crate::Selection::single(ids[0]);
        let depth = app.undo.undo_stack.len();
        press(&mut app, &ctx, egui::Key::ArrowLeft, egui::Modifiers::NONE);
        assert_eq!(
            (state(&app, 0), app.undo.undo_stack.len()),
            (Collapsed, depth + 1)
        );
        press(&mut app, &ctx, egui::Key::ArrowRight, egui::Modifiers::NONE);
        press(&mut app, &ctx, egui::Key::ArrowRight, egui::Modifiers::NONE);
        assert_eq!(
            (state(&app, 0), app.undo.undo_stack.len()),
            (Expanded, depth + 3)
        );
        app.selection = crate::Selection::single(ids[1]);
        press(&mut app, &ctx, egui::Key::ArrowLeft, egui::Modifiers::NONE);
        assert_eq!(
            [state(&app, 1), state(&app, 2), state(&app, 3)],
            [Collapsed; 3]
        );
    }

    #[test]
    fn right_on_a_folded_groups_member_unfolds_the_group_and_left_never_folds() {
        let (mut app, ctx, ids) = tracks_with_a_group(4);
        app.toggle_fold(ids[1]);
        app.selection = crate::Selection::single(ids[2]);
        press(&mut app, &ctx, egui::Key::ArrowLeft, egui::Modifiers::NONE);
        assert!(app.tracks[1].folded);
        press(&mut app, &ctx, egui::Key::ArrowRight, egui::Modifiers::NONE);
        assert!(!app.tracks[1].folded);
        // A folded group inside a folded group: the outer one opens first.
        let (mut app, ctx, ids) = tracks_with_a_group(4);
        let (inner, outer) = (ids[2], ids[1]);
        let member = app
            .add_automation_for(inner, false)
            .expect("automation track");
        app.toggle_fold(inner);
        app.toggle_fold(outer);
        app.selection = crate::Selection::single(member);
        for want in [[true, false], [false, false]] {
            press(&mut app, &ctx, egui::Key::ArrowRight, egui::Modifiers::NONE);
            let folded = |id| app.tracks.iter().find(|t| t.id == id).unwrap().folded;
            assert_eq!([folded(inner), folded(outer)], want);
        }
    }

    #[test]
    fn right_with_a_clip_selected_nudges_it_and_leaves_the_height_alone() {
        let (mut app, ctx, [a, _]) = two_selected_clips([4.0, 6.0]);
        app.selection = crate::Selection::single(app.tracks[a].id);
        press(&mut app, &ctx, egui::Key::ArrowRight, egui::Modifiers::NONE);
        assert_eq!(start_of(&app, a), 4.25);
        assert_eq!(
            app.tracks[a].height.state,
            crate::track_layout::HeightState::Standard
        );
    }

    #[test]
    fn the_track_arrows_do_nothing_while_the_browser_is_active_or_a_popup_is_open() {
        let (mut app, ctx, ids) = tracks_with_a_group(4);
        app.selection = crate::Selection::single(ids[0]);
        app.browser_active = true;
        for key in [egui::Key::ArrowDown, egui::Key::ArrowLeft] {
            press(&mut app, &ctx, key, egui::Modifiers::NONE);
        }
        assert_eq!(focus_index(&app), Some(0));
        assert_eq!(
            app.tracks[0].height.state,
            crate::track_layout::HeightState::Standard
        );
        // Any open popup (the Automation targets') keeps them too.
        app.browser_active = false;
        egui::Popup::open_id(&ctx, egui::Id::new("any_popup"));
        press(&mut app, &ctx, egui::Key::ArrowDown, egui::Modifiers::NONE);
        assert_eq!(focus_index(&app), Some(0));
    }

    #[test]
    fn down_onto_a_row_below_the_list_scrolls_it_into_view() {
        let (mut app, ctx, ids) = tracks_with_a_group(30);
        app.selection = crate::Selection::single(ids[19]);
        press(&mut app, &ctx, egui::Key::ArrowDown, egui::Modifiers::NONE);
        let row = *app.tracks_view.track_layout.row(20).unwrap();
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        // The scroll applies on the frame after the request, as the app's next frame would.
        for _ in 0..3 {
            let _ = crate::headless_frame::run_frame(
                &ctx,
                egui::RawInput {
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |ui| app.draw_central_panel(ui),
            );
        }
        let offset = app.tracks_view.tracks_scroll_y;
        assert!(offset > 0.0 && app.tracks_view.scroll_to_track.is_none());
        // Minimal scroll: the row's bottom meets the view's bottom, its top is not above it.
        assert!(offset <= row.y, "{offset} {row:?}");
    }

    #[test]
    fn alt_q_moves_the_selected_clips_start_onto_the_grid() {
        let (mut app, ctx) = app();
        let synth = app.add_track(InstrumentKind::TriadicSynth);
        let midi_id = app.create_kept_midi_clip(Some(synth));
        app.create_midi_instance(synth, midi_id, 4.3);
        let inst = app.tracks[synth].midi_instances[0].id;
        app.loaded_clip = Some(crate::app_clips::LoadedClip::new(crate::ClipRef::Midi(
            midi_id,
        )));
        app.clip_selection
            .single(crate::app_clips::SelectedClipInstance::on_track(
                app.tracks[synth].id,
                crate::ClipKind::Midi,
                inst,
            ));
        app.grid_division = 4;
        press(&mut app, &ctx, egui::Key::Q, egui::Modifiers::ALT);
        assert_eq!(
            app.tracks[synth].midi_instances[0].placement.start_beat,
            4.25
        );
        app.undo();
        assert_eq!(
            app.tracks[synth].midi_instances[0].placement.start_beat,
            4.3
        );
    }

    #[test]
    fn zoom_keys_change_the_visible_span_and_ctrl_0_resets_the_view() {
        let (mut app, ctx) = app();
        app.add_track(InstrumentKind::Bus);
        for _ in 0..40 {
            press(&mut app, &ctx, egui::Key::Minus, CTRL);
        }
        let total = crate::ui::tracks::tracks_timeline_bars(
            app.timeline_reach_bars(),
            app.song_length_bars(),
        );
        assert!(
            (app.tracks_view.tracks_visible_bars - total).abs() < 1e-3,
            "never past the song"
        );
        for _ in 0..80 {
            press(&mut app, &ctx, egui::Key::Plus, CTRL);
        }
        let secs = app.tracks_view.tracks_visible_bars * app.bar_beats() * 60.0 / app.tempo_bpm;
        assert!(
            (secs - crate::ui::tracks::TRACKS_MIN_VISIBLE_SECS).abs() < 1e-5,
            "in to 50 ms of song, not further: {secs}"
        );
        app.tracks_view.tracks_scroll_beats = 3.0;
        press(&mut app, &ctx, egui::Key::Num0, CTRL);
        assert_eq!(
            app.tracks_view.tracks_visible_bars,
            crate::audio::TIMELINE_BARS as f32
        );
        assert_eq!(app.tracks_view.tracks_scroll_beats, 0.0);
    }

    #[test]
    fn every_zoom_spelling_fires_and_one_in_then_one_out_returns_to_the_same_zoom() {
        use egui::Key::{Equals, Minus, Num0, Plus};
        // As winit sends them: a US Ctrl+Shift+= is Plus with Shift held.
        let ins = [(Plus, CTRL), (Plus, CTRL_SHIFT), (Equals, CTRL)];
        let outs = [(Minus, CTRL), (Minus, CTRL_SHIFT)];
        let (mut app, ctx) = app();
        app.add_track(InstrumentKind::Bus);
        let before = app.tracks_view.tracks_visible_bars;
        for (zoom_in, zoom_out) in ins.iter().flat_map(|i| outs.iter().map(move |o| (i, o))) {
            press(&mut app, &ctx, zoom_in.0, zoom_in.1);
            assert!(app.tracks_view.tracks_visible_bars < before, "{zoom_in:?}");
            press(&mut app, &ctx, zoom_out.0, zoom_out.1);
            assert!(
                (app.tracks_view.tracks_visible_bars - before).abs() < 1e-4,
                "{zoom_out:?}"
            );
        }
        press(&mut app, &ctx, Plus, CTRL);
        press(&mut app, &ctx, Num0, CTRL_SHIFT);
        assert_eq!(
            app.tracks_view.tracks_visible_bars,
            crate::audio::TIMELINE_BARS as f32
        );
    }

    #[test]
    fn grid_keys_step_the_division_within_its_family() {
        assert_eq!(grid_finer(4), 8);
        assert_eq!(grid_finer(8), 8);
        assert_eq!(grid_coarser(8), 4);
        assert_eq!(grid_coarser(1), 1);
        assert_eq!(grid_finer(3), 6);
        assert_eq!(grid_coarser(6), 3);
        assert_eq!(grid_triplets_toggled(4), 6);
        assert_eq!(grid_triplets_toggled(6), 4);
        assert_eq!(grid_triplets_toggled(1), 3);
        let (mut app, ctx) = app();
        app.grid_division = 4;
        press(&mut app, &ctx, egui::Key::Num1, CTRL);
        assert_eq!(app.grid_division, 8);
        press(&mut app, &ctx, egui::Key::Num3, CTRL);
        assert_eq!(app.grid_division, 12);
        press(&mut app, &ctx, egui::Key::Num2, CTRL);
        assert_eq!(app.grid_division, 6);
    }

    #[test]
    fn transport_keys_record_click_and_seek() {
        let (mut app, ctx) = app();
        app.add_track(InstrumentKind::Bus);
        assert!(!app.recording);
        press(&mut app, &ctx, egui::Key::F9, egui::Modifiers::NONE);
        assert!(app.recording);
        press(&mut app, &ctx, egui::Key::R, CTRL_SHIFT);
        assert!(!app.recording);
        press(&mut app, &ctx, egui::Key::M, CTRL_SHIFT);
        assert!(app.metronome_enabled);
        app.transport_start.start_beat = 3.0;
        press(&mut app, &ctx, egui::Key::Home, egui::Modifiers::NONE);
        assert_eq!(app.transport_start.start_beat, 0.0);
        press(&mut app, &ctx, egui::Key::End, egui::Modifiers::NONE);
        assert_eq!(app.transport_start.start_beat, app.song_length_beats());
    }

    #[test]
    fn ctrl_delete_deletes_the_selected_tracks_as_one_undo_step_and_master_nothing() {
        let (mut app, ctx) = app();
        let ids: Vec<u64> = (0..3)
            .map(|_| {
                let at = app.add_track(InstrumentKind::Bus);
                app.tracks[at].id
            })
            .collect();
        let delete = egui::Modifiers::COMMAND;
        app.selection = crate::Selection::Master;
        press(&mut app, &ctx, egui::Key::Delete, delete);
        assert_eq!(app.tracks.len(), 3);
        let order = app.track_order();
        app.selection =
            app.selection
                .click(ids[0], crate::track_selection::ClickMods::Plain, &order);
        app.selection =
            app.selection
                .click(ids[2], crate::track_selection::ClickMods::Toggle, &order);
        let undo_steps = app.undo.undo_stack.len();
        press(&mut app, &ctx, egui::Key::Delete, delete);
        assert_eq!(app.track_order(), vec![ids[1]]);
        assert_eq!(app.undo.undo_stack.len(), undo_steps + 1);
        app.undo();
        assert_eq!(app.tracks.len(), 3);
    }

    #[test]
    fn comma_and_period_move_the_start_position_a_bar_or_with_the_grid_key_a_grid_step() {
        let (mut app, ctx) = app();
        let grid = crate::controls::current().grid();
        let with_grid = egui::Modifiers {
            shift: grid.held(&egui::Modifiers::SHIFT),
            alt: grid.held(&egui::Modifiers::ALT),
            command: grid.held(&egui::Modifiers::COMMAND),
            ..Default::default()
        };
        // The default scheme's second key, where Alt reaches the app.
        let alt = egui::Modifiers::ALT;
        let alt_from_2 = if crate::controls::ALT_MOUSE_RESERVED_HERE {
            2.0
        } else {
            2.25
        };
        app.grid_division = 4;
        // (meter, start, key, modifiers, expected)
        for (meter, start, key, mods, expected) in [
            ((4, 4), 5.0, egui::Key::Comma, egui::Modifiers::NONE, 1.0),
            ((4, 4), 5.0, egui::Key::Period, egui::Modifiers::NONE, 9.0),
            ((4, 4), 2.0, egui::Key::Comma, egui::Modifiers::NONE, 0.0),
            ((4, 4), 2.0, egui::Key::Period, egui::Modifiers::NONE, 6.0),
            ((4, 4), 2.0, egui::Key::Period, with_grid, 2.25),
            ((4, 4), 2.0, egui::Key::Comma, with_grid, 1.75),
            ((4, 4), 2.0, egui::Key::Period, alt, alt_from_2),
            ((7, 8), 5.0, egui::Key::Period, egui::Modifiers::NONE, 8.5),
        ] {
            app.set_time_signature(meter.0, meter.1);
            app.transport_start.start_beat = start;
            press(&mut app, &ctx, key, mods);
            assert_eq!(
                app.transport_start.start_beat, expected,
                "{key:?} {meter:?}"
            );
        }
    }

    #[test]
    fn while_playing_the_start_keys_jump_the_playhead_and_leave_the_start_position() {
        let (mut app, ctx) = app();
        let (backend, _driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
        app.audio = Some(crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap());
        app.playing = true;
        app.transport_start.start_beat = 3.0;
        app.playhead_beats = 10.0;
        press(&mut app, &ctx, egui::Key::Comma, egui::Modifiers::NONE);
        assert_eq!(app.playhead_beats, 6.0);
        assert_eq!(app.transport_start.start_beat, 3.0);
    }

    #[test]
    fn ctrl_t_opens_the_add_track_popup_and_down_enter_creates_the_second_kind() {
        let (mut app, ctx) = app();
        let a = app.add_track(InstrumentKind::Bus);
        app.add_track(InstrumentKind::Bus);
        app.select_track(a);
        app.browser_active = true;
        let selection = app.selection.clone();
        let frame = |app: &mut SlimphonicApp, key, mods| press_in_panel(app, &ctx, key, mods);
        frame(&mut app, egui::Key::T, CTRL);
        assert!(crate::ui::tracks::add_track_popup_open(&ctx));
        assert!(
            !app.browser_active,
            "the Browser must not read the popup's keys"
        );
        assert_eq!(app.tracks.len(), 2);
        frame(&mut app, egui::Key::ArrowDown, egui::Modifiers::NONE);
        assert_eq!(app.selection, selection, "Down moved the popup's row");
        frame(&mut app, egui::Key::Enter, egui::Modifiers::NONE);
        assert_eq!(app.tracks.len(), 3);
        assert_eq!(app.tracks[2].kind, crate::TrackKind::Sample);
        assert!(!crate::ui::tracks::add_track_popup_open(&ctx));
        frame(&mut app, egui::Key::T, CTRL);
        frame(&mut app, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(!crate::ui::tracks::add_track_popup_open(&ctx));
        assert_eq!(app.tracks.len(), 3, "Esc created nothing");
    }

    #[test]
    fn a_remapped_action_fires_on_its_new_chord_only() {
        let (mut app, ctx) = app();
        let overrides = serde_json::from_str(r#"{"new_track": "Ctrl+B"}"#).unwrap();
        crate::actions::install(&ctx, crate::actions::Keymap::new(Some(&overrides)));
        press_in_panel(&mut app, &ctx, egui::Key::T, CTRL);
        assert!(
            !crate::ui::tracks::add_track_popup_open(&ctx),
            "the old chord is free"
        );
        press_in_panel(&mut app, &ctx, egui::Key::B, CTRL);
        assert!(crate::ui::tracks::add_track_popup_open(&ctx));
        let help = crate::actions::help_groups(&ctx, FIXED_KEYS, crate::actions::Window::Main);
        let rows = help.iter().flat_map(|g| g.1.iter());
        assert!(rows
            .into_iter()
            .any(|r| r.0 == "Ctrl + B" && r.1 == "Add a track"));
    }

    #[test]
    fn f1_opens_the_shortcuts_window_and_esc_closes_it() {
        let (mut app, ctx) = app();
        press(&mut app, &ctx, egui::Key::F1, egui::Modifiers::NONE);
        assert!(app.dialogs.show_shortcuts_help);
        let drawn = ctx.memory(|m| m.area_rect(egui::Id::new(("main_window", "shortcuts_window"))));
        assert!(drawn.is_some(), "the window drew");
        press(&mut app, &ctx, egui::Key::Escape, egui::Modifiers::NONE);
        assert!(!app.dialogs.show_shortcuts_help);
    }

    #[test]
    fn ctrl_page_down_and_up_step_the_browser_tabs_only_while_it_has_the_keyboard() {
        use crate::ui::LeftTab;
        let (mut app, ctx) = app();
        app.left_tab = LeftTab::Samples;
        for (key, expected) in [
            (egui::Key::PageDown, [1, 2, 3, 0]),
            (egui::Key::PageUp, [3, 2, 1, 0]),
        ] {
            app.browser_active = true;
            for at in expected {
                for down in [true, false] {
                    both_regions_frame(&mut app, &ctx, vec![key_event(key, down, CTRL)], CTRL);
                }
                assert_eq!(app.left_tab, LeftTab::ALL[at]);
            }
        }
        app.browser_active = false;
        both_regions_frame(
            &mut app,
            &ctx,
            vec![key_event(egui::Key::PageDown, true, CTRL)],
            CTRL,
        );
        assert_eq!(app.left_tab, LeftTab::Samples);
    }

    /// Tab from the Browser's Filter box only moves the keyboard between the regions: egui's own
    /// traversal would step into the sample rows (the arrows do that).
    #[test]
    fn tab_in_the_filter_box_moves_the_region_and_no_row_focus() {
        let dir = test_tmp::TestDir::new("slimphonic_tab_samples");
        for name in ["a.wav", "b.wav"] {
            crate::app_samples::sample_clip_instance_tests::write_test_wav(
                &dir.join(name),
                44100,
                441,
            );
        }
        let (mut app, ctx) = app();
        app.left_tab = crate::ui::LeftTab::Samples;
        app.sample_libraries = vec![crate::ui::SampleLibrary::new(
            "Drums".into(),
            dir.path().to_path_buf(),
        )];
        app.browser_active = true;
        app.left_tab_prev = crate::ui::LeftTab::Clips;
        app.browser_selection.sample = Some(dir.join("a.wav"));
        // The first frames leave the Filter box focused, as a tab switch does.
        for _ in 0..3 {
            both_regions_frame(&mut app, &ctx, Vec::new(), egui::Modifiers::NONE);
        }
        assert!(
            ctx.memory(|m| m.focused()).is_some(),
            "the filter box is focused"
        );
        for (modifiers, expected_active) in [
            (egui::Modifiers::NONE, false),
            (egui::Modifiers::NONE, true),
            (egui::Modifiers::SHIFT, false),
        ] {
            for pressed in [true, false] {
                let tab = key_event(egui::Key::Tab, pressed, modifiers);
                both_regions_frame(&mut app, &ctx, vec![tab], modifiers);
            }
            assert_eq!(ctx.memory(|m| m.focused()), None);
            assert_eq!(app.browser_active, expected_active);
            assert_eq!(app.browser_selection.sample, Some(dir.join("a.wav")));
        }
    }

    /// One frame of the keys, the Browser and the Tracks pane side by side.
    fn both_regions_frame(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        events: Vec<egui::Event>,
        modifiers: egui::Modifiers,
    ) -> egui::FullOutput {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1200.0, 700.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            modifiers,
            ..Default::default()
        };
        crate::headless_frame::run_frame(ctx, input, |ui| {
            app.handle_fixed_keys(&ui.ctx().clone());
            app.draw_file_browser(ui);
            app.draw_central_panel(ui);
        })
    }

    /// The black keyboard frame of whichever region has the keyboard lies inside that region:
    /// the Browser's ends where its separator line begins, the Tracks' starts where the line ends.
    #[test]
    fn the_keyboard_frame_is_black_and_inside_its_region() {
        let (mut app, ctx) = app();
        let frame_rect = |app: &mut SlimphonicApp, browser_active: bool| {
            app.browser_active = browser_active;
            both_regions_frame(app, &ctx, Vec::new(), egui::Modifiers::NONE);
            let out = both_regions_frame(app, &ctx, Vec::new(), egui::Modifiers::NONE);
            let mut found = Vec::new();
            for clipped in &out.shapes {
                crate::ui::panel_probe::walk(&clipped.shape, &mut |shape| {
                    if let egui::Shape::Rect(r) = shape {
                        if r.stroke.color == egui::Color32::BLACK && r.stroke.width == 1.0 {
                            found.push(r.rect);
                        }
                    }
                });
            }
            assert_eq!(found.len(), 1, "one black frame: {found:?}");
            found[0]
        };
        let browser = frame_rect(&mut app, true);
        let tracks = frame_rect(&mut app, false);
        assert_eq!(
            browser.max.x + 1.0,
            tracks.min.x,
            "the separator's pixel lies between"
        );
    }

    /// Nothing fires while a text field has the keyboard: Ctrl+A would
    /// select both tracks.
    #[test]
    fn the_keys_wait_while_a_text_field_has_focus() {
        let (mut app, ctx) = app();
        app.add_track(InstrumentKind::Bus);
        app.add_track(InstrumentKind::Bus);
        let before = app.selection.clone();
        let mut text = String::new();
        let mut first = true;
        for events in [
            Vec::new(),
            vec![egui::Event::Key {
                key: egui::Key::A,
                physical_key: Some(egui::Key::A),
                pressed: true,
                repeat: false,
                modifiers: CTRL,
            }],
        ] {
            let input = egui::RawInput {
                modifiers: CTRL,
                events,
                ..Default::default()
            };
            let _ = crate::headless_frame::run_frame(&ctx, input, |ui| {
                let ctx = &ui.ctx().clone();
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    let field = ui.text_edit_singleline(&mut text);
                    if first {
                        field.request_focus();
                        first = false;
                    }
                });
                app.handle_fixed_keys(ctx);
            });
        }
        assert_eq!(app.selection, before);
        assert_ne!(app.selection.track_ids().len(), 2);
    }
}
