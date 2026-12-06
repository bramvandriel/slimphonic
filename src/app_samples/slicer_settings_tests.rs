//! Tests: Slicer settings that stick (plan 4.5, B16), on the committed `sampler.clap`. A swap
//! keeps the settings and clears what described the old audio, in one undo step, with the
//! cleared table played for the new sample; a project load keeps every point; a new Sampler
//! opens in Playback with the method and knobs last set in any Sampler.

use crate::edit_history::GestureEdge;
use crate::ui::sampler_ui::{SliceAction, SliceEdit};
use crate::SlimphonicApp;
use sample_asset::{BeatGrid, SliceKnobs, SliceMethod, SliceTable};
use test_tmp::TestDir;

/// The second slice's key: White keys only puts it on D after the base C.
const SECOND: u8 = 62;

/// A Sampler track playing `first` (two seconds at 0.5); `second` (one second at 0.25) waits
/// to be swapped in. Every file and folder it made goes with it.
struct Rig {
    app: SlimphonicApp,
    idx: usize,
    first: std::path::PathBuf,
    second: std::path::PathBuf,
    project: TestDir,
}

impl Rig {
    fn new(tag: &str) -> Self {
        let file = |name: &str| {
            std::env::temp_dir().join(format!(
                "slimphonic_test_slicer_settings_{tag}_{name}_{}.wav",
                std::process::id()
            ))
        };
        let (first, second) = (file("first"), file("second"));
        wav_writer::write_wav_f32(&first, 1, 48_000, &[0.5; 96_000]).unwrap();
        wav_writer::write_wav_f32(&second, 1, 48_000, &[0.25; 48_000]).unwrap();
        let project = TestDir::new(&format!("slimphonic_test_slicer_settings_{tag}_project"));
        let mut app = SlimphonicApp::for_test();
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        app.load_wav_as_sampler(idx, &first);
        Self {
            app,
            idx,
            first,
            second,
            project,
        }
    }

    fn id(&self) -> u64 {
        self.app.tracks[self.idx].id
    }

    fn table(&self) -> SliceTable {
        self.app.tracks[self.idx]
            .track
            .sampler_slice_table()
            .expect("a Sampler")
    }

    fn set_param(&self, name: &str, value: f32) {
        match &self.app.tracks[self.idx].slot {
            crate::InstrumentSlot::Plugin(h) => crate::parameters::apply_user_edit(
                crate::effects::find_control(&h.controls, name).expect("the param"),
                value,
            ),
            _ => panic!("no plugin"),
        }
    }

    fn param(&self, idx: usize, name: &str) -> f32 {
        match &self.app.tracks[idx].slot {
            crate::InstrumentSlot::Plugin(h) => crate::effects::find_control(&h.controls, name)
                .expect("the param")
                .value
                .get(),
            _ => panic!("no plugin"),
        }
    }

    /// `blocks` blocks of 256 frames; the last block's left channel.
    fn render(&self, blocks: usize) -> Vec<f32> {
        let mut left = Vec::new();
        for _ in 0..blocks {
            let mut out = vec![0.0f32; 256 * 2];
            self.app.tracks[self.idx]
                .track
                .render_for_test(&mut out, 2, 48_000, 1.0, 1.0);
            left = out.iter().step_by(2).copied().collect();
        }
        left
    }

    /// The level `key` sounds at, a few blocks after its note-on (0 when it holds no slice).
    fn level_of(&self, key: u8) -> f32 {
        self.app.tracks[self.idx].track.note_on(key, 127);
        let block = self.render(4);
        block.iter().map(|s| s.abs()).sum::<f32>() / block.len() as f32
    }

    /// Slicer mode with two manual slices on White keys only, 60 and `SECOND`; the table it
    /// leaves.
    fn slice_in_two(&mut self) -> SliceTable {
        self.set_param("Mode", 1.0);
        self.render(2);
        let id = self.id();
        assert!(self
            .app
            .edit_slice_table(id, GestureEdge::Instant, |table| {
                table.set_method(SliceMethod::Manual);
                table.set_knobs(SliceKnobs {
                    count: 6,
                    grid: BeatGrid::Eighth,
                    ..SliceKnobs::DEFAULT
                });
                table.add_point(0.5);
                table.set_base_key(Some(60));
                table.set_white_keys(true);
            }));
        self.table()
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        std::fs::remove_file(&self.first).ok();
        std::fs::remove_file(&self.second).ok();
    }
}

/// A swap keeps the method, the knobs, White keys and the Mode, and clears the points and the
/// base key; the plugin picks a new base key for the new sample, and the table it plays is
/// the cleared one for the new sample (C1: the PCM first, then the clearing set).
#[test]
fn a_swap_keeps_the_settings_and_plays_the_cleared_table_for_the_new_sample() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("swap");
        let before = rig.slice_in_two();
        assert_eq!(before.manual_points().len(), 1);
        let old_level = rig.level_of(SECOND);
        assert!(old_level > 0.1, "the old second slice sounds: {old_level}");

        let second = rig.second.clone();
        rig.app.load_wav_as_sampler(rig.idx, &second);
        let after = rig.table();
        assert_eq!(after.method(), SliceMethod::Manual);
        assert_eq!(after.knobs(), before.knobs());
        assert!(after.white_keys());
        assert!(after.manual_points().is_empty());
        assert!(after.suppressed().is_empty());
        assert_eq!(rig.param(rig.idx, "Mode"), 1.0, "still Slicer mode");
        let slices = rig.app.tracks[rig.idx].track.sampler_slices().unwrap();
        assert_eq!(slices.slices.len(), 1, "Play Start alone");
        assert_eq!(after.base_key(), Some(slices.base_key), "picked for it");
        assert_ne!(slices.base_key, SECOND);

        assert_eq!(
            rig.level_of(SECOND),
            0.0,
            "the old slice's key plays nothing"
        );
        let new_level = rig.level_of(slices.base_key);
        assert!(
            (new_level - old_level / 2.0).abs() < old_level * 0.05,
            "the new sample's one slice: {new_level} against {old_level}"
        );
    });
}

/// The swap is one undo step: undo brings back the old sample with its points and base key,
/// playing; redo the new sample with the cleared table.
#[test]
fn undoing_a_swap_brings_back_the_old_sample_and_its_points_in_one_step() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("undo");
        let before = rig.slice_in_two();
        let old_level = rig.level_of(SECOND);
        let steps = rig.app.undo.undo_stack.len();
        let second = rig.second.clone();
        rig.app.load_wav_as_sampler(rig.idx, &second);
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1, "one step");
        let swapped = rig.table();

        rig.app.undo();
        assert_eq!(rig.table(), before);
        let path = |rig: &Rig| match &rig.app.tracks[rig.idx].slot {
            crate::InstrumentSlot::Plugin(h) => h.sample_path.lock().unwrap().clone(),
            _ => panic!("no plugin"),
        };
        assert_eq!(path(&rig).as_deref(), Some(rig.first.as_path()));
        let level = rig.level_of(SECOND);
        assert!(
            (level - old_level).abs() < old_level * 0.05,
            "the old second slice again: {level} against {old_level}"
        );

        rig.app.redo();
        assert_eq!(rig.table(), swapped);
        assert_eq!(path(&rig).as_deref(), Some(rig.second.as_path()));
    });
}

/// A project load is no swap: the reopened Sampler keeps its points and base key, and its own
/// method over the one remembered for new Samplers.
#[test]
fn a_reopened_project_keeps_its_manual_points_and_its_own_method() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("reopen");
        let before = rig.slice_in_two();
        rig.app
            .web_catalog
            .prefs
            .remember_slicing(SliceMethod::Beats, SliceKnobs::DEFAULT, 0.0);
        rig.app
            .save_project_as(rig.project.to_path_buf())
            .expect("save");
        let mut reopened = SlimphonicApp::for_test();
        reopened
            .open_project(rig.project.to_path_buf())
            .expect("open");
        let table = reopened.tracks[rig.idx]
            .track
            .sampler_slice_table()
            .expect("a Sampler");
        assert_eq!(table, before);
    });
}

/// Defaults on first use: Playback, Onsets, One-shot, Poly, Play Through off.
#[test]
fn a_new_sampler_without_remembered_settings_opens_on_the_plugins_defaults() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("defaults");
        let idx = rig.app.add_track(crate::InstrumentKind::Sampler);
        let table = rig.app.tracks[idx].track.sampler_slice_table().unwrap();
        assert_eq!(table.method(), SliceMethod::Onsets);
        assert_eq!(table.knobs(), SliceKnobs::DEFAULT);
        for name in ["Mode", "Slice Trigger", "Slice Voices", "Play Through"] {
            assert_eq!(rig.param(idx, name), 0.0, "{name}");
        }
    });
}

/// A method or knob change in one Sampler is what the next new Sampler starts from, in
/// Playback mode; the last change wins, and a restarted app still has it.
#[test]
fn a_new_sampler_opens_in_playback_with_the_last_method_and_knobs_set_anywhere() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("remember");
        let id = rig.id();
        let knobs = SliceKnobs {
            count: 12,
            grid: BeatGrid::Quarter,
            sensitivity: 0.25,
            min_length_ms: 80.0,
        };
        for edit in [
            SliceEdit::Method(SliceMethod::Beats),
            SliceEdit::Knobs(SliceKnobs { count: 9, ..knobs }),
            SliceEdit::Method(SliceMethod::Divisions),
            SliceEdit::Knobs(knobs),
        ] {
            rig.app.apply_slice_action(
                id,
                SliceAction {
                    edit,
                    gesture: GestureEdge::Instant,
                },
            );
        }
        let idx = rig.app.add_track(crate::InstrumentKind::Sampler);
        let table = rig.app.tracks[idx].track.sampler_slice_table().unwrap();
        assert_eq!(table.method(), SliceMethod::Divisions);
        assert_eq!(table.knobs(), knobs);
        assert_eq!(rig.param(idx, "Mode"), 0.0, "Playback");

        assert_eq!(
            crate::settings::load_plugin_prefs().sampler_slicing,
            None,
            "not written while it may still move"
        );
        let now = rig.app.ui_time;
        assert!(rig
            .app
            .web_catalog
            .prefs
            .write_rested_slicing(now)
            .is_none());
        assert!(matches!(
            rig.app.web_catalog.prefs.write_rested_slicing(now + 1.0),
            Some(Ok(()))
        ));
        let mut restarted = crate::plugin_prefs::PluginPrefs::default();
        restarted.apply_saved(&crate::settings::load_plugin_prefs());
        assert_eq!(
            restarted.remembered_slicing(),
            Some((SliceMethod::Divisions, knobs))
        );

        let manual = SliceEdit::Method(SliceMethod::Manual);
        rig.app.apply_slice_action(
            id,
            SliceAction {
                edit: manual,
                gesture: GestureEdge::Instant,
            },
        );
        let idx = rig.app.add_track(crate::InstrumentKind::Sampler);
        let table = rig.app.tracks[idx].track.sampler_slice_table().unwrap();
        assert_eq!(
            table.proposal_method(),
            SliceMethod::Manual,
            "plain Manual shows nothing"
        );
    });
}

/// A hand-edited file: knobs out of range are clamped, an unknown method gives the defaults.
#[test]
fn remembered_slicing_from_a_hand_edited_file_is_clamped_or_ignored() {
    let saved = |method: &str| crate::settings::PluginPrefsState {
        sampler_slicing: Some(crate::settings::SlicingSetting {
            method: method.to_string(),
            count: 250,
            grid: "1/32".to_string(),
            sensitivity: f32::NAN,
            min_length_ms: -3.0,
        }),
        ..Default::default()
    };
    let mut prefs = crate::plugin_prefs::PluginPrefs::default();
    prefs.apply_saved(&saved("onsets"));
    let (method, knobs) = prefs.remembered_slicing().unwrap();
    assert_eq!(method, SliceMethod::Onsets);
    assert_eq!(knobs.count, *sample_asset::COUNT_RANGE.end());
    assert_eq!(knobs.grid, BeatGrid::ThirtySecond);
    assert_eq!(knobs.sensitivity, SliceKnobs::DEFAULT.sensitivity);
    assert_eq!(
        knobs.min_length_ms,
        *sample_asset::MIN_LENGTH_MS_RANGE.start()
    );
    prefs.apply_saved(&saved("pitch"));
    assert_eq!(prefs.remembered_slicing(), None);
}

/// A test that did not redirect the settings never reads a remembered Slicer setting, so one
/// test's choice cannot reach another's new Sampler, nor the user's file.
#[test]
fn an_unredirected_test_reads_no_remembered_slicing() {
    assert_eq!(crate::settings::load_plugin_prefs().sampler_slicing, None);
}
