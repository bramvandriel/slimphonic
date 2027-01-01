//! Test-only: a song keeps its SoundFonts. The committed player saved, moved, reopened and
//! played; what each choice copies; Save As, a package and Clean Up.

use std::path::{Path, PathBuf};

use test_tmp::TestDir;

use crate::app_state::SaveTier;
use crate::plugin_source::{PluginSource, SavedPluginState};
use crate::project::SamplesChoice;
use crate::SlimphonicApp;

const PLAYER_ID: &str = "com.slimphonic.soundfont";

/// An instrument under `dir` whose `.sfz` includes a fragment and reaches its sound with
/// `..`, beside a file it does not name; returns the `.sfz`.
pub(crate) fn instrument(dir: &Path, level: f32) -> PathBuf {
    let (programs, samples) = (dir.join("Programs"), dir.join("Samples"));
    std::fs::create_dir_all(&programs).unwrap();
    std::fs::create_dir_all(&samples).unwrap();
    let tone: Vec<f32> = (0..48_000)
        .map(|i| (i as f32 * 0.05).sin() * level)
        .collect();
    wav_writer::write_wav_f32(&samples.join("a.wav"), 1, 48_000, &tone).unwrap();
    std::fs::write(dir.join("readme.txt"), "not named").unwrap();
    let region = "<region> sample=../Samples/a.wav pitch_keycenter=60";
    std::fs::write(programs.join("more.sfzh"), region).unwrap();
    let sfz = programs.join("tone.sfz");
    std::fs::write(&sfz, "#include \"more.sfzh\"").unwrap();
    sfz
}

/// A new track playing the player on `sfz`.
pub(crate) fn add_player(app: &mut SlimphonicApp, sfz: &Path) -> usize {
    let path = sfz.to_str().unwrap();
    let mut state = Vec::new();
    for word in [0x5446_5353, 3, path.len() as u32] {
        state.extend_from_slice(&u32::to_le_bytes(word));
    }
    state.extend_from_slice(path.as_bytes());
    state.extend_from_slice(&[0; 32]);
    let clap = crate::plugin_library::bundled_clap("slimphonic_soundfont", "soundfont.clap");
    let idx = app.add_track_with_clap_plugin(&clap, PLAYER_ID, "Player");
    let loaded = app.load_instrument_onto_track(
        idx,
        &PluginSource::clap(&clap, PLAYER_ID),
        "Player",
        &[],
        None,
        Some(&SavedPluginState::Clap(state)),
    );
    assert_eq!(loaded, Some(false), "the state is taken");
    serve(app);
    idx
}

/// Energy of a quarter second of middle C on the first track.
fn energy(app: &SlimphonicApp) -> f32 {
    app.tracks[0].track.note_on(60, 127);
    let mut block = vec![0.0f32; 512 * 2];
    (0..24)
        .map(|_| {
            block.fill(0.0);
            app.tracks[0]
                .track
                .render_for_test(&mut block, 2, 48_000, 1.0, 1.0);
            block.iter().map(|s| s * s).sum::<f32>()
        })
        .sum()
}

/// Every file under `samples/` of the song in `dir`, relative to it, hidden ones apart.
fn samples(dir: &Path) -> Vec<String> {
    let mut files: Vec<String> =
        crate::project::pieces::sample_entries(dir, &mut Default::default())
            .into_iter()
            .flat_map(|entry| entry.1)
            .map(|f| f.to_string_lossy().replace('\\', "/"))
            .collect();
    files.sort();
    files
}

/// The names of the folders and files directly in `samples/`.
fn items(dir: &Path) -> Vec<String> {
    crate::project::pieces::sample_entries(dir, &mut Default::default())
        .into_iter()
        .map(|entry| entry.0.file_name().unwrap().to_string_lossy().into_owned())
        .collect()
}

/// The player's state as the song in `dir` keeps it.
fn saved_state(dir: &Path) -> String {
    let file = crate::project::pieces::song_files(dir, &mut Default::default())
        .into_iter()
        .find(|f| f.extension().is_some_and(|e| e == "clapstate"))
        .expect("a state file");
    String::from_utf8_lossy(&std::fs::read(dir.join(file)).unwrap()).into_owned()
}

fn open(path: PathBuf) -> SlimphonicApp {
    let mut app = SlimphonicApp::for_test();
    app.open_path(path).expect("opens");
    serve(&mut app);
    app
}

/// Blocks and frames until every player has its sounds, names and knob values: the file is
/// read in the background, a block takes the sounds and the frame after it the rest.
fn serve(app: &mut SlimphonicApp) {
    let started = std::time::Instant::now();
    let mut block = vec![0.0f32; 512 * 2];
    let mut frame = |app: &mut SlimphonicApp| {
        for track in &app.tracks {
            track.track.render_for_test(&mut block, 2, 48_000, 1.0, 1.0);
        }
        app.service_plugin_callbacks();
        app.poll_plugin_params();
        app.tracks
            .iter()
            .any(|t| crate::soundfont::info(&t.track).is_some_and(|i| i.loading.is_some()))
    };
    while frame(app) {
        assert!(started.elapsed().as_secs() < 20, "still loading");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    frame(app);
}

#[test]
fn a_collected_instrument_plays_after_the_song_moved_and_the_original_is_gone() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("sfz_moved");
        let sfz = instrument(&rig.join("original"), 0.5);
        // A `source.json` that is no note of ours stays behind.
        std::fs::write(rig.join("original/source.json"), b"\xff{ nonsense").unwrap();
        let mut app = SlimphonicApp::for_test();
        app.save.samples = SamplesChoice::Collect;
        add_player(&mut app, &sfz);
        let project = rig.join("project");
        assert_eq!(app.save_project_as(project.clone()).unwrap(), None);

        let item = items(&project).remove(0);
        assert!(item.starts_with("tone-") && item.len() == 13, "{item}");
        let inside = |f: &str| format!("samples/{item}/{f}");
        let expected = ["Programs/more.sfzh", "Programs/tone.sfz", "Samples/a.wav"];
        assert_eq!(samples(&project), expected.map(inside));
        // A second save finds the same folder.
        app.save_project(SaveTier::Manual).unwrap();
        assert_eq!(items(&project), [item]);
        app.remove_session_marker();
        drop(app);

        std::fs::rename(&project, rig.join("moved")).unwrap();
        std::fs::remove_dir_all(rig.join("original")).unwrap();
        let mut reopened = open(rig.join("moved"));
        assert!(energy(&reopened) > 1.0);
        reopened.remove_session_marker();
    });
}

#[test]
fn what_is_copied_follows_the_choice_the_size_and_where_the_instrument_lies() {
    use SamplesChoice::{Collect, Reference};
    // Choice, over 20 MB, asked for anyway, among the project downloads, copied.
    for (choice, big, anyway, staged, copied) in [
        (Reference, false, false, false, false),
        (Collect, false, false, false, true),
        (Collect, true, false, false, false),
        (Collect, true, true, false, true),
        (Reference, false, false, true, true),
        (Reference, true, false, true, true),
    ] {
        let case = format!("{choice:?} big {big} anyway {anyway} staged {staged}");
        crate::settings::with_temp_config_home(|| {
            let rig = TestDir::new("sfz_choice");
            let sfz = instrument(&rig.join("original"), 0.5);
            let note = r#"{"source": "https://x/tone.zip"}"#;
            std::fs::write(rig.join("original/source.json"), note).unwrap();
            if big {
                // Sparse: the decoder reads what the header names, the size is the file's.
                let sound = rig.join("original/Samples/a.wav");
                let file = std::fs::File::options().write(true).open(sound).unwrap();
                file.set_len(21_000_000).unwrap();
            }
            let mut app = SlimphonicApp::for_test();
            app.save.samples = choice;
            if staged {
                app.online().project_staging = rig.join("original");
            }
            if anyway {
                let fingerprint = crate::soundfont_item::needs(&sfz).unwrap().fingerprint;
                app.save.collect_anyway.insert(fingerprint);
            }
            add_player(&mut app, &sfz);
            let project = rig.join("project");
            assert_eq!(app.save_project_as(project.clone()).unwrap(), None);

            assert_eq!(!samples(&project).is_empty(), copied, "{case}");
            let state = saved_state(&project);
            let original = sfz.to_str().unwrap();
            assert_eq!(state.contains(original), !copied, "{case}: {state}");
            if !copied {
                // What a missing instrument is known by stays with the song.
                let address = "https://x/tone.zip";
                assert!(state.contains("tone") && state.contains(address), "{case}");
            }
            app.remove_session_marker();
            let mut reopened = open(project);
            assert_eq!(reopened.save.collect_anyway, app.save.collect_anyway);
            reopened.remove_session_marker();
        });
    }
}

#[test]
fn an_autosave_keeps_naming_the_collected_copy() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("sfz_autosave");
        let sfz = instrument(&rig.join("original"), 0.5);
        let mut app = SlimphonicApp::for_test();
        app.save.samples = SamplesChoice::Collect;
        add_player(&mut app, &sfz);
        let project = rig.join("project");
        app.save_project_as(project.clone()).unwrap();
        // The plugin still names the original.
        app.save_project(SaveTier::Full).unwrap();
        app.remove_session_marker();
        drop(app);
        std::fs::remove_dir_all(rig.join("original")).unwrap();

        let mut reopened = open(project.clone());
        assert!(energy(&reopened) > 1.0);
        std::fs::remove_dir_all(project.join("versions")).unwrap();
        assert_eq!(reopened.cleanup_unused_samples(), Ok(0));
        reopened.remove_session_marker();
    });
}

#[test]
fn a_damaged_original_never_replaces_the_complete_copy() {
    use SaveTier::{Full, Manual};
    // Tier, the original refused (else its sound is gone).
    for (tier, refused) in [(Full, false), (Full, true), (Manual, false), (Manual, true)] {
        let case = format!("{tier:?} refused {refused}");
        crate::settings::with_temp_config_home(|| {
            let rig = TestDir::new("sfz_damaged");
            let sfz = instrument(&rig.join("original"), 0.5);
            let mut app = SlimphonicApp::for_test();
            app.save.samples = SamplesChoice::Collect;
            add_player(&mut app, &sfz);
            let project = rig.join("project");
            app.save_project_as(project.clone()).unwrap();
            let all = samples(&project);
            if refused {
                std::fs::write(&sfz, "<region> key=60 sample=a.wav\n".repeat(16_385)).unwrap();
            } else {
                std::fs::remove_file(rig.join("original/Samples/a.wav")).unwrap();
            }
            app.save_project(tier).unwrap();
            app.remove_session_marker();
            drop(app);

            let mut reopened = open(project.clone());
            assert!(energy(&reopened) > 1.0, "{case}");
            std::fs::remove_dir_all(project.join("versions")).unwrap();
            assert_eq!(reopened.cleanup_unused_samples(), Ok(0), "{case}");
            assert_eq!(samples(&project), all, "{case}");
            reopened.remove_session_marker();
        });
    }
}

#[test]
fn a_refused_instrument_among_the_downloads_is_copied_alone_and_the_save_goes_on() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("sfz_refused");
        let sfz = instrument(&rig.join("original"), 0.5);
        let mut app = SlimphonicApp::for_test();
        app.online().project_staging = rig.join("original");
        add_player(&mut app, &sfz);
        // Broken only now: a player loading it would log into the app-wide plugin log,
        // and a test running beside this one would show the line.
        std::fs::write(&sfz, "<region> key=60 sample=a.wav\n".repeat(16_385)).unwrap();
        let project = rig.join("project");
        let issues = app.save_project_as(project.clone()).unwrap().unwrap();
        assert!(
            issues.contains("tone.sfz: it has more than 16384"),
            "{issues}"
        );
        let copies = samples(&project);
        assert!(
            copies.len() == 1 && copies[0].ends_with(".sfz"),
            "{copies:?}"
        );
        app.remove_session_marker();
    });
}

#[test]
fn save_as_and_a_package_carry_the_whole_instrument() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("sfz_carried");
        let sfz = instrument(&rig.join("original"), 0.5);
        let mut app = SlimphonicApp::for_test();
        app.save.samples = SamplesChoice::Collect;
        add_player(&mut app, &sfz);
        app.save_project_as(rig.join("a")).unwrap();
        std::fs::remove_dir_all(rig.join("original")).unwrap();
        // The song's own copy goes with it, whatever the choice.
        app.save.samples = SamplesChoice::Reference;
        assert_eq!(app.save_project_as(rig.join("b")).unwrap(), None);
        std::fs::remove_dir_all(rig.join("a")).unwrap();
        assert_eq!(samples(&rig.join("b")).len(), 3);

        let package = rig.join("song.slimphonic");
        app.save_project_as_package(package.clone(), None).unwrap();
        app.release_working_folder();
        std::fs::remove_dir_all(rig.join("b")).unwrap();
        app.remove_session_marker();
        drop(app);
        let mut reopened = open(package);
        assert!(energy(&reopened) > 1.0);
        reopened.remove_session_marker();
    });
}

#[test]
fn clean_up_keeps_a_used_instrument_and_takes_an_unused_one_as_one_item() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("sfz_clean");
        let sfz = instrument(&rig.join("original"), 0.5);
        let mut app = SlimphonicApp::for_test();
        app.save.samples = SamplesChoice::Collect;
        let idx = add_player(&mut app, &sfz);
        let project = rig.join("project");
        app.save_project_as(project.clone()).unwrap();
        // A folder of the user's own whose name ends in a date is nobody's to take, and a
        // copy a crash left half made goes once it is old.
        let own = project.join("samples/Session-20261229");
        std::fs::create_dir_all(&own).unwrap();
        std::fs::write(own.join("mine.wav"), b"mine").unwrap();
        let [stale, filling] = ["old", "new"].map(|n| {
            let folder = project.join(format!("samples/.incoming-{n}"));
            std::fs::create_dir_all(&folder).unwrap();
            folder
        });
        let long_ago = std::time::SystemTime::now() - std::time::Duration::from_secs(90_000);
        let folder = std::fs::File::open(&stale).unwrap();
        folder.set_modified(long_ago).unwrap();
        let all = samples(&project);
        assert_eq!(app.cleanup_unused_samples(), Ok(0));
        assert!(!stale.exists() && filling.exists());
        // Its sounds are in use, not only the `.sfz`.
        let sound = all.iter().find(|f| f.ends_with("a.wav")).unwrap();
        let sound = crate::platform::fs::canonicalize(project.join(sound)).unwrap();
        assert_eq!(
            app.files_in_use(&project, std::slice::from_ref(&sound))
                .len(),
            1
        );

        let refused = app.refuse_sample_delete(&sound).unwrap_err();
        assert!(refused.contains("is part of a SoundFont"), "{refused}");

        // With its editor open a removal waits for the next frame.
        app.tracks[idx].view.show_editor = false;
        app.remove_track(idx);
        app.save_project(SaveTier::Manual).unwrap();
        // A kept version names it too.
        std::fs::remove_dir_all(project.join("versions")).unwrap();
        // A file added to the instrument's folder makes it the user's to keep.
        let added = project.join("samples").join(&items(&project)[1]).join("x");
        std::fs::write(&added, b"added").unwrap();
        assert_eq!(app.cleanup_unused_samples(), Ok(0));
        std::fs::remove_file(added).unwrap();
        assert_eq!(app.cleanup_unused_samples(), Ok(1));
        assert_eq!(samples(&project), ["samples/Session-20261229/mine.wav"]);
        app.undo();
        assert_eq!(samples(&project), all);
        app.redo();
        assert_eq!(samples(&project), ["samples/Session-20261229/mine.wav"]);
        app.remove_session_marker();
    });
}

#[test]
fn equal_texts_with_different_sounds_stay_two_instruments() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("sfz_twins");
        let twins = [("one", 0.5), ("two", 0.25)].map(|(dir, l)| instrument(&rig.join(dir), l));
        let mut app = SlimphonicApp::for_test();
        app.save.samples = SamplesChoice::Collect;
        for sfz in &twins {
            add_player(&mut app, sfz);
        }
        let project = rig.join("project");
        app.save_project_as(project.clone()).unwrap();
        let both = items(&project);
        assert_eq!(both.len(), 2, "{both:?}");
        app.save_project(SaveTier::Manual).unwrap();
        assert_eq!(items(&project), both, "a later save finds both");
        app.remove_session_marker();
    });
}

#[test]
fn a_sound_that_vanished_is_said_and_the_rest_is_copied() {
    crate::settings::with_temp_config_home(|| {
        let rig = TestDir::new("sfz_vanished");
        let sfz = instrument(&rig.join("original"), 0.5);
        let two = "#include \"more.sfzh\"\n<region> sample=../Samples/b.wav";
        std::fs::write(&sfz, two).unwrap();
        let second = rig.join("original/Samples/b.wav");
        std::fs::copy(rig.join("original/Samples/a.wav"), &second).unwrap();
        let mut app = SlimphonicApp::for_test();
        app.save.samples = SamplesChoice::Collect;
        add_player(&mut app, &sfz);
        std::fs::remove_file(second).unwrap();
        let project = rig.join("project");
        let issues = app.save_project_as(project.clone()).unwrap().unwrap();
        assert!(issues.contains("tone.sfz: 1 sound missing"), "{issues}");
        assert_eq!(samples(&project).len(), 3, "{:?}", samples(&project));
        app.remove_session_marker();
    });
}
