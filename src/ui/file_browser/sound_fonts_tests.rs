//! Test-only: SoundFonts as rows of the Samples tab, through real frames.

use super::navigation_tests::{frame, lists, search_for};
use super::*;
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
        assert_eq!(handle.plugin_id(), crate::BUNDLED_DRUMKIT_ID);
    });
}
