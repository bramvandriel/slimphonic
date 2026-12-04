use super::*;
use crate::app_samples::sample_clip_instance_tests::temp_wav;
use eframe::egui;

fn empty_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "slimphonic_clap_state_{name}_{}",
        std::process::id()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn save_and_reopen(app: &mut SlimphonicApp, dir: &Path) -> SlimphonicApp {
    app.save_project_as(dir.to_path_buf(), None).expect("save");
    let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
    reopened.open_project(dir.to_path_buf()).expect("open");
    reopened
}

/// Energy of half a second of a held note on track `idx`.
fn note_energy(app: &SlimphonicApp, idx: usize) -> f32 {
    app.tracks[idx].track.note_on(60, 127);
    let mut energy = 0.0;
    let mut block = vec![0.0f32; 512 * 2];
    for _ in 0..(48_000 / 2 / 512) {
        block.fill(0.0);
        app.tracks[idx]
            .track
            .render_for_test(&mut block, 2, 48_000, 1.0, 1.0);
        energy += block.iter().map(|s| s * s).sum::<f32>();
    }
    energy
}

fn control_value(app: &SlimphonicApp, idx: usize, name: &str) -> f32 {
    let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
        panic!("expected a CLAP instrument");
    };
    handle
        .controls
        .iter()
        .find(|c| c.has_name(name))
        .unwrap_or_else(|| panic!("no control {name}"))
        .value
        .get()
}

/// The reported bug: a reopened Vital lost its patch and was silent.
/// Only its automatable parameters were saved; a patch is more than
/// that (wavetables, modulation routings), and re-applying just the
/// parameters to a fresh init patch produced a silent sound. The full
/// `clap.state` must round-trip byte for byte.
#[test]
fn vital_is_audible_and_keeps_its_settings_after_save_and_reload() {
    let Some(vital) = std::env::var_os("HOME")
        .map(|h| PathBuf::from(h).join(".clap/Vital.clap"))
        .filter(|p| p.exists())
    else {
        eprintln!("skipping: Vital not installed in ~/.clap");
        return;
    };
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track_with_clap_plugin(&vital, "audio.vital.synth", "Vital");
        assert!(
            note_energy(&app, idx) > 0.01,
            "a fresh Vital must be audible"
        );
        let crate::InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            unreachable!()
        };
        let volume = handle
            .controls
            .iter()
            .find(|c| c.has_name("Volume"))
            .unwrap();
        volume.value.set(0.5);
        // Let a block deliver the change to the plugin before saving.
        note_energy(&app, idx);
        let saved = app.tracks[idx]
            .track
            .save_instrument_state(None)
            .and_then(crate::plugin_source::SavedPluginState::into_clap)
            .expect("Vital implements clap.state");

        let dir = empty_dir("vital");
        let reopened = save_and_reopen(&mut app, &dir);
        let ridx = reopened
            .tracks
            .iter()
            .position(|t| t.name.starts_with("Vital"))
            .expect("the Vital track");
        let restored = reopened.tracks[ridx]
            .track
            .save_instrument_state(None)
            .and_then(crate::plugin_source::SavedPluginState::into_clap);
        // Vital regenerates its built-in "White Noise" sample per
        // instance, so its embedded sample data is masked out; every
        // other byte of the patch must match.
        let mask_samples = |bytes: &[u8]| -> String {
            let text = String::from_utf8_lossy(bytes).to_string();
            let mut out = String::new();
            let mut rest = text.as_str();
            while let Some(i) = rest.find("\"samples\":\"") {
                let start = i + "\"samples\":\"".len();
                out.push_str(&rest[..start]);
                let end = rest[start..].find('"').map_or(rest.len(), |e| start + e);
                rest = &rest[end..];
            }
            out.push_str(rest);
            out
        };
        assert!(
            restored.as_deref().map(mask_samples) == Some(mask_samples(&saved)),
            "the whole patch must come back, not just the automatable parameters"
        );
        assert!(
            (control_value(&reopened, ridx, "Volume") - 0.5).abs() < 1e-3,
            "the saved state must restore Vital's settings"
        );
        assert!(
            note_energy(&reopened, ridx) > 0.01,
            "a reopened Vital must be audible"
        );
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// Opening a project never pops up an instrument editor; only a user
/// picking an instrument does.
#[test]
fn opening_a_project_opens_no_instrument_editor() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.add_track(crate::InstrumentKind::TriadicSynth);
        app.add_track(crate::InstrumentKind::TriadicSynth);
        assert!(
            app.tracks.iter().any(|t| t.view.show_editor),
            "a pick opens one"
        );
        let dir = empty_dir("no_editor");
        let reopened = save_and_reopen(&mut app, &dir);
        assert_eq!(reopened.tracks.len(), 2);
        assert!(reopened.tracks.iter().all(|t| !t.view.show_editor));
        std::fs::remove_dir_all(&dir).ok();
    });
}

/// A Sampler's sample with NaN in it plays as silence, and opening the
/// project says so, as loading it the first time did.
#[test]
fn invalid_samples_in_a_sampler_sample_are_reported_on_open() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        let wav = std::env::temp_dir().join(format!(
            "slimphonic_test_nan_sample_{}.wav",
            std::process::id()
        ));
        wav_writer::write_wav_f32(&wav, 2, 48_000, &[0.5, f32::NAN, 0.25, 0.0]).unwrap();
        app.load_wav_as_sampler(idx, &wav);
        assert!(app.status.text().unwrap_or_default().contains("invalid"));

        let dir = empty_dir("nan_sample");
        let reopened = save_and_reopen(&mut app, &dir);
        let msg = reopened.status.text().unwrap_or_default();
        assert!(
            msg.contains("track 1") && msg.contains("1 invalid samples were replaced by silence"),
            "got: {msg:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_file(&wav).ok();
    });
}

/// The file's own `smpl` root is applied once, at the drop; a reopened
/// project sends raw PCM and keeps the root the user chose.
#[test]
fn a_reopened_project_keeps_the_users_root_over_the_files_smpl_root() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        let wav = std::env::temp_dir().join(format!(
            "slimphonic_test_reopen_smpl_{}.wav",
            std::process::id()
        ));
        wav_writer::write_wav_f32(&wav, 1, 48_000, &[0.1; 4800]).unwrap();
        let mut smpl = vec![0u8; 36];
        smpl[12..16].copy_from_slice(&36u32.to_le_bytes());
        let mut bytes = std::fs::read(&wav).unwrap();
        bytes.extend_from_slice(b"smpl");
        bytes.extend_from_slice(&36u32.to_le_bytes());
        bytes.append(&mut smpl);
        let riff_len = (bytes.len() - 8) as u32;
        bytes[4..8].copy_from_slice(&riff_len.to_le_bytes());
        std::fs::write(&wav, bytes).unwrap();

        app.load_wav_as_sampler(idx, &wav);
        let root = |app: &SlimphonicApp| match &app.tracks[idx].slot {
            crate::InstrumentSlot::Plugin(h) => {
                crate::effects::find_control(&h.controls, "Root Key")
                    .unwrap()
                    .value
                    .get()
            }
            _ => panic!("no plugin"),
        };
        assert_eq!(root(&app), 60.0);
        match &app.tracks[idx].slot {
            crate::InstrumentSlot::Plugin(h) => {
                let c = crate::effects::find_control(&h.controls, "Root Key").unwrap();
                crate::parameters::apply_user_edit(c, 28.0);
            }
            _ => panic!("no plugin"),
        }
        let dir = empty_dir("smpl_root");
        let reopened = save_and_reopen(&mut app, &dir);
        assert_eq!(root(&reopened), 28.0);
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_file(&wav).ok();
    });
}

/// A pad sample that's gone before the save can't be copied in: the save
/// says so and keeps its path, and the reopened project leaves the pad
/// empty and reports it, naming the track, the pad and the file.
#[test]
fn a_missing_drum_kit_pad_sample_is_reported_on_save_and_open() {
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        let kept = temp_wav("drum_pad_kept", 48_000, 4800);
        let gone = temp_wav("drum_pad_gone", 48_000, 4800);
        for (pad, wav) in [(0, &kept), (2, &gone)] {
            let loaded = app.tracks[idx]
                .track
                .with_clap_main_thread(|main| main.load_drum_pad(pad, &wav.display().to_string()));
            assert_eq!(loaded, Some(true));
        }

        let dir = empty_dir("drumkit_missing");
        std::fs::remove_file(&gone).unwrap();
        let issues = app
            .save_project_as(dir.clone(), None)
            .expect("a missing pad file must not fail the save");
        let issues = issues.unwrap_or_default();
        assert!(
            issues.contains(&format!("{}: not found", gone.display())),
            "{issues:?}"
        );
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened
            .open_project(dir.clone())
            .expect("a missing pad file must not fail the load");

        let names = reopened.tracks[0].track.note_names_cached();
        let kept_stem = kept.file_stem().unwrap().to_string_lossy();
        assert_eq!(
            crate::midi_clip::note_name_override(36, &names),
            Some(&*kept_stem),
            "pad 1 still loads"
        );
        let msg = reopened.status.text().unwrap_or_default();
        assert!(
            msg.contains(&format!(
                "track 1: Drum Kit pad 3 sample not found, pad left empty: {}",
                gone.display()
            )),
            "expected the missing pad file to be reported, got: {msg:?}"
        );
        assert!(!msg.contains("pad 1 "), "only the missing pad: {msg:?}");

        // Saving before the file is back keeps the reference.
        let again = save_and_reopen(&mut reopened, &dir);
        let msg = again.status.text().unwrap_or_default();
        assert!(
            msg.contains(&gone.display().to_string()),
            "the missing path must survive a save: {msg:?}"
        );
        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_file(&kept).ok();
    });
}

fn copy_dir(from: &Path, to: &Path) {
    std::fs::create_dir_all(to).unwrap();
    for entry in std::fs::read_dir(from).unwrap().flatten() {
        let target = to.join(entry.file_name());
        if entry.path().is_dir() {
            copy_dir(&entry.path(), &target);
        } else {
            std::fs::copy(entry.path(), target).unwrap();
        }
    }
}

/// Energy of a quarter second of `note` on track `idx` at full velocity.
fn pad_energy(app: &SlimphonicApp, idx: usize, note: u8) -> f32 {
    app.tracks[idx].track.note_on(note, 127);
    let mut energy = 0.0;
    let mut block = vec![0.0f32; 512 * 2];
    for _ in 0..(48_000 / 4 / 512) {
        block.fill(0.0);
        app.tracks[idx]
            .track
            .render_for_test(&mut block, 2, 48_000, 1.0, 1.0);
        energy += block.iter().map(|s| s * s).sum::<f32>();
    }
    energy
}

/// A pad sample from outside the project is copied into `samples/` on
/// save and the Drum Kit's state names the copy relative to the
/// project, so a copy of the folder elsewhere, with the original sample
/// and the first folder gone, still plays it; a samples cleanup keeps it.
#[test]
fn a_drum_pad_sample_from_outside_is_copied_in_and_plays_from_a_moved_project() {
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        app.save.samples = crate::project::SamplesChoice::Collect;
        let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        // A tenth of a second of a 440 Hz tone, outside any project.
        let outside = std::env::temp_dir().join(format!(
            "slimphonic_test_drum_pad_outside_{}.wav",
            std::process::id()
        ));
        let tone: Vec<f32> = (0..4800)
            .map(|i| 0.5 * (i as f32 * 440.0 * std::f32::consts::TAU / 48_000.0).sin())
            .collect();
        wav_writer::write_wav_f32(&outside, 1, 48_000, &tone).unwrap();
        let loaded = app.tracks[idx]
            .track
            .with_clap_main_thread(|main| main.load_drum_pad(0, &outside.display().to_string()));
        assert_eq!(loaded, Some(true));

        let dir = empty_dir("drumkit_copied_in");
        let issues = app.save_project_as(dir.clone(), None).expect("save");
        assert_eq!(issues, None);
        let stem = outside.file_stem().unwrap().to_string_lossy().into_owned();
        let copy = crate::project::sample_path_for(&dir.join("samples"), &stem, &outside);
        let file_name = copy.file_name().unwrap();
        assert_eq!(
            std::fs::read(&copy).unwrap(),
            std::fs::read(&outside).unwrap()
        );
        let state_file = crate::project::pieces::state_files_in(&dir)
            .into_iter()
            .find(|p| p.extension().is_some_and(|e| e == "clapstate"))
            .expect("the Drum Kit's state file");
        let state = std::fs::read(dir.join(state_file)).unwrap();
        let relative = crate::project::relative_to(&dir, &copy);
        let holds = |needle: &[u8]| state.windows(needle.len()).any(|w| w == needle);
        assert!(
            holds(relative.as_bytes()),
            "names the copy relative to the project"
        );
        assert!(
            !holds(outside.to_string_lossy().as_bytes()),
            "no longer names the original"
        );

        // The pad still names the original, which is now gone: the copy
        // stands in for it, kept by a cleanup and named by a second save.
        std::fs::remove_file(&outside).unwrap();
        assert_eq!(app.cleanup_unused_samples(), Ok(0));
        assert!(copy.is_file());
        assert_eq!(
            app.save_project(crate::app_state::SaveTier::Manual)
                .expect("save again"),
            None
        );

        let moved = empty_dir("drumkit_moved");
        copy_dir(&dir, &moved);
        std::fs::remove_dir_all(&dir).unwrap();
        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(moved.clone()).expect("open");
        let msg = reopened.status.text().unwrap_or_default();
        assert!(!msg.contains("not found"), "{msg:?}");
        let names = reopened.tracks[0].track.note_names_cached();
        assert_eq!(
            crate::midi_clip::note_name_override(36, &names),
            copy.file_stem()
                .map(|s| sample_asset::sample_stem_without_hash(&s.to_string_lossy()).to_string())
                .as_deref()
        );
        assert!(pad_energy(&reopened, 0, 36) > 1.0, "pad 1 plays its sample");
        assert_eq!(pad_energy(&reopened, 0, 38), 0.0, "pad 3 holds nothing");

        assert_eq!(reopened.cleanup_unused_samples(), Ok(0));
        assert!(moved.join("samples").join(file_name).is_file());
        assert_eq!(
            reopened
                .save_project(crate::app_state::SaveTier::Manual)
                .expect("save again"),
            None
        );
        std::fs::remove_dir_all(&moved).ok();
    });
}

/// Removes what a test made, also when an assert fails first.
struct RemoveOnDrop(Vec<PathBuf>);

impl Drop for RemoveOnDrop {
    fn drop(&mut self) {
        for path in &self.0 {
            if path.is_dir() {
                std::fs::remove_dir_all(path).ok();
            } else {
                std::fs::remove_file(path).ok();
            }
        }
    }
}

/// A Sampler state of an older version is refused by the plugin, and loses nothing: the
/// parameters come back by name, the sample from the track's path, with one load warning.
#[test]
fn a_sampler_state_the_plugin_refuses_keeps_its_params_and_sample() {
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track(crate::InstrumentKind::Sampler);
        let wav = std::env::temp_dir().join(format!(
            "slimphonic_test_refused_sampler_{}.wav",
            std::process::id()
        ));
        let dir = empty_dir("refused_sampler_state");
        let _cleanup = RemoveOnDrop(vec![wav.clone(), dir.clone()]);
        // Silence: the default tone would be heard if the sample did not come back.
        wav_writer::write_wav_f32(&wav, 2, 48_000, &[0.0; 9600]).unwrap();
        app.load_wav_as_sampler(idx, &wav);
        let crate::InstrumentSlot::Plugin(h) = &app.tracks[idx].slot else {
            panic!("no plugin");
        };
        let root = crate::effects::find_control(&h.controls, "Root Key").unwrap();
        crate::parameters::apply_user_edit(root, 50.0);
        app.save_project_as(dir.clone(), None).expect("save");

        // Every saved Sampler state (the project's and its versions') goes back one version.
        let mut rewritten = 0;
        for entry in walk_files(&dir) {
            let mut bytes = std::fs::read(&entry).unwrap();
            if bytes.len() >= 8 && bytes[..4] == 0x534d_504cu32.to_le_bytes() {
                bytes[4..8].copy_from_slice(&5u32.to_le_bytes());
                std::fs::write(&entry, bytes).unwrap();
                rewritten += 1;
            }
        }
        assert!(rewritten > 0, "a Sampler state was saved");

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        let msg = reopened.status.text().unwrap_or_default();
        assert_eq!(
            msg.matches("refused its saved state").count(),
            1,
            "one warning: {msg:?}"
        );
        assert_eq!(control_value(&reopened, idx, "Root Key"), 50.0);
        assert_eq!(note_energy(&reopened, idx), 0.0, "the silent sample plays");
    });
}

/// A Drum Kit state of an older version is refused by the plugin, as the Sampler's is: one load
/// warning, and the parameters come back by name.
#[test]
fn a_drum_kit_state_of_an_older_version_is_refused_and_keeps_its_params() {
    let drumkit = crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap");
    crate::settings::with_temp_config_home(|| {
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let idx = app.add_track_with_clap_plugin(&drumkit, crate::BUNDLED_DRUMKIT_ID, "Drum Kit");
        let dir = empty_dir("refused_drumkit_state");
        let _cleanup = RemoveOnDrop(vec![dir.clone()]);
        let crate::InstrumentSlot::Plugin(h) = &app.tracks[idx].slot else {
            panic!("no plugin");
        };
        let warmth = crate::effects::find_control(&h.controls, "Warmth").unwrap();
        crate::parameters::apply_user_edit(warmth, 70.0);
        app.save_project_as(dir.clone(), None).expect("save");

        // Every saved Drum Kit state (the project's and its versions') goes back to version 7.
        let mut rewritten = 0;
        for entry in walk_files(&dir) {
            let mut bytes = std::fs::read(&entry).unwrap();
            if bytes.len() >= 8 && bytes[..4] == 0x444b_5453u32.to_le_bytes() {
                bytes[4..8].copy_from_slice(&7u32.to_le_bytes());
                std::fs::write(&entry, bytes).unwrap();
                rewritten += 1;
            }
        }
        assert!(rewritten > 0, "a Drum Kit state was saved");

        let mut reopened = SlimphonicApp::new(egui::Context::default(), None, None);
        reopened.open_project(dir.clone()).expect("open");
        let msg = reopened.status.text().unwrap_or_default();
        assert_eq!(
            msg.matches("refused its saved state").count(),
            1,
            "one warning: {msg:?}"
        );
        assert_eq!(control_value(&reopened, idx, "Warmth"), 70.0);
    });
}

/// Every file under `dir`.
fn walk_files(dir: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(dir).unwrap().flatten() {
        let path = entry.path();
        if path.is_dir() {
            files.extend(walk_files(&path));
        } else {
            files.push(path);
        }
    }
    files
}
