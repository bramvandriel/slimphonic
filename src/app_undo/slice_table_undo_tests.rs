//! Tests: the Sampler's slice table through the app on the committed `sampler.clap`: an edit
//! reads back and is one undo step both ways, undo cuts no voice, a drag of many sets is one
//! step, and the onsets go from being found to a list.

use crate::edit_history::GestureEdge;
use crate::SlimphonicApp;
use sample_asset::{SliceMethod, SliceTable};

/// A Sampler track playing a temporary mono WAV; the file goes with the rig.
struct Rig {
    app: SlimphonicApp,
    idx: usize,
    wav: std::path::PathBuf,
}

impl Rig {
    /// Two seconds at 0.5.
    fn new(tag: &str) -> Self {
        Self::with_samples(tag, &[0.5; 96_000])
    }

    fn with_samples(tag: &str, samples: &[f32]) -> Self {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        let wav = std::env::temp_dir().join(format!(
            "slimphonic_test_slices_{tag}_{}.wav",
            std::process::id()
        ));
        wav_writer::write_wav_f32(&wav, 1, 48_000, samples).unwrap();
        app.load_wav_as_sampler(idx, &wav);
        Self { app, idx, wav }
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

    fn slice_count(&self) -> usize {
        self.app.tracks[self.idx]
            .track
            .sampler_slices()
            .expect("a Sampler")
            .slices
            .len()
    }

    /// `blocks` blocks of 256 frames, left channel.
    fn render(&self, blocks: usize) -> Vec<f32> {
        let mut left = Vec::new();
        for _ in 0..blocks {
            let mut out = vec![0.0f32; 256 * 2];
            self.app.tracks[self.idx]
                .track
                .render_for_test(&mut out, 2, 48_000, 1.0, 1.0);
            left.extend(out.iter().step_by(2));
        }
        left
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        std::fs::remove_file(&self.wav).ok();
    }
}

fn divisions(count: u8) -> impl FnOnce(&mut SliceTable) {
    move |table| {
        table.set_method(SliceMethod::Divisions, &[]);
        let mut knobs = table.knobs();
        knobs.count = count;
        table.set_knobs(knobs);
    }
}

#[test]
fn a_slice_table_edit_reads_back_and_is_one_undo_step_both_ways() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("readback");
        let before = rig.table();
        let steps = rig.app.undo.undo_stack.len();
        assert!(rig
            .app
            .edit_slice_table(rig.id(), GestureEdge::Instant, divisions(8)));
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1);
        let edited = rig.table();
        assert_eq!(edited.method(), SliceMethod::Divisions);
        assert_eq!(edited.knobs().count, 8);
        assert_eq!(rig.slice_count(), 8, "resolved at once");
        let resolved = rig.app.tracks[rig.idx].track.sampler_slices().unwrap();
        assert!(!resolved.provisional);
        assert_eq!((resolved.over_max, resolved.keys_over_127), (0, 0));
        assert_eq!(resolved.slices[0].slice.key, Some(resolved.base_key));
        assert!(resolved
            .slices
            .iter()
            .all(|s| s.played_start <= s.slice.start));

        rig.app.undo();
        assert_eq!(rig.table(), before);
        assert_ne!(rig.slice_count(), 8);
        rig.app.redo();
        assert_eq!(rig.table(), edited);
        assert_eq!(rig.slice_count(), 8);

        assert!(
            !rig.app
                .edit_slice_table(rig.id(), GestureEdge::Instant, divisions(8)),
            "no change"
        );
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1, "no step for it");
    });
}

/// The voice sounding across the edit, its undo and its redo plays on without a step.
#[test]
fn undoing_and_redoing_a_slice_table_edit_cuts_no_voice() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("voice");
        rig.app.tracks[rig.idx].track.note_on(60, 127);
        let mut out = rig.render(4);
        rig.app
            .edit_slice_table(rig.id(), GestureEdge::Instant, divisions(4));
        out.extend(rig.render(2));
        rig.app.undo();
        out.extend(rig.render(2));
        rig.app.redo();
        out.extend(rig.render(2));
        let sounding = &out[512..];
        let level = sounding[0];
        assert!(level > 0.1, "the note sounds: {level}");
        assert!(
            sounding.iter().all(|s| (s - level).abs() < 1e-4),
            "one level throughout, the voice never cut"
        );
    });
}

/// A knob drag sets the table every frame: one undo step from its first change to its last.
#[test]
fn a_drag_of_many_sets_is_one_undo_step() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("drag");
        let before = rig.table();
        let steps = rig.app.undo.undo_stack.len();
        let sensitivity = |value: f32| {
            move |table: &mut SliceTable| {
                let mut knobs = table.knobs();
                knobs.sensitivity = value;
                table.set_knobs(knobs);
            }
        };
        let id = rig.id();
        rig.app
            .edit_slice_table(id, GestureEdge::Begin, sensitivity(0.6));
        for value in [0.7, 0.8, 0.9] {
            rig.app
                .edit_slice_table(id, GestureEdge::Continue, sensitivity(value));
        }
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1);
        assert_eq!(rig.table().knobs().sensitivity, 0.9);
        rig.app.undo();
        assert_eq!(rig.table(), before);
        rig.app.redo();
        assert_eq!(rig.table().knobs().sensitivity, 0.9);
    });
}

/// The knob already at its top: the drag's first frame clamps to no change and makes no step,
/// so the frames after it open their own step instead of joining the edit before.
#[test]
fn a_drag_whose_first_frame_changed_nothing_opens_its_own_step() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::new("refused");
        let before = rig.table();
        let steps = rig.app.undo.undo_stack.len();
        let sensitivity = |value: f32| {
            move |table: &mut SliceTable| {
                let mut knobs = table.knobs();
                knobs.sensitivity = value;
                table.set_knobs(knobs);
            }
        };
        let id = rig.id();
        assert!(rig
            .app
            .edit_slice_table(id, GestureEdge::Instant, sensitivity(1.0)));
        let topped = rig.table();
        assert!(!rig
            .app
            .edit_slice_table(id, GestureEdge::Begin, sensitivity(1.5)));
        for value in [0.9, 0.8] {
            assert!(rig
                .app
                .edit_slice_table(id, GestureEdge::Continue, sensitivity(value)));
        }
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 2);
        rig.app.undo();
        assert_eq!(rig.table(), topped, "the step below is untouched");
        rig.app.undo();
        assert_eq!(rig.table(), before);
    });
}

/// Asking starts the detector; a later ask gets the list: four hits in a second.
#[test]
fn the_onsets_go_from_being_found_to_a_list() {
    crate::settings::with_temp_config_home(|| {
        let hits: Vec<f32> = (0..48_000)
            .map(|i| {
                let t = i % 12_000;
                if t < 2_400 {
                    0.8 * (1.0 - t as f32 / 2_400.0) * if i % 2 == 0 { 1.0 } else { -1.0 }
                } else {
                    0.0
                }
            })
            .collect();
        let rig = Rig::with_samples("onsets", &hits);
        let track = &rig.app.tracks[rig.idx].track;
        assert_eq!(track.sampler_onsets(), None, "being found");
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        let onsets = loop {
            if let Some(onsets) = track.sampler_onsets() {
                break onsets;
            }
            assert!(std::time::Instant::now() < deadline, "never found");
            rig.render(1);
            std::thread::sleep(std::time::Duration::from_millis(5));
        };
        assert!(onsets.len() >= 3, "the hits found: {onsets:?}");
        assert!(onsets.iter().all(|o| (0.0..=1.0).contains(&o.position)));
    });
}
