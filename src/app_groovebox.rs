//! The Slim Groovebox's pattern on its track (`plans/20261025.SlimGroovebox.md`): a
//! `Track::groovebox` exists exactly while the track's instrument is the Groovebox, rides
//! every undo checkpoint and the project file, and changes through one edit path whose
//! gestures fold into app undo steps as a generator's do. Removing the last row also
//! empties its pad, in the same step, with the plugin's state on the checkpoint so undo
//! brings the sample back.

use crate::edit_history::GestureEdge;
use crate::midi_generator::groovebox::Groovebox;
use crate::{SlimphonicApp, Track};

/// Gives `track` its pattern when its instrument is the Groovebox (keeping one it already
/// has: an undo or a load sets it first) and drops it otherwise.
pub(crate) fn sync_groovebox(track: &mut Track, ts: crate::time_signature::TimeSignature) {
    let is_groovebox = track
        .slot
        .handle()
        .is_some_and(|h| h.plugin_id() == crate::BUNDLED_GROOVEBOX_ID);
    if is_groovebox {
        track.groovebox.get_or_insert_with(|| Groovebox::new(ts));
    } else {
        track.groovebox = None;
    }
}

impl SlimphonicApp {
    /// The index of track `track_id` if it holds a Groovebox pattern.
    fn groovebox_track(&self, track_id: u64) -> Option<usize> {
        self.tracks
            .iter()
            .position(|t| t.id == track_id && t.groovebox.is_some())
    }

    /// One frame's edit of a Groovebox's pattern: `Begin` and `Instant` open an undo
    /// step, `Continue` folds into the one its gesture opened (`gesture_step`).
    pub(crate) fn apply_groovebox_edit(
        &mut self,
        track_id: u64,
        groovebox: Groovebox,
        gesture: GestureEdge,
    ) {
        let Some(idx) = self.groovebox_track(track_id) else {
            return;
        };
        if self.tracks[idx].groovebox.as_ref() == Some(&groovebox) {
            self.undo.frame_changed_nothing(gesture);
            return;
        }
        let checkpoint = |app: &mut Self| {
            app.push_app_undo();
            app.record_window_step(idx);
        };
        self.gesture_step(gesture, checkpoint, |app| {
            app.tracks[idx].groovebox = Some(groovebox)
        });
    }

    /// Names the clip the Groovebox of track `track_id` bakes, one undo step; the track's own
    /// name is the default, so typing it back empties the name.
    pub(crate) fn rename_groovebox(&mut self, track_id: u64, name: &str) {
        let Some(idx) = self.groovebox_track(track_id) else {
            return;
        };
        let mut groovebox = self.tracks[idx].groovebox.clone().expect("groovebox_track");
        groovebox.name = if name == self.tracks[idx].name {
            String::new()
        } else {
            name.to_string()
        };
        self.apply_groovebox_edit(track_id, groovebox, GestureEdge::Instant);
    }

    /// What the Groovebox panel of track `track_id` did this frame.
    pub(crate) fn apply_groovebox_output(
        &mut self,
        track_id: u64,
        out: crate::ui::groovebox_ui::GrooveboxOutput,
    ) {
        if let Some((groovebox, gesture)) = out.edit {
            self.apply_groovebox_edit(track_id, groovebox, gesture);
        }
        if let Some(name) = out.renamed {
            let window = crate::editor_window::EditorWindow::Instrument(track_id);
            self.commit_editor_name(window, &name);
        }
        if out.add_row {
            self.add_groovebox_row(track_id);
        }
        if out.init {
            self.init_groovebox(track_id);
        }
        if out.remove_row {
            self.remove_groovebox_row(track_id);
        }
        if out.bake {
            self.bake_groovebox(track_id);
        }
    }

    /// Once a frame: no row is ever hidden while its pad holds a sample, so a kit loaded
    /// by a preset, a kit import or a sample dropped on a pad shows its rows. A pad with a
    /// sample (or a name of its own) is named in `clap.note-name`, cached on the plugin's
    /// main-thread half, under its own key; `pad_names` puts each name back on its pad.
    /// Only grows: a smaller kit leaves the rows, the last removable.
    pub(crate) fn grow_groovebox_rows_to_filled_pads(&mut self) {
        use crate::midi_generator::groovebox::{FIRST_PAD_NOTE, MAX_ROWS};
        for track in &mut self.tracks {
            let Some(groovebox) = track.groovebox.as_mut() else {
                continue;
            };
            let highest = crate::ui::groovebox_ui::pad_names(&track.track)
                .iter()
                .filter_map(|n| usize::try_from(n.key - i16::from(FIRST_PAD_NOTE)).ok())
                .filter(|&pad| pad < MAX_ROWS)
                .max();
            if let Some(pad) = highest {
                if pad + 1 > groovebox.row_count() {
                    groovebox.rows = pad as u8 + 1;
                }
            }
        }
    }

    /// "Bake MIDI" (O6b): one pass of the selected slot as a library clip, "Groovebox A 1"
    /// (the next free number), looping over the pattern, placed on the Groovebox's own track
    /// where the pattern sits (the bar under the playhead, or where Groovebox Play began),
    /// one undo step. Stopped, the playhead then moves to the clip's end, so the next sketch
    /// sits after it. The pattern stays as it is.
    pub(crate) fn bake_groovebox(&mut self, track_id: u64) {
        let Some(idx) = self.groovebox_track(track_id) else {
            return;
        };
        if self.refuse_if_lane_held(idx) {
            return;
        }
        let Some(groovebox) = self.tracks[idx].groovebox.as_ref() else {
            return;
        };
        let slot = groovebox.selected;
        let notes = self.render_groovebox(idx, slot).notes;
        let pattern_beats = crate::app_groovebox_play::pattern_beats(groovebox);
        let base = match groovebox.name.trim() {
            "" => self.tracks[idx].name.clone(),
            named => named.to_string(),
        };
        let taken = |n: &str| self.midi_library.iter().any(|c| c.name == n);
        let name = crate::names::make_unique_name(&base, taken).unwrap_or_else(|| {
            (1..)
                .map(|n| format!("{base} {n}"))
                .find(|name| !taken(name))
                .unwrap_or_default()
        });
        let anchor = self
            .groovebox_play
            .as_ref()
            .filter(|p| p.track_id == track_id)
            .map_or_else(
                || self.floor_to_bar(self.playhead_beats.max(0.0)),
                |p| p.anchor,
            );
        self.place_new_midi_clip(idx, name.clone(), notes, anchor, pattern_beats);
        if !self.playing {
            let end = anchor + pattern_beats;
            self.playhead_beats = end;
            if let Some(audio) = &self.audio {
                audio.seek(end);
            }
        }
        self.status.info(format!("Baked {name} onto the track."));
    }

    /// One pass of slot `slot` of track `idx`'s pattern, the pads in Run read off its kit.
    pub(crate) fn render_groovebox(
        &self,
        idx: usize,
        slot: usize,
    ) -> crate::midi_generator::Rendered {
        use crate::midi_generator::groovebox::MAX_ROWS;
        let track = &self.tracks[idx];
        let mut groovebox = track
            .groovebox
            .clone()
            .unwrap_or_else(|| Groovebox::new(self.time_sig()));
        groovebox.selected = slot;
        let run: [bool; MAX_ROWS] = match track.slot.handle() {
            Some(handle) => crate::ui::groovebox_ui::run_rows(handle),
            None => [false; MAX_ROWS],
        };
        let keys = crate::ui::groovebox_ui::pad_keys(&track.track);
        let mut next_id = 0;
        groovebox.render(&run, &keys, &mut next_id)
    }

    /// Adds a row (the next pad) at the bottom, one undo step; nothing at 16 rows.
    pub(crate) fn add_groovebox_row(&mut self, track_id: u64) {
        let Some(idx) = self.groovebox_track(track_id) else {
            return;
        };
        let mut groovebox = self.tracks[idx]
            .groovebox
            .clone()
            .unwrap_or_else(|| Groovebox::new(self.time_sig()));
        if groovebox.add_row() {
            self.apply_groovebox_edit(track_id, groovebox, GestureEdge::Instant);
        }
    }

    /// The Init button's pattern half (the kit's parameters are reset by the preset bar):
    /// one row, empty steps, the default length, and every pad empty, one undo step that
    /// also brings the pads' samples back as the checkpoint held them.
    pub(crate) fn init_groovebox(&mut self, track_id: u64) {
        let Some(idx) = self.groovebox_track(track_id) else {
            return;
        };
        let init = Groovebox::new(self.time_sig());
        self.push_app_undo();
        self.stash_outgoing_instrument_state(idx);
        self.tracks[idx].groovebox = Some(init);
        self.record_window_step(idx);
        self.tracks[idx].track.with_clap_main_thread(|main| {
            for pad in 0..crate::midi_generator::groovebox::MAX_ROWS {
                main.clear_drum_pad(pad as u32);
            }
        });
    }

    /// Removes the last row and empties its pad (sample and name), one undo step that
    /// also brings the pad back; nothing at one row.
    pub(crate) fn remove_groovebox_row(&mut self, track_id: u64) {
        let Some(idx) = self.groovebox_track(track_id) else {
            return;
        };
        let Some(mut groovebox) = self.tracks[idx].groovebox.clone() else {
            return;
        };
        let pad = groovebox.row_count() - 1;
        if !groovebox.remove_last_row() {
            return;
        }
        self.push_app_undo();
        self.stash_outgoing_instrument_state(idx);
        self.tracks[idx].groovebox = Some(groovebox);
        self.record_window_step(idx);
        self.tracks[idx]
            .track
            .with_clap_main_thread(|main| main.clear_drum_pad(pad as u32));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::edit_history::{UndoLane, UndoStep};
    use std::path::PathBuf;

    fn drumkit() -> PathBuf {
        crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap")
    }

    fn app_with(plugin_id: &str) -> (SlimphonicApp, usize) {
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track_with_clap_plugin(&drumkit(), plugin_id, "Beat");
        (app, idx)
    }

    fn tone_wav(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("groovebox_{tag}_{}.wav", std::process::id()));
        let tone: Vec<f32> = (0..4800).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        wav_writer::write_wav_f32(&path, 1, 48_000, &tone).unwrap();
        path
    }

    #[test]
    fn only_a_groovebox_track_holds_a_pattern_and_a_swap_drops_it() {
        let (app, kit) = app_with(crate::BUNDLED_DRUMKIT_ID);
        assert!(app.tracks[kit].groovebox.is_none());
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        assert_eq!(app.tracks[idx].groovebox.as_ref().map(|g| g.rows), Some(1));
        app.change_instrument_to_clap_plugin(
            idx,
            &drumkit(),
            crate::BUNDLED_DRUMKIT_ID,
            "Slim Drum Kit",
        );
        assert!(app.tracks[idx].groovebox.is_none());
        app.undo();
        assert!(
            app.tracks[idx].groovebox.is_some(),
            "undo brings the pattern back"
        );
    }

    #[test]
    fn a_drag_is_one_undo_step_and_a_click_another() {
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        let id = app.tracks[idx].id;
        let mut g = app.tracks[idx].groovebox.clone().unwrap();
        for (k, gesture) in [
            GestureEdge::Begin,
            GestureEdge::Continue,
            GestureEdge::Continue,
        ]
        .into_iter()
        .enumerate()
        {
            g.pattern_mut().rows[0].steps[0] = 40 + k as u8;
            app.apply_groovebox_edit(id, g.clone(), gesture);
        }
        g.pattern_mut().rows[0].steps[4] = 100;
        app.apply_groovebox_edit(id, g, GestureEdge::Instant);
        let steps = |app: &SlimphonicApp| {
            app.tracks[idx].groovebox.as_ref().unwrap().slots[0].rows[0].steps
        };
        assert_eq!((steps(&app)[0], steps(&app)[4]), (42, 100));
        app.undo();
        assert_eq!(
            (steps(&app)[0], steps(&app)[4]),
            (42, 0),
            "the click undone alone"
        );
        app.undo();
        assert_eq!(steps(&app)[0], 0, "the whole drag in one step");
    }

    fn project_dir(tag: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("groovebox_project_{tag}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_pattern_survives_save_and_reload() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
            let id = app.tracks[idx].id;
            app.add_groovebox_row(id);
            let mut g = app.tracks[idx].groovebox.clone().unwrap();
            g.length = 12;
            g.selected = 2;
            let row = &mut g.slots[2].rows[1];
            row.note_length = 3;
            row.offset_pct = 25;
            row.velocity = 90;
            row.steps[0] = 127;
            row.pitch[0] = 5;
            row.pan[0] = -4;
            row.steps[31] = 10;
            app.apply_groovebox_edit(id, g.clone(), GestureEdge::Instant);

            let dir = project_dir("round_trip");
            app.save_project_as(dir.clone()).expect("save as");
            let mut reopened = SlimphonicApp::for_test();
            reopened.open_project(dir.clone()).expect("open");
            let msg = reopened.status.text().unwrap_or_default().to_string();
            assert!(!msg.contains("issues"), "a clean load: {msg:?}");
            assert_eq!(reopened.tracks[0].groovebox.as_ref(), Some(&g));
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn a_bad_pattern_loads_repaired_with_warnings() {
        crate::settings::with_temp_config_home(|| {
            let (mut app, _) = app_with(crate::BUNDLED_GROOVEBOX_ID);
            let dir = project_dir("bad");
            app.save_project_as(dir.clone()).expect("save as");
            let id = crate::project::saved_lanes(&dir)[0].id;
            let sound = dir.join(crate::project::pieces::sound_file(id));
            crate::project::edit_piece(&sound, |s: &mut crate::project::pieces::Sound| {
                let g = s.groovebox.as_mut().unwrap();
                g.length = 13;
                g.rows = 40;
                g.slots[0].rows[0].steps = vec![1, 2, 3];
            });

            let mut reopened = SlimphonicApp::for_test();
            reopened.open_project(dir.clone()).expect("open");
            let msg = reopened.status.text().unwrap_or_default().to_string();
            for needle in [
                "Length 13",
                "row count 40 clamped to 16",
                "steps must be 32",
            ] {
                assert_eq!(msg.matches(needle).count(), 1, "{needle}: {msg:?}");
            }
            let g = reopened.tracks[0].groovebox.as_ref().unwrap();
            assert_eq!((g.length, g.rows), (12, 16));
            std::fs::remove_dir_all(&dir).ok();
        });
    }

    #[test]
    fn a_sample_on_a_pad_past_the_rows_shows_its_row() {
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        let wav = tone_wav("grow");
        let loaded = app.tracks[idx]
            .track
            .with_clap_main_thread(|main| main.load_drum_pad(5, &wav.display().to_string()));
        assert_eq!(loaded, Some(true));
        app.grow_groovebox_rows_to_filled_pads();
        assert_eq!(app.tracks[idx].groovebox.as_ref().unwrap().rows, 6);
        app.tracks[idx]
            .track
            .with_clap_main_thread(|main| main.clear_drum_pad(5));
        app.grow_groovebox_rows_to_filled_pads();
        assert_eq!(
            app.tracks[idx].groovebox.as_ref().unwrap().rows,
            6,
            "never shrinks"
        );
        std::fs::remove_file(&wav).ok();
    }

    /// The Groovebox keeps its 16 rows: a sample on pad 21 (which now gets a key of its
    /// own) adds no row, and the rows keep the first 16 pads' keys.
    #[test]
    fn a_sample_on_a_pad_past_16_adds_no_row() {
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        let wav = tone_wav("past16");
        let track = app.tracks[idx].track.clone();
        let loaded =
            track.with_clap_main_thread(|main| main.load_drum_pad(20, &wav.display().to_string()));
        assert_eq!(loaded, Some(true));
        assert_eq!(
            track.with_clap_main_thread(|main| main.drum_pad_key(20)),
            Some(Some(56))
        );
        app.grow_groovebox_rows_to_filled_pads();
        assert_eq!(app.tracks[idx].groovebox.as_ref().unwrap().rows, 1);
        let keys = crate::ui::groovebox_ui::pad_keys(&track);
        assert_eq!(keys, std::array::from_fn(|row| 36 + row as u8));
        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn removing_the_last_row_empties_its_pad_and_undo_brings_the_sample_back() {
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        let id = app.tracks[idx].id;
        app.add_groovebox_row(id);
        let wav = tone_wav("remove_row");
        let loaded = app.tracks[idx]
            .track
            .with_clap_main_thread(|main| main.load_drum_pad(1, &wav.display().to_string()));
        assert_eq!(loaded, Some(true));
        let names = |app: &SlimphonicApp| app.tracks[idx].track.note_names_cached();
        let pad_named =
            |app: &SlimphonicApp| crate::midi_clip::note_name_override(37, &names(app)).is_some();
        assert!(pad_named(&app));

        app.remove_groovebox_row(id);
        assert_eq!(app.tracks[idx].groovebox.as_ref().unwrap().rows, 1);
        assert!(!pad_named(&app), "the pad is empty");
        app.undo();
        assert_eq!(app.tracks[idx].groovebox.as_ref().unwrap().rows, 2);
        assert!(pad_named(&app), "undo brings the sample back");
        app.redo();
        assert!(!pad_named(&app), "redo empties it again");
        app.remove_groovebox_row(id);
        assert_eq!(
            app.tracks[idx].groovebox.as_ref().unwrap().rows,
            1,
            "never below one row"
        );
        std::fs::remove_file(&wav).ok();
    }

    #[test]
    fn undo_of_a_removed_row_brings_back_the_kit_s_name_with_its_pads() {
        use crate::lock::LockIgnorePoison;
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        let id = app.tracks[idx].id;
        app.add_groovebox_row(id);
        let kits = test_tmp::TestDir::new("groovebox_kit_names");
        wav_writer::write_wav_f32(&kits.join("hit.wav"), 1, 48_000, &[0.5; 480]).unwrap();
        let load = |app: &SlimphonicApp, name: &str| {
            let region = "<region> sample=hit.wav key=36\n<region> sample=hit.wav key=37\n";
            let kit = kits.file(format!("{name}.sfz"), region);
            crate::ui::drumkit_ui::import_kit(&app.tracks[idx].track, &kit).unwrap();
            let bar = crate::ui::preset_ui::BarSnapshot::of_file(&kit, crate::BUNDLED_GROOVEBOX_ID);
            app.tracks[idx].slot.keep_bar(&bar);
        };
        let shown = |app: &SlimphonicApp| {
            let handle = app.tracks[idx].slot.handle().unwrap();
            handle.bar.lock_ignore_poison().name()
        };
        load(&app, "A");
        app.remove_groovebox_row(id);
        load(&app, "B");
        app.undo();
        assert_eq!(shown(&app), "A");
        app.redo();
        assert_eq!(shown(&app), "B");
    }

    #[test]
    fn the_window_undoes_and_redoes_its_own_pattern_edit_but_not_a_newer_one_elsewhere() {
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        let id = app.tracks[idx].id;
        let mut g = app.tracks[idx].groovebox.clone().unwrap();
        g.pattern_mut().rows[0].steps[0] = 100;
        app.apply_groovebox_edit(id, g, GestureEdge::Instant);
        assert_eq!(
            app.tracks[idx].window_lanes.take(UndoStep::Undo),
            Some(UndoLane::App)
        );
        let step0 = |app: &SlimphonicApp| {
            app.tracks[idx].groovebox.as_ref().unwrap().pattern().rows[0].steps[0]
        };
        app.step_window_app_undo(id, UndoStep::Undo);
        assert_eq!(step0(&app), 0);
        app.step_window_app_undo(id, UndoStep::Redo);
        assert_eq!(step0(&app), 100);

        app.push_app_undo();
        app.tracks[idx].name = "Renamed".to_string();
        app.step_window_app_undo(id, UndoStep::Undo);
        assert_eq!(
            step0(&app),
            100,
            "the rename is newer: left for the main window"
        );
        assert_eq!(app.tracks[idx].name, "Renamed");
        assert!(app
            .status
            .text()
            .is_some_and(|m| m.contains("outside this window")));
    }

    #[test]
    fn a_main_window_undo_of_a_pattern_edit_leaves_the_windows_next_ctrl_z_on_its_knob() {
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        let id = app.tracks[idx].id;
        app.tracks[idx].window_lanes.record(UndoLane::Params);
        let mut g = app.tracks[idx].groovebox.clone().unwrap();
        g.pattern_mut().rows[0].steps[0] = 100;
        app.apply_groovebox_edit(id, g, GestureEdge::Instant);
        app.undo();
        assert_eq!(
            app.tracks[idx].window_lanes.take(UndoStep::Undo),
            Some(UndoLane::Params),
            "the pattern step is gone: the window's newest edit is its knob"
        );
    }

    #[test]
    fn a_main_window_instrument_swap_is_not_the_windows_step() {
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        let id = app.tracks[idx].id;
        let mut g = app.tracks[idx].groovebox.clone().unwrap();
        g.pattern_mut().rows[0].steps[0] = 100;
        app.apply_groovebox_edit(id, g, GestureEdge::Instant);
        app.change_instrument_to_clap_plugin(
            idx,
            &drumkit(),
            crate::BUNDLED_DRUMKIT_ID,
            "Slim Drum Kit",
        );
        app.step_window_app_undo(id, UndoStep::Undo);
        assert!(
            app.tracks[idx].groovebox.is_none(),
            "the window's Ctrl+Z left the newer swap alone"
        );
    }

    #[test]
    fn bake_stores_each_note_at_its_level_scaled_by_the_rows_velocity() {
        use crate::midi_generator::steps::{ACCENT_LEVEL, NORMAL_LEVEL};
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        let id = app.tracks[idx].id;
        let mut g = app.tracks[idx].groovebox.clone().unwrap();
        let row = &mut g.slots[0].rows[0];
        row.velocity = 60;
        row.steps[0] = NORMAL_LEVEL;
        row.steps[4] = ACCENT_LEVEL;
        row.steps[8] = 50;
        app.apply_groovebox_edit(id, g, GestureEdge::Instant);
        app.bake_groovebox(id);
        let clip = app.midi_library.last().unwrap();
        let played: Vec<(f32, u8)> = clip
            .notes
            .iter()
            .map(|n| (n.start_beat, n.velocity))
            .collect();
        assert_eq!(played, [(0.0, 60), (1.0, 76), (2.0, 30)]);
    }

    #[test]
    fn bake_places_a_looping_clip_per_slot_moves_the_playhead_and_keeps_the_pattern() {
        let (mut app, idx) = app_with(crate::BUNDLED_GROOVEBOX_ID);
        let id = app.tracks[idx].id;
        let mut g = app.tracks[idx].groovebox.clone().unwrap();
        g.length = 12;
        g.slots[0].rows[0].steps[0] = 100;
        g.slots[0].rows[0].steps[4] = 90;
        g.slots[1].rows[0].steps[8] = 80;
        app.apply_groovebox_edit(id, g.clone(), GestureEdge::Instant);
        let clips_before = app.midi_library.len();
        app.playhead_beats = 5.0;

        app.bake_groovebox(id);
        let clip = app.midi_library.last().unwrap();
        assert_eq!(clip.name, app.tracks[idx].name);
        let starts: Vec<(u8, f32, u8)> = clip
            .notes
            .iter()
            .map(|n| (n.note, n.start_beat, n.velocity))
            .collect();
        assert_eq!(starts, vec![(36, 0.0, 100), (36, 1.0, 90)]);
        assert_eq!(
            (clip.loop_start, clip.loop_end),
            (0.0, 3.0),
            "12 sixteenths"
        );
        let clip_id = clip.id;
        let placed = &app.tracks[idx].midi_instances;
        assert_eq!(placed.len(), 1, "on the Groovebox's own track");
        assert_eq!(placed[0].midi_id, clip_id);
        assert_eq!(placed[0].start_beat, 4.0, "at the bar under the playhead");
        assert_eq!(
            placed[0].length,
            crate::clip_placement::PlacementLength::Pinned(3.0),
            "one pass"
        );
        assert_eq!(app.playhead_beats, 7.0, "the playhead at the clip's end");
        assert_eq!(
            app.tracks[idx].groovebox.as_ref(),
            Some(&g),
            "the sketch stays"
        );

        app.bake_groovebox(id);
        let track_name = app.tracks[idx].name.clone();
        assert_eq!(
            app.midi_library.last().unwrap().name,
            format!("{track_name} 1"),
            "the track's name, made unique"
        );
        g.selected = 1;
        app.apply_groovebox_edit(id, g, GestureEdge::Instant);
        app.bake_groovebox(id);
        let b = app.midi_library.last().unwrap();
        assert_eq!(b.name, format!("{track_name} 2"));
        assert_eq!(b.notes[0].start_beat, 2.0);

        app.undo();
        assert_eq!(
            app.midi_library.len(),
            clips_before + 2,
            "one undo step per bake"
        );
    }
}
