//! The SoundFont Player in the app: loading through it and what it says.

use super::*;
use crate::app_ab_tests::app_with_engine;
use crate::audio_backend::fake::FakeDriver;
use crate::plugin_source::PluginSource;
use crate::SlimphonicApp;
use std::sync::Arc;
use test_tmp::TestDir;

/// Two seconds of a 16-bit square wave, so the first frame already sounds.
pub(crate) fn sound(dir: &TestDir) {
    let samples: Vec<i32> = (0..96_000)
        .map(|i| if i / 50 % 2 == 0 { 12_000 } else { -12_000 })
        .collect();
    let tags = wav_writer::WavTags::default();
    wav_writer::write_wav_pcm(&dir.join("a.wav"), 1, 48_000, 16, &samples, &tags)
        .expect("write the sound");
}

/// An app with one track playing the player, and its folder with `a.wav`.
pub(crate) fn app_with_player() -> (SlimphonicApp, FakeDriver, TestDir, usize) {
    let (mut app, driver) = app_with_engine();
    let dir = TestDir::new("soundfont-app");
    sound(&dir);
    let player = crate::plugin_library::bundled_clap("slimphonic_soundfont", "soundfont.clap");
    let source = PluginSource::clap(&player, "com.slimphonic.soundfont");
    let idx = app.add_track_with_plugin(&source, "Player");
    (app, driver, dir, idx)
}

/// Runs blocks and callbacks until what the player says passes `done`.
pub(crate) fn settle(
    app: &mut SlimphonicApp,
    driver: &mut FakeDriver,
    idx: usize,
    done: impl Fn(&SoundfontInfo) -> bool,
) -> Arc<SoundfontInfo> {
    let started = std::time::Instant::now();
    loop {
        driver.pump_blocks(1, 256);
        app.service_plugin_callbacks();
        app.poll_plugin_params();
        let info = info(&app.tracks[idx].track).expect("a player");
        if info.loading.is_none() && done(&info) {
            return info;
        }
        assert!(started.elapsed().as_secs() < 10, "never heard");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

#[test]
fn the_app_loads_a_file_and_reads_what_the_player_says_about_it() {
    let (mut app, mut driver, dir, idx) = app_with_player();
    let path = dir.file(
        "switched.sfz",
        "<control> label_cc22=Named \
         <global> sw_lokey=24 sw_hikey=25 sw_default=24 \
         <region> sample=a.wav key=60 sw_last=24 sw_label=Long made_up=1 \
         <region> sample=a.wav key=61 sw_last=25 sw_label=Short volume_oncc21=3 volume_oncc22=3 \
         <region> sample=gone.wav key=62",
    );
    load(&app.tracks[idx].track, &path).expect("asked");
    let heard = settle(&mut app, &mut driver, idx, |i| !i.missing.is_empty());
    assert_eq!(heard.path, path);
    assert_eq!(heard.missing, ["gone.wav"]);
    assert_eq!(heard.unsupported, [("made_up".to_string(), 1)]);
    assert_eq!(
        heard.switches,
        [(24, "Long".to_string()), (25, "Short".to_string())]
    );
    assert_eq!(heard.switch, Some(24));
    assert_eq!(heard.keys, [3 << 60, 0]);
    assert_eq!(heard.unnamed, [21], "used, and not labelled");
    assert!(heard.memory > 0 && heard.error.is_none());
    let again = info(&app.tracks[idx].track).expect("a player");
    assert!(Arc::ptr_eq(&heard, &again), "nothing changed");

    load(&app.tracks[idx].track, &dir.join("no.sfz")).expect("asked");
    let failed = settle(&mut app, &mut driver, idx, |i| i.error.is_some());
    assert_eq!(failed.path, dir.join("no.sfz"));
    assert_eq!(failed.switches, heard.switches, "the old sound stays");
}
