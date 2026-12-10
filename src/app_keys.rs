//! The DAW-wide keys of the main window, fixed in every control scheme
//! (`plans/20261019.ControlSchemes.md`, section E): never a bare letter,
//! because the computer keyboard plays notes; only Ctrl/Shift chords,
//! function keys and navigation keys. Each handler runs once per frame
//! from `update()`, main window only, never while a text field has the
//! keyboard. A piano roll or plugin window is its own viewport and keeps
//! its own keys. `FIXED_KEYS` is the F1 list; the gesture rows in braces
//! read the scheme (`controls::shortcut_keys`).

use crate::SlimphonicApp;
use eframe::egui;

/// The main window's F1 help: every fixed key, then the scheme's gestures.
pub(crate) const FIXED_KEYS: crate::ui::ShortcutGroups = &[
    (
        "Project",
        &[
            ("Ctrl + N", "New project"),
            ("Ctrl + O", "Open a project"),
            ("Ctrl + S", "Save (a never-saved project asks where)"),
            ("Ctrl + Shift + S", "Save As"),
            ("Ctrl + Shift + E", "Export the song to audio files"),
        ],
    ),
    (
        "Transport",
        &[
            ("Space", "Play, or stop while playing"),
            ("Ctrl + Space", "Audition the loaded clip on its own"),
            ("Home / End", "Start position to the song's start / end"),
            ("Ctrl + Shift + R / F9", "Record on or off"),
            ("Ctrl + Shift + M", "Metronome on or off"),
            ("`", "A/B: the song, or the last selected reference track"),
        ],
    ),
    (
        "Selection",
        &[
            ("Ctrl + A", "Select every clip"),
            ("Ctrl + Shift + A", "Deselect everything"),
            ("Esc", "Drop the clip selection"),
            ("{select}", "Toggle one track into or out of the selection"),
            ("{range}", "Select the tracks from the anchor to the click"),
        ],
    ),
    (
        "Clips",
        &[
            ("F2 / Ctrl + R", "Rename the selected clip or tracks"),
            ("{rename}", "Rename the name under the pointer"),
            ("Ctrl + D", "Duplicate the selected clip right after itself"),
            ("Ctrl + C", "Copy the selected clips"),
            ("Ctrl + X", "Cut the selected clips"),
            (
                "Ctrl + V",
                "Paste at the playhead on the selected track, keeping the clips' row offsets",
            ),
            ("Ctrl + E", "Split the selected clips at the playhead; both halves stay selected"),
            (
                "Alt + Q / Ctrl + U",
                "Move the selected clips' starts onto the grid",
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
            ("Delete / Backspace", "Remove the selected clips"),
            ("{copy}", "Drag a copy of a clip"),
            ("{snap}", "Ignore the grid while dragging"),
            (
                "{delete}",
                "Delete a clip, note or automation point; the eraser",
            ),
            ("{menu}", "A clip's menu (Open, Rename, Remove)"),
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
            ("3", "Cut: a click on a clip cuts it at the line; a click on a selected clip cuts every selected clip there; a drag from one lane to another cuts every clip the line crosses (frozen tracks and the tempo row are left alone); the right button also removes each shorter part; Esc drops the line"),
            ("{cut_repeat}", "In Cut: cut on every grid line from the click to the clip's end"),
            ("4", "Listen: press and hold on a lane to hear the song from the grid line at or left of the pointer; letting go stops it and puts the playhead back; nothing is edited"),
        ],
    ),
    (
        "View",
        &[
            ("Ctrl + + / Ctrl + =", "Zoom in"),
            ("Ctrl + -", "Zoom out"),
            ("Ctrl + 0", "Reset the view: zoom and track heights"),
            ("Ctrl + Scroll", "Zoom around the pointer"),
            ("Middle-drag", "Pan"),
            ("Ctrl + 1 / Ctrl + 2", "Finer / coarser grid"),
            ("Ctrl + 3", "Triplet grid on or off"),
            ("Alt + S", "Snap on or off"),
            ("Ctrl + T", "New instrument track"),
            (
                "Ctrl + G / Ctrl + Shift + G",
                "Group / ungroup the selected tracks",
            ),
            ("Ctrl + L", "Link the last tweaked knob and controller"),
            ("F11", "Full screen"),
            ("F1", "This list"),
        ],
    ),
    (
        "Undo",
        &[
            ("Ctrl + Z", "Undo"),
            ("Ctrl + Shift + Z / Ctrl + Y", "Redo"),
        ],
    ),
];

/// Zoom step of Ctrl + / Ctrl -: the visible span shrinks or grows by this.
const ZOOM_STEP: f32 = 1.25;

impl SlimphonicApp {
    /// Every fixed key of the main window, once per frame. Ctrl + 0 / + / -
    /// are consumed so egui's own UI zoom on the same keys does not run.
    pub(crate) fn handle_fixed_keys(&mut self, ctx: &egui::Context) {
        if ctx.egui_wants_keyboard_input() {
            return;
        }
        let mods = ctx.input(|i| i.modifiers);
        let (ctrl, shift, alt) = (mods.command, mods.shift, mods.alt);
        let pressed = |key: egui::Key| ctx.input(|i| i.key_pressed(key));
        let consumed = |key: egui::Key| {
            let shortcut = egui::KeyboardShortcut::new(egui::Modifiers::COMMAND, key);
            ctx.input_mut(|i| i.consume_shortcut(&shortcut))
        };
        let plain = !ctrl && !shift && !alt;

        if let Some(tool) = crate::ui::widgets::EditTool::pressed(ctx) {
            self.tracks_view.tool = tool;
        }

        // Project.
        if ctrl && !alt {
            if !shift && pressed(egui::Key::N) {
                self.file_new();
            }
            if !shift && pressed(egui::Key::O) {
                self.file_open();
            }
            if pressed(egui::Key::S) {
                if shift {
                    self.file_save_as();
                } else {
                    self.file_save();
                }
            }
        }

        if plain {
            self.handle_ab_key(ctx);
        }

        // Transport.
        if plain && pressed(egui::Key::Home) {
            self.click_ruler_at(0.0);
        }
        if plain && pressed(egui::Key::End) {
            let end = self.song_length_beats_on(&self.played_map());
            self.click_ruler_at(end);
        }
        if (ctrl && shift && !alt && pressed(egui::Key::R)) || (plain && pressed(egui::Key::F9)) {
            self.toggle_record_button();
        }
        if ctrl && shift && !alt && pressed(egui::Key::M) {
            self.metronome_enabled = !self.metronome_enabled;
        }

        // Selection.
        if ctrl && !alt && pressed(egui::Key::A) {
            if shift {
                self.deselect_everything();
            } else {
                self.select_all_clips();
            }
        }
        if plain && pressed(egui::Key::Escape) && self.link.launch.is_some() {
            self.cancel_link_launch();
        }
        if plain && pressed(egui::Key::Escape) && self.dragging.is_none() {
            self.deselect_clips_and_section();
        }

        // Clips.
        if self.dragging.is_none() {
            if ctrl && !shift && !alt && pressed(egui::Key::E) {
                self.split_selected_clips_at_playhead();
            }
            if (alt && !ctrl && !shift && pressed(egui::Key::Q))
                || (ctrl && !shift && !alt && pressed(egui::Key::U))
            {
                self.quantize_selected_clips_start();
            }
            // The Browser reads the arrows itself while it has the keyboard.
            if !self.browser_active && !self.clip_selection.is_empty() {
                let fine = crate::controls::current().precision().held(&mods);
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
        if plain && !self.browser_active {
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
        if ctrl && !alt {
            if consumed(egui::Key::Plus) || consumed(egui::Key::Equals) {
                self.zoom_tracks(ZOOM_STEP);
            }
            if consumed(egui::Key::Minus) {
                self.zoom_tracks(1.0 / ZOOM_STEP);
            }
            if consumed(egui::Key::Num0) {
                self.reset_view();
            }
            if !shift && pressed(egui::Key::Num1) {
                self.grid_division = grid_finer(self.grid_division);
                crate::edit_history::note_view_change();
            }
            if !shift && pressed(egui::Key::Num2) {
                self.grid_division = grid_coarser(self.grid_division);
                crate::edit_history::note_view_change();
            }
            if !shift && pressed(egui::Key::Num3) {
                self.grid_division = grid_triplets_toggled(self.grid_division);
                crate::edit_history::note_view_change();
            }
            if !shift && pressed(egui::Key::T) {
                self.add_empty_instrument_track();
            }
        }
        if plain && pressed(egui::Key::F11) {
            let full = ctx.input(|i| i.viewport().fullscreen.unwrap_or(false));
            ctx.send_viewport_cmd(egui::ViewportCommand::Fullscreen(!full));
        }
        if plain && pressed(egui::Key::F1) {
            self.dialogs.show_shortcuts_help = !self.dialogs.show_shortcuts_help;
        }
    }

    /// The main window's F1 list, drawn after the panes.
    pub(crate) fn draw_shortcuts_help(&mut self, ctx: &egui::Context) {
        crate::ui::shortcuts_window(
            ctx,
            "main_window",
            "Shortcuts",
            &mut self.dialogs.show_shortcuts_help,
            FIXED_KEYS,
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
        let visible = (self.tracks_view.tracks_visible_bars * bar).max(0.01);
        let centre = self.tracks_view.tracks_scroll_beats + visible / 2.0;
        let new_visible = (visible / factor).clamp(min, total.max(min));
        self.tracks_view.tracks_scroll_beats =
            (centre - new_visible / 2.0).clamp(0.0, (total - new_visible).max(0.0));
        self.tracks_view.tracks_visible_bars = new_visible / bar;
    }

    /// Ctrl + 0: the zoom and scroll of a fresh project and every track at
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

    /// One frame with `key` pressed under `modifiers`, then a plain frame.
    fn press(
        app: &mut SlimphonicApp,
        ctx: &egui::Context,
        key: egui::Key,
        modifiers: egui::Modifiers,
    ) {
        let frame = |app: &mut SlimphonicApp, events: Vec<egui::Event>, modifiers| {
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
                app.draw_shortcuts_help(ctx);
            });
        };
        frame(
            app,
            vec![egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: true,
                repeat: false,
                modifiers,
            }],
            modifiers,
        );
        frame(
            app,
            vec![egui::Event::Key {
                key,
                physical_key: Some(key),
                pressed: false,
                repeat: false,
                modifiers,
            }],
            modifiers,
        );
        frame(app, Vec::new(), egui::Modifiers::NONE);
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
    fn the_precision_modifier_with_right_moves_the_clips_by_a_fine_step() {
        use crate::controls::Modifier;
        let (mut app, ctx, [a, b]) = two_selected_clips([4.0, 6.0]);
        let mods = match crate::controls::current().precision() {
            Modifier::Shift => egui::Modifiers::SHIFT,
            Modifier::Ctrl => egui::Modifiers::COMMAND,
            Modifier::Alt => egui::Modifiers::ALT,
        };
        press(&mut app, &ctx, egui::Key::ArrowRight, mods);
        let fine = crate::span_edit::FINE_NUDGE_BEATS as f32;
        assert!((start_of(&app, a) - (4.0 + fine)).abs() < 1e-5);
        assert!((start_of(&app, b) - (6.0 + fine)).abs() < 1e-5);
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
    fn the_track_arrows_do_nothing_while_the_browser_is_active() {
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
        let before = app.tracks_view.tracks_visible_bars;
        press(&mut app, &ctx, egui::Key::Plus, CTRL);
        assert!((app.tracks_view.tracks_visible_bars - before / ZOOM_STEP).abs() < 1e-4);
        press(&mut app, &ctx, egui::Key::Minus, CTRL);
        assert!((app.tracks_view.tracks_visible_bars - before).abs() < 1e-4);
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
        press(&mut app, &ctx, egui::Key::T, CTRL);
        assert_eq!(app.tracks.len(), 2, "Ctrl+T adds an instrument track");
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
