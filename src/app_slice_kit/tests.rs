//! Test-only: Send to Drum Kit on the committed `sampler.clap` and `drumkit.clap`: the pads,
//! their keys, gain, pitch and names, the clip on the pad keys, the one undo step, a second
//! send, a failed render, the busy Sampler, the 128-pad guard and the place in a Group.

use super::*;
use crate::edit_history::GestureEdge;
use crate::InstrumentSlot;
use sample_asset::{SliceKnobs, SliceMethod, SliceTable};
use test_tmp::TestDir;

const RATE: u32 = 48_000;
/// Two seconds: forty Divisions are 2400 frames, 50 ms, each.
const FRAMES: usize = 96_000;
/// The source's tone, so a pitched pad shows as more zero crossings.
const TONE_HZ: f32 = 1000.0;

/// A Sampler track in Slicer mode on a saved project in a folder of its own, playing
/// `samples` (mono, 48 kHz) cut in `count` Divisions. The folder goes with the rig.
struct Rig {
    app: SlimphonicApp,
    sampler: u64,
    home: TestDir,
    wav: PathBuf,
}

impl Rig {
    fn new(tag: &str, samples: &[f32], count: u8) -> Self {
        let home = TestDir::new(&format!("slimphonic_test_slice_kit_{tag}"));
        let wav = home.join("Loop.wav");
        wav_writer::write_wav_f32(&wav, 1, RATE, samples).unwrap();
        let mut app = SlimphonicApp::for_test();
        app.save.home = crate::app_state::ProjectHome::Saved(home.to_path_buf());
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        app.load_wav_as_sampler(idx, &wav);
        let sampler = app.tracks[idx].id;
        let mut rig = Self {
            app,
            sampler,
            home,
            wav,
        };
        rig.set_param("Sample Tempo", 120.0);
        rig.set_param("Mode", 1.0);
        rig.render(rig.idx(), 2);
        rig.edit(|table| {
            table.set_method(SliceMethod::Divisions);
            table.set_knobs(SliceKnobs {
                count,
                ..table.knobs()
            });
        });
        // The load's own line ("Loaded ...") is no part of a send.
        rig.app.status.clear();
        rig
    }

    /// A tone of `TONE_HZ` at 0.25.
    fn tone(tag: &str, count: u8) -> Self {
        let tone: Vec<f32> = (0..FRAMES)
            .map(|i| 0.25 * (std::f32::consts::TAU * TONE_HZ * i as f32 / RATE as f32).sin())
            .collect();
        Self::new(tag, &tone, count)
    }

    fn idx(&self) -> usize {
        self.position(self.sampler).expect("the Sampler's track")
    }

    fn position(&self, id: u64) -> Option<usize> {
        self.app.tracks.iter().position(|t| t.id == id)
    }

    fn set_param(&self, name: &str, value: f32) {
        let InstrumentSlot::Plugin(h) = &self.app.tracks[self.idx()].slot else {
            panic!("no plugin");
        };
        crate::parameters::apply_user_edit(
            crate::effects::find_control(&h.controls, name).expect("the param"),
            value,
        );
    }

    fn edit(&mut self, edit: impl FnOnce(&mut SliceTable)) {
        let id = self.sampler;
        assert!(self.app.edit_slice_table(id, GestureEdge::Instant, edit));
    }

    fn table(&self) -> SliceTable {
        self.app.tracks[self.idx()]
            .track
            .sampler_slice_table()
            .unwrap()
    }

    fn sampler_slices(&self) -> Vec<crate::clap_host::SamplerSlice> {
        let slices = self.app.tracks[self.idx()].track.sampler_slices().unwrap();
        assert!(!slices.provisional);
        slices.slices
    }

    /// What the panel sends: the active slices shown (the whole sample is the play region),
    /// the sample's length and tempo, no edits.
    fn send(&self) -> KitSend {
        let (numbers, slices): (Vec<usize>, Vec<_>) = (self.sampler_slices().into_iter())
            .enumerate()
            .filter(|(_, s)| s.slice.active)
            .map(|(i, s)| (i + 1, s))
            .unzip();
        KitSend {
            source: self.wav.clone(),
            edits: sample_asset::SampleEdits::default(),
            clip: SliceClipSource {
                slices: slices.iter().map(|s| s.slice).collect(),
                play_start: 0.0,
                play_end: 1.0,
                sample_secs: FRAMES as f32 / RATE as f32,
                sample_bpm: 120.0,
            },
            spans: (slices.iter().zip(numbers))
                .map(|(s, number)| SliceSpan {
                    start: s.played_start,
                    end: s.slice.end,
                    reverse: s.slice.reverse,
                    number,
                })
                .collect(),
        }
    }

    /// Clicks Send to Drum Kit and waits for its track, as the app's per-frame poll does.
    fn send_and_wait(&mut self) {
        let send = self.send();
        self.app.send_slices_to_drum_kit(self.sampler, send);
        self.wait();
    }

    fn wait(&mut self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while self.app.tracks.iter().any(|t| t.view.kit_send.is_some()) {
            assert!(std::time::Instant::now() < deadline, "the files never came");
            std::thread::sleep(std::time::Duration::from_millis(2));
            self.app.poll_kit_sends();
        }
    }

    /// The track right under the Sampler's.
    fn kit_idx(&self) -> usize {
        self.idx() + 1
    }

    fn kit(&self) -> std::sync::Arc<crate::audio::TrackHandle> {
        self.app.tracks[self.kit_idx()].track.clone()
    }

    fn pad_path(&self, pad: usize) -> Option<String> {
        self.kit()
            .with_clap_main_thread(|m| m.drum_pad_path(pad as u32))
            .flatten()
    }

    /// `blocks` blocks of 256 frames through track `idx`; the last block's left channel.
    fn render(&self, idx: usize, blocks: usize) -> Vec<f32> {
        let mut left = Vec::new();
        for _ in 0..blocks {
            let mut out = vec![0.0f32; 512];
            self.app.tracks[idx]
                .track
                .render_for_test(&mut out, 2, RATE, 1.0, 1.0);
            left = out.iter().step_by(2).copied().collect();
        }
        left
    }

    /// The RMS level and the zero crossings of the kit's output from its second to its fourth
    /// block after `key`'s note-on (past the fade in, before an octave up ends), then the
    /// slice let ring out.
    fn hit(&self, key: u8) -> (f32, usize) {
        let idx = self.kit_idx();
        crate::ui::drumkit_ui::wait_for_kit(&self.kit());
        self.app.tracks[idx].track.note_on(key, 127);
        self.render(idx, 1);
        let block: Vec<f32> = (0..3).flat_map(|_| self.render(idx, 1)).collect();
        self.app.tracks[idx].track.note_off(key);
        self.render(idx, 40);
        let rms = (block.iter().map(|s| s * s).sum::<f32>() / block.len() as f32).sqrt();
        let crossings = block
            .windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count();
        (rms, crossings)
    }

    /// The kit files a send wrote beside the slices.
    fn kit_files(&self) -> Vec<PathBuf> {
        std::fs::read_dir(self.home.join("samples"))
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "sfz"))
            .collect()
    }

    /// Every sound's name in the project's samples folder, sorted.
    fn sample_files(&self) -> Vec<String> {
        let mut names: Vec<String> = std::fs::read_dir(self.home.join("samples"))
            .into_iter()
            .flatten()
            .flatten()
            .filter(|e| e.path().extension().is_some_and(|e| e == "wav"))
            .map(|e| {
                let stem = e.path().file_stem().unwrap().to_string_lossy().into_owned();
                format!("{}.wav", sample_asset::sample_stem_without_hash(&stem))
            })
            .collect();
        names.sort();
        names
    }
}

/// Forty slices land on forty pads, banks A to C, each on a key of its own, named after its
/// slice, and the pads sound with their slice's gain and pitch.
#[test]
fn forty_slices_land_on_forty_pads_with_keys_and_each_slices_gain_and_pitch() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("forty", 40);
        let shown = rig.sampler_slices();
        assert_eq!(shown.len(), 40);
        let (loud, high) = (shown[20].slice, shown[39].slice);
        rig.edit(|table| {
            table.set_slice_gain(&loud, 6.0);
        });
        rig.edit(|table| {
            table.set_slice_pitch(&high, 12.0);
        });
        let tracks = rig.app.tracks.len();
        rig.send_and_wait();
        assert_eq!(rig.app.tracks.len(), tracks + 1);
        let kit = &rig.app.tracks[rig.kit_idx()];
        assert_eq!(kit.name, "Loop kit");
        assert_eq!(kit.kind, crate::TrackKind::Instrument);

        let keys: Vec<u8> = (0..40)
            .map(|pad| crate::ui::drumkit_ui::pad_key(&rig.kit(), pad).expect("a key"))
            .collect();
        let mut distinct = keys.clone();
        distinct.sort_unstable();
        distinct.dedup();
        assert_eq!(distinct.len(), 40, "{keys:?}");
        assert!(rig
            .pad_path(39)
            .is_some_and(|p| p.contains("Loop slice 40-") && p.ends_with(".wav")));
        assert_eq!(rig.pad_path(40), None, "no pad past the slices");
        let names = rig.kit().note_names_cached();
        let name_of = |pad: usize| {
            names
                .iter()
                .find(|e| e.key == i16::from(keys[pad]))
                .map(|e| e.name.as_str())
        };
        assert_eq!(name_of(0), Some("Slice 01"));
        assert_eq!(name_of(39), Some("Slice 40"));

        let (plain, plain_crossings) = rig.hit(keys[1]);
        assert!(plain > 0.1, "a pad sounds: {plain}");
        let (louder, _) = rig.hit(keys[20]);
        let ratio = louder / plain;
        assert!((ratio - 2.0).abs() < 0.05, "+6 dB on bank B's pad: {ratio}");
        let (_, higher) = rig.hit(keys[39]);
        let octave = higher as f32 / plain_crossings as f32;
        assert!(
            (octave - 2.0).abs() < 0.1,
            "an octave up on bank C's pad: {octave}"
        );

        // The kit written beside the slices says it all: imported again, the same pads.
        let [sfz] = rig.kit_files().try_into().expect("one kit file");
        crate::ui::drumkit_ui::import_kit(&rig.kit(), &sfz).expect("the kit imports again");
        let regions = sfz::parse_file(&sfz).expect("the kit parses").regions;
        assert_eq!(regions.len(), 40);
        let names = rig.kit().note_names_cached();
        for (pad, gain, cents) in [(0, 0.0, 0.0), (20, 6.0, 0.0), (39, 0.0, 1200.0)] {
            let region = &regions[pad];
            assert_eq!((region.volume_db, region.tune), (gain, cents), "{pad}");
            assert_eq!(region.lokey, Some(keys[pad].into()), "{pad}");
            let named = names.iter().find(|e| e.key == i16::from(keys[pad]));
            let want = format!("Slice {:02}", pad + 1);
            assert_eq!(named.map(|e| &e.name), Some(&want));
        }
    });
}

/// 24 slices load all 24 pads in the plugin; the panel shows 16, the Status line names the 8
/// it does not, and the clip's 24 keys all hit loaded pads.
#[test]
fn twenty_four_slices_load_24_pads_and_the_status_line_names_the_eight_not_shown() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("twenty_four", 24);
        rig.send_and_wait();
        for pad in 0..24 {
            assert!(rig.pad_path(pad).is_some(), "pad {}", pad + 1);
        }
        assert_eq!(rig.pad_path(24), None);
        let line = rig.app.status.text().unwrap_or_default().to_string();
        assert!(line.starts_with("Sent 24 slices to Loop kit."), "{line}");
        assert!(
            line.contains("This window shows 16 pads: the other 8 play but are not shown."),
            "{line}"
        );
        let kit = rig.kit();
        let notes = &rig.app.midi_library.last().expect("the clip").notes;
        assert_eq!(notes.len(), 24);
        for note in notes.iter() {
            let pad = (0..24).find(|&p| crate::ui::drumkit_ui::pad_key(&kit, p) == Some(note.note));
            assert!(pad.is_some(), "key {} hits no loaded pad", note.note);
        }
        let (loud, _) = rig.hit(crate::ui::drumkit_ui::pad_key(&kit, 20).unwrap());
        assert!(loud > 0.01, "a pad past 16 sounds: {loud}");
    });
}

/// A reversed slice's file runs back to front: the ramp falls.
#[test]
fn a_reversed_slices_file_is_reversed() {
    crate::settings::with_temp_config_home(|| {
        let ramp: Vec<f32> = (0..FRAMES).map(|i| i as f32 / FRAMES as f32).collect();
        let mut rig = Rig::new("reversed", &ramp, 4);
        let third = rig.sampler_slices()[2].slice;
        rig.edit(|table| {
            table.set_slice_reverse(&third, true);
        });
        rig.send_and_wait();
        let read = |pad| {
            let path = PathBuf::from(rig.pad_path(pad).unwrap());
            audio_decode::decode_mono_or_stereo(&path).unwrap().samples
        };
        let (forward, reversed) = (read(1), read(2));
        let middle = |s: &[f32]| (s[200], s[s.len() - 200]);
        let (a, b) = middle(&forward);
        assert!(a < b, "slice 2 rises: {a} {b}");
        let (a, b) = middle(&reversed);
        assert!(a > b, "slice 3 falls: {a} {b}");
    });
}

/// The clip on the new track plays the pad keys in slice order at the slice starts, one pass
/// of the play region, placed at the bar under the playhead and selected.
#[test]
fn the_clip_on_the_kit_track_plays_the_pad_keys_in_slice_order_at_the_slice_starts() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("clip", 8);
        rig.app.playhead_beats = 5.5;
        rig.send_and_wait();
        let kit_idx = rig.kit_idx();
        let [placed] = rig.app.tracks[kit_idx].midi_instances.as_slice() else {
            panic!("one clip on the kit's track");
        };
        assert_eq!(placed.start_beat, 4.0, "the bar under the playhead");
        assert_eq!(
            placed.length,
            crate::clip_placement::PlacementLength::Pinned(4.0)
        );
        let clip = rig
            .app
            .midi_library
            .iter()
            .find(|c| c.id == placed.midi_id)
            .unwrap();
        assert_eq!(clip.name, "Loop slices");
        assert_eq!(clip.notes.len(), 8);
        for (pad, note) in clip.notes.iter().enumerate() {
            assert_eq!(
                Some(note.note),
                crate::ui::drumkit_ui::pad_key(&rig.kit(), pad)
            );
            assert!(
                (note.start_beat - pad as f32 * 0.5).abs() < 1e-3,
                "{note:?}"
            );
        }
        assert!(
            rig.app.tracks[rig.idx()].midi_instances.is_empty(),
            "none on the Sampler"
        );
        assert_eq!(rig.app.clip_selection.len(), 1);
    });
}

/// The track, its pads and its clip are one undo step; undo leaves the files, redo brings the
/// track back with its pads loaded and its clip.
#[test]
fn one_undo_step_removes_the_kit_track_and_its_clip_and_redo_brings_them_back() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("undo", 8);
        let (tracks, clips) = (rig.app.tracks.len(), rig.app.midi_library.len());
        let steps = rig.app.undo.undo_stack.len();
        rig.send_and_wait();
        assert_eq!(rig.app.undo.undo_stack.len(), steps + 1, "one undo step");
        let pad0 = rig.pad_path(0).unwrap();

        rig.app.undo();
        assert_eq!(rig.app.tracks.len(), tracks);
        assert_eq!(rig.app.midi_library.len(), clips);
        assert!(std::path::Path::new(&pad0).exists(), "the files stay");

        rig.app.redo();
        assert_eq!(rig.app.tracks.len(), tracks + 1);
        assert_eq!(rig.app.tracks[rig.kit_idx()].name, "Loop kit");
        assert_eq!(rig.pad_path(0), Some(pad0));
        let key = crate::ui::drumkit_ui::pad_key(&rig.kit(), 7).unwrap();
        assert!(rig.hit(key).0 > 0.1, "a pad plays again");
        assert_eq!(rig.app.tracks[rig.kit_idx()].midi_instances.len(), 1);
        assert_eq!(rig.app.midi_library.len(), clips + 1);
    });
}

/// A second send makes a second track; the same slices are the same files.
#[test]
fn a_second_send_makes_a_second_track_on_the_same_files() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("again", 2);
        rig.send_and_wait();
        rig.send_and_wait();
        let names: Vec<&str> = rig.app.tracks.iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names.len(), 3, "{names:?}");
        assert_ne!(names[1], names[2]);
        // The newest lands right under the Sampler.
        assert!(rig
            .pad_path(0)
            .is_some_and(|p| p.contains("Loop slice 01-")));
        assert_eq!(
            rig.sample_files(),
            ["Loop slice 01.wav", "Loop slice 02.wav"]
        );
    });
}

/// A first Save As deletes the hidden folder the kit was written into: the kit follows the
/// copies without a load, so a pad drop, Export and undo still find every sound.
#[test]
fn after_a_first_save_as_a_slice_kit_takes_a_drop_exports_and_undoes() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("save_as", 2);
        rig.app.save.home = crate::app_state::ProjectHome::Unsaved(rig.home.to_path_buf());
        rig.send_and_wait();
        crate::ui::drumkit_ui::wait_for_kit(&rig.kit());
        let idx = rig.kit_idx();
        let handle = rig.app.tracks[idx].slot.handle().expect("a kit").clone();
        let window = &mut rig.app.tracks[idx].view.param_undo;
        window.begin_burst(&handle.controls, 0, 0.0);

        let out = TestDir::new("slimphonic_test_slice_kit_save_as_out");
        let saved = rig
            .app
            .save_project_as_into(out.join("song"), None, Some("song"));
        saved.expect("saved");
        assert!(!rig.home.exists(), "the hidden folder is gone");
        let info = crate::soundfont::info(&rig.kit()).expect("a kit");
        assert!(info.path.starts_with(out.join("song")), "{:?}", info.path);
        assert!(info.loading.is_none(), "what sounds stays");
        assert!(!rig.app.tracks[idx].view.param_undo.can_undo());

        let own = out.join("own.wav");
        wav_writer::write_wav_f32(&own, 1, RATE, &[0.5; 4_800]).unwrap();
        let path = own.to_string_lossy().into_owned();
        let took = rig
            .kit()
            .with_clap_main_thread(|m| m.load_drum_pad(1, &path));
        assert_eq!(took, Some(true));
        let sounds = |rig: &Rig| {
            // A hit in the swap's fade is not played.
            crate::ui::drumkit_ui::wait_for_kit(&rig.kit());
            rig.render(idx, 4);
            [36, 37].map(|key| rig.hit(key).0 > 0.01)
        };
        assert_eq!(sounds(&rig), [true, true]);

        use crate::ui::drumkit_ui::{kit_window, run_kit_work, KitWork};
        let export = KitWork::Export {
            dir: out.join("export"),
            name: "Kit".to_string(),
            handle: handle.clone(),
        };
        let ctx = crate::fonts::context();
        run_kit_work(&ctx, &rig.kit(), kit_window(&handle), export);
        let text = std::fs::read_to_string(out.join("export/Kit/Kit.sfz")).expect("exported");
        assert!(!text.contains("*silence"), "{text}");

        let other = out.file("Other Kit.sfz", "<region> sample=own.wav key=40");
        let id = rig.app.tracks[idx].id;
        rig.app.drop_sound_font(&other, Some(id));
        rig.app.undo();
        assert_eq!(sounds(&rig), [true, true], "undone");
    });
}

/// A version names a slice kit by its `.sfz` alone: Clean Up and Delete keep its WAVs with it.
#[test]
fn clean_up_and_delete_keep_the_slices_only_a_version_still_uses() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("versions", 2);
        rig.send_and_wait();
        let tier = crate::app_state::SaveTier::Manual;
        rig.app.save_project(tier).expect("saved with the kit");
        rig.app.remove_track(rig.kit_idx());
        rig.app.save_project(tier).expect("saved without");
        let samples = rig.home.join("samples");
        let slice = std::fs::read_dir(&samples)
            .unwrap()
            .flatten()
            .map(|e| e.path())
            .find(|p| p.to_string_lossy().contains("Loop slice 01"))
            .expect("a slice");
        assert!(rig.app.refuse_sample_delete(&slice).is_err(), "Delete");
        rig.app.cleanup_unused_samples().expect("cleaned up");
        assert_eq!(
            rig.sample_files(),
            ["Loop slice 01.wav", "Loop slice 02.wav"]
        );
    });
}

/// A render that fails makes no track and no undo step, and the Status bar says why.
#[test]
fn a_failed_render_makes_no_track_and_says_so() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("fails", 4);
        std::fs::remove_file(&rig.wav).unwrap();
        let (tracks, steps) = (rig.app.tracks.len(), rig.app.undo.undo_stack.len());
        rig.send_and_wait();
        assert_eq!(rig.app.tracks.len(), tracks);
        assert_eq!(rig.app.undo.undo_stack.len(), steps);
        let line = rig.app.status.text().unwrap_or_default().to_string();
        assert!(
            line.starts_with("Send to Drum Kit failed") && line.contains("Loop.wav"),
            "{line}"
        );
    });
}

/// While a Sampler's files are written a second send is ignored: one track comes of it. The
/// Status bar says the send is under way.
#[test]
fn a_send_while_the_last_one_writes_is_ignored() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("busy", 4);
        let tracks = rig.app.tracks.len();
        let send = rig.send();
        rig.app.send_slices_to_drum_kit(rig.sampler, send.clone());
        assert_eq!(
            rig.app.status.text(),
            Some("Sending 4 slices to a Drum Kit...")
        );
        rig.app.send_slices_to_drum_kit(rig.sampler, send);
        rig.wait();
        assert_eq!(rig.app.tracks.len(), tracks + 1);
        assert_eq!(rig.sample_files().len(), 4);
    });
}

/// The Sampler keeps its sample, its table and every parameter.
#[test]
fn the_sampler_is_left_as_it_was() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("untouched", 6);
        let values = |rig: &Rig| match &rig.app.tracks[rig.idx()].slot {
            InstrumentSlot::Plugin(h) => (
                h.controls
                    .iter()
                    .map(|c| c.value.get())
                    .collect::<Vec<f32>>(),
                h.sample_path.lock().unwrap().clone(),
            ),
            _ => panic!("no plugin"),
        };
        let (before, table) = (values(&rig), rig.table());
        rig.send_and_wait();
        assert_eq!(values(&rig), before);
        assert_eq!(rig.table(), table);
    });
}

/// A Sampler inside a Group gets its kit inside the Group, right under it.
#[test]
fn a_sampler_in_a_group_gets_its_kit_right_under_it_in_the_group() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("group", 2);
        let other = rig.app.add_track(crate::InstrumentKind::TriadicSynth);
        let other = rig.app.tracks[other].id;
        let group = rig.app.group_tracks(&[rig.sampler, other]).unwrap();
        rig.send_and_wait();
        let kit = &rig.app.tracks[rig.kit_idx()];
        assert_eq!(kit.parent_id, Some(group));
        assert_eq!(
            rig.app.tracks[rig.kit_idx() + 1].id,
            other,
            "above the next member"
        );
    });
}

/// More files than a Drum Kit has pads: the first 128 go on pads and the Status bar counts
/// the rest.
#[test]
fn slices_past_the_kits_128_pads_are_left_out_and_counted() {
    crate::settings::with_temp_config_home(|| {
        let mut rig = Rig::tone("guard", 2);
        let file = rig.home.join("one.wav");
        wav_writer::write_wav_f32(&file, 1, RATE, &[0.5; 480]).unwrap();
        let mut send = rig.send();
        let slice = send.clip.slices[0];
        send.clip.slices = vec![slice; 130];
        send.spans = (1..=130)
            .map(|number| SliceSpan {
                number,
                ..send.spans[0]
            })
            .collect();
        let files = SliceFiles {
            files: (0..130)
                .map(|index| crate::slice_export::SliceFile {
                    index,
                    path: file.clone(),
                })
                .collect(),
            skipped: 0,
        };
        let sampler = rig.sampler;
        rig.app.make_slice_kit(sampler, &send, &files);
        assert!(rig.pad_path(127).is_some());
        // All 128 keys are needed, so they start at 0 and the pads keep the slices' order.
        let key = |pad| crate::ui::drumkit_ui::pad_key(&rig.kit(), pad);
        assert_eq!((key(0), key(127)), (Some(0), Some(127)));
        let line = rig.app.status.text().unwrap_or_default().to_string();
        assert!(
            line.contains("Sent 128 slices") && line.contains("2 slices were left out"),
            "{line}"
        );
    });
}

#[test]
fn a_track_whose_parent_is_not_in_the_song_sends_its_kit_to_the_top_level() {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(crate::InstrumentKind::Sampler);
    app.tracks[idx].parent_id = Some(987_654);
    assert_eq!(slot_under(&app.tracks, app.tracks[idx].id), DropSlot::END);
}
