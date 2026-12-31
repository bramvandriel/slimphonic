//! Test-only: SoundFonts as rows of the Samples tab, through real frames.

use super::navigation_tests::{frame, lists, search_for};
use super::*;
use crate::audio_backend::fake::FakeBackend;
use crate::file_kind::preset_path;
use test_tmp::TestDir;

/// Frames until no index is building; returns the next frame's texts.
fn indexed(app: &mut SlimphonicApp, ctx: &egui::Context) -> Vec<(String, egui::Rect)> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    while app.sample_dir_cache.search.is_indexing() {
        assert!(std::time::Instant::now() < deadline, "the index never came");
        std::thread::sleep(std::time::Duration::from_millis(10));
        frame(app, ctx, Vec::new());
    }
    frame(app, ctx, Vec::new())
}

/// The index has not read the file: a worker does, and what it finds is heard, or said.
#[test]
fn a_click_before_the_index_plays_the_soundfont_once_it_is_read_or_says_why_not() {
    let dir = TestDir::new("slimphonic_sound_font_click");
    wav_writer::write_wav_f32(&dir.join("hat.wav"), 1, 48_000, &[0.5; 4800]).unwrap();
    let played = dir.file("played.sfz", "<region> sample=hat.wav key=60\n");
    let silent = dir.file("silent.sfz", "<region> sample=gone.wav key=60\n");
    let (backend, driver) = FakeBackend::new((48_000, 48_000));
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    app.audio = Some(crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap());
    let click = |app: &mut SlimphonicApp, path: &Path| {
        app.browser_selection.sample = Some(path.to_path_buf());
        app.preview_sample(path);
    };
    let until = |app: &mut SlimphonicApp, done: &dyn Fn(&SlimphonicApp) -> bool| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        while !done(app) {
            assert!(std::time::Instant::now() < deadline, "never happened");
            std::thread::sleep(std::time::Duration::from_millis(5));
            app.poll_preview_decodes();
        }
    };
    click(&mut app, &played);
    until(&mut app, &|_| {
        driver.pump(256);
        driver.output().iter().any(|sample| *sample != 0.0)
    });
    click(&mut app, &silent);
    until(&mut app, &|app| app.status.text().is_some());
    assert_eq!(
        app.status.text(),
        Some("silent.sfz could not be played: it has no playable sound")
    );
}

/// A sound still to arrive is looked for again; a complete answer holds until Rescan.
#[test]
fn an_incomplete_soundfont_is_read_again_and_rescan_forgets_the_rest() {
    let dir = TestDir::new("slimphonic_sound_font_kept");
    let path = dir.file("a.sfz", "<region> sample=s.wav key=60\n");
    let size = || read_sound_font(&path).unwrap().size;
    let text = size();
    dir.file("s.wav", "12");
    assert_eq!(size(), text + 2, "the missing sound arrived");
    dir.file("s.wav", "1234");
    assert_eq!(size(), text + 2, "kept");
    SampleDirCache::default().rescan(&dir);
    assert_eq!(size(), text + 4);
}

#[test]
fn a_soundfont_is_a_row_with_its_size_its_fragments_hidden_and_enter_makes_its_track() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("slimphonic_sound_font_rows");
        std::fs::create_dir(dir.join("sounds")).unwrap();
        wav_writer::write_wav_f32(&dir.join("sounds/hat.wav"), 1, 48_000, &[0.5; 480]).unwrap();
        let main = "#include \"keys.sfz\"\n";
        let keys = "<region> sample=sounds/hat.wav key=42\n";
        let instrument = dir.file("piano.sfz", main);
        dir.file("keys.sfz", keys);
        let sound = std::fs::metadata(dir.join("sounds/hat.wav")).unwrap().len();
        let size = |texts: usize| crate::app_online_libraries::format_size(texts as u64 + sound);
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Samples;
        app.sample_libraries = vec![SampleLibrary::new("Lib".into(), dir.to_path_buf())];
        let row = |name: &str| format!("{} {name}", icons::SOUND_FONT);

        // Before the folder is read: every `.sfz`, the fragment too, without a size.
        let before = frame(&mut app, &ctx, Vec::new());
        assert!(lists(&before, &row("piano.sfz")) && lists(&before, &row("keys.sfz")));
        assert!(lists(&before, "sounds") && !lists(&before, &size(main.len() + keys.len())));

        let after = indexed(&mut app, &ctx);
        assert!(lists(&after, &row("piano.sfz")) && lists(&after, "sounds"));
        assert!(!lists(&after, "keys.sfz"), "a fragment is no row");
        assert!(lists(&after, &size(main.len() + keys.len())));

        let hits = search_for(&mut app, &ctx, "sfz");
        assert!(lists(&hits, &row("piano.sfz")) && !lists(&hits, "keys.sfz"));
        *app.browser_filters.get_mut(LeftTab::Samples) = String::new();
        app.browser_filters.settle_samples(&ctx, 0.0, true);

        // Written again, it is read again.
        let longer = format!("{main}// longer\n");
        std::fs::write(&instrument, &longer).unwrap();
        app.sample_dir_cache.rescan(&dir);
        frame(&mut app, &ctx, Vec::new());
        let again = indexed(&mut app, &ctx);
        assert!(lists(&again, &size(longer.len() + keys.len())));

        app.browser_selection.sample = Some(instrument);
        app.browser_active = true;
        let enter = egui::Event::Key {
            key: egui::Key::Enter,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };
        frame(&mut app, &ctx, vec![enter]);
        app.run_busy_jobs(&ctx);
        assert_eq!(app.tracks.len(), 1);
        let handle = app.tracks[0].slot.handle().unwrap();
        assert_eq!(handle.plugin_id(), crate::BUNDLED_SOUNDFONT_ID);
    });
}

#[test]
fn an_sf2_row_unfolds_to_its_presets_which_the_filter_finds_and_enter_adds() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("slimphonic_sf2_rows");
        let file = dir.file("two.sf2", sf2::fixture::font().bytes());
        let ctx = crate::fonts::context();
        let mut app = SlimphonicApp::new(ctx.clone(), None, None);
        app.left_tab = LeftTab::Samples;
        app.sample_libraries = vec![SampleLibrary::new("Lib".into(), dir.to_path_buf())];
        let row = |name: &str| format!("{} {name}", icons::SOUND_FONT);
        let key = |key| egui::Event::Key {
            key,
            physical_key: None,
            pressed: true,
            repeat: false,
            modifiers: egui::Modifiers::NONE,
        };

        // The first frame starts the index.
        frame(&mut app, &ctx, Vec::new());
        let folded = indexed(&mut app, &ctx);
        assert!(lists(&folded, &row("two.sf2")) && !lists(&folded, &row("Drums")));
        let size = std::fs::metadata(&file).unwrap().len();
        assert!(lists(
            &folded,
            &crate::app_online_libraries::format_size(size)
        ));
        app.browser_selection.sample = Some(file.clone());
        app.browser_active = true;
        frame(&mut app, &ctx, vec![key(egui::Key::ArrowRight)]);
        let open = frame(&mut app, &ctx, Vec::new());
        assert!(lists(&open, &row("Keys")) && lists(&open, &row("Drums")));
        assert_eq!(app.tracks.len(), 0, "unfolding adds nothing");

        let hits = search_for(&mut app, &ctx, "drum");
        assert!(lists(&hits, "two.sf2/Drums") && !lists(&hits, "Keys"));

        app.browser_selection.sample = Some(preset_path(&file, "Drums", 128 << 16));
        app.browser_active = true;
        frame(&mut app, &ctx, vec![key(egui::Key::Enter)]);
        app.run_busy_jobs(&ctx);
        assert_eq!(app.tracks.len(), 1);
        assert_eq!(app.tracks[0].name, "Drums");
    });
}
