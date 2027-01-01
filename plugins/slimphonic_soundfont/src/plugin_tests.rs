//! The plugin through its C ABI, on tiny instruments written into a scratch folder.

use super::*;
use clap_test_host::{whole_and_split, StereoBlock, TestPlugin, TimedEvent};
use std::ffi::CString;
use std::path::{Path, PathBuf};
use test_tmp::TestDir;

clap_test_host::standard_plugin_tests! {
    entry: &super::clap_entry, id: super::PLUGIN_ID, instrument: true,
    shared: super::Shared,
    new: || playing(&instrument(A).1),
}

const RATE: f64 = 48_000.0;

/// `hz` as a second of a 16-bit mono cosine, so the first frame already sounds.
fn tone(hz: f64) -> Vec<i32> {
    (0..48_000)
        .map(|i| ((i as f64 * hz / RATE * std::f64::consts::TAU).cos() * 16_000.0) as i32)
        .collect()
}

/// An instrument in its own folder: `text`, with `a.wav` (440 Hz) and `b.wav` (880 Hz).
fn instrument(text: &str) -> (TestDir, PathBuf) {
    let dir = TestDir::new("soundfont");
    for (name, hz) in [("a.wav", 440.0), ("b.wav", 880.0)] {
        let tags = wav_writer::WavTags::default();
        wav_writer::write_wav_pcm(&dir.join(name), 1, 48_000, 16, &tone(hz), &tags)
            .expect("write the sound");
    }
    let path = dir.file("test.sfz", text);
    (dir, path)
}

const A: &str = "<region> sample=a.wav pitch_keycenter=69";

fn new() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

/// A state naming `path` and nothing else.
fn state_of(path: &Path) -> Vec<u8> {
    let path = path.to_str().expect("a UTF-8 test path");
    let mut bytes = Vec::new();
    for word in [state::MAGIC, state::VERSION, path.len() as u32] {
        bytes.extend_from_slice(&word.to_le_bytes());
    }
    bytes.extend_from_slice(path.as_bytes());
    // No preset, fingerprint, name, size, source, values or controller names.
    bytes.extend_from_slice(&[0; 32]);
    bytes
}

fn soundfont(plugin: &TestPlugin) -> &ClapPluginSoundfont {
    unsafe { plugin.extension(CLAP_EXT_SOUNDFONT) }.expect("the player's own extension")
}

fn pick(plugin: &TestPlugin, path: &Path) {
    ask(plugin, path, false);
}

fn ask(plugin: &TestPlugin, path: &Path, moved: bool) {
    let path = CString::new(path.to_str().expect("a UTF-8 test path")).expect("no NUL");
    assert!(unsafe { (soundfont(plugin).load)(plugin.ptr(), path.as_ptr(), 0, moved) });
}

/// Polls until the latest pick is read, without a block processed.
fn wait(plugin: &TestPlugin) {
    let started = std::time::Instant::now();
    while status(plugin).loading {
        assert!(started.elapsed().as_secs() < 20, "still loading");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

fn status(plugin: &TestPlugin) -> ClapSoundfontStatus {
    let mut status: ClapSoundfontStatus = unsafe { std::mem::zeroed() };
    assert!(unsafe { (soundfont(plugin).status)(plugin.ptr(), &mut status) });
    status
}

fn text(chars: &[c_char]) -> String {
    let chars = unsafe { CStr::from_ptr(chars.as_ptr()) };
    chars.to_string_lossy().into_owned()
}

/// A plugin that has loaded `state` and whose sounds are in.
fn with_state(state: &[u8]) -> TestPlugin {
    let plugin = new();
    assert!(plugin.load(state), "the state loads");
    wait(&plugin);
    plugin.restart();
    plugin
}

fn playing(path: &Path) -> TestPlugin {
    with_state(&state_of(path))
}

fn report(plugin: &TestPlugin) -> Option<Result<Description, String>> {
    unsafe { Plugin::shared_of(plugin.ptr()).main().report.clone() }
}

fn info(plugin: &TestPlugin, id: u32) -> (u32, f64) {
    let ext = unsafe { plugin.extension::<ClapPluginParams>(CLAP_EXT_PARAMS) }.expect("params");
    let index = (0..params::COUNT as u32)
        .find(|&i| params::id_at(i) == Some(id))
        .expect("a parameter");
    let mut info: ClapParamInfo = unsafe { std::mem::zeroed() };
    assert!(unsafe { (ext.get_info)(plugin.ptr(), index, &mut info) });
    (info.flags, info.default_value)
}

fn peak(block: &StereoBlock) -> f32 {
    block.0.iter().fold(0.0, |a, s| a.max(s.abs()))
}

/// Rising zero crossings per second of the left side.
fn pitch(left: &[f32]) -> f64 {
    let rises: Vec<usize> = (1..left.len())
        .filter(|&i| left[i - 1] < 0.0 && left[i] >= 0.0)
        .collect();
    let (first, last) = (rises[0], rises[rises.len() - 1]);
    (rises.len() - 1) as f64 * RATE / (last - first) as f64
}

#[test]
fn a_key_plays_its_pitch_from_a_file_and_from_a_generator() {
    for (text, key, hz) in [
        (A, 69, 440.0),
        (A, 81, 880.0),
        ("<region> sample=*sine", 69, 440.0),
        ("<region> sample=*saw", 57, 220.0),
    ] {
        let (_dir, path) = instrument(text);
        let out = playing(&path).render(&[TimedEvent::On(0, key, 1.0)], 24_000, 256);
        let got = pitch(&out.0[1_000..]);
        assert!(
            (got - hz).abs() < hz * 0.005,
            "{text} key {key}: {got} Hz, not {hz}"
        );
    }
}

#[test]
fn the_knobs_and_the_players_own_mix_are_heard() {
    let (_dir, path) = instrument(A);
    let plugin = playing(&path);
    let note = TimedEvent::On(0, 69, 1.0);
    let play = |id: u32, value: f64| {
        plugin.reset();
        let before = [(params::TUNE, 0.0), (params::LEVEL, 0.0), (id, value)];
        plugin.flush_values(&before);
        plugin.render(&[note], 4_800, 256).0.split_off(2_400)
    };
    let loudness = |left: &[f32]| left.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    let rest = play(params::TUNE, 0.0);
    assert!((pitch(&play(params::TUNE, 100.0)) - 466.16).abs() < 5.0);
    assert!(loudness(&play(params::LEVEL, -12.0)) < 0.3 * loudness(&rest));
    assert!(loudness(&play(params::TONE, 0.0)) < 0.5 * loudness(&rest));
    let quiet = play(params::CC_BASE + 7, 0.25);
    assert!(
        loudness(&quiet) < 0.5 * loudness(&rest),
        "CC 7 is the player's volume"
    );
}

#[test]
fn a_note_starts_on_its_own_frame() {
    let (_dir, path) = instrument(A);
    let out = playing(&path).render(&[TimedEvent::On(100, 69, 1.0)], 256, 256);
    let first = out.0.iter().position(|&s| s != 0.0);
    assert_eq!(first, Some(100));
}

#[test]
fn mid_block_events_match_a_block_split_at_their_frames() {
    let (_dir, path) = instrument(A);
    let events = [
        TimedEvent::On(10, 69, 0.8),
        TimedEvent::Param(40, params::LEVEL, -6.0),
        TimedEvent::Midi(70, 0xB0, 11, 100),
        TimedEvent::Off(130, 69),
        TimedEvent::On(200, 81, 0.5),
    ];
    let (whole, split) = whole_and_split(|| playing(&path), &[], &events);
    assert!(peak(&whole) > 0.0);
    assert_eq!(whole, split);
}

#[test]
fn a_file_with_a_knob_called_release_reopens_with_both_values_and_names() {
    let (_dir, path) = instrument(&format!("<control> label_cc72=Release set_cc72=32 {A}"));
    let knob = params::CC_BASE + 72;
    let first = playing(&path);
    let (flags, default) = info(&first, knob);
    assert_eq!(
        flags & CLAP_PARAM_IS_HIDDEN,
        0,
        "a named controller is shown"
    );
    assert!((default - 32.0 / 127.0).abs() < 1e-6);
    assert_eq!(first.get_value(knob), Some(default));
    assert_ne!(info(&first, knob + 1).0 & CLAP_PARAM_IS_HIDDEN, 0);
    assert_eq!(first.param_name(knob + 1).as_deref(), Some("CC 73"));
    first.flush_values(&[(params::RELEASE, 0.5), (knob, 0.75)]);

    let saved = first.save().expect("save");
    let again = new();
    assert!(again.load(&saved));
    // Before the sounds are in.
    assert_eq!(again.param_name(knob).as_deref(), Some("Release (CC 72)"));
    wait(&again);
    again.restart();
    assert_eq!(
        again.param_name(params::RELEASE).as_deref(),
        Some("Release")
    );
    assert_eq!(again.get_value(params::RELEASE), Some(0.5));
    assert_eq!(again.get_value(knob), Some(0.75));
    assert_eq!(again.save().expect("save"), saved);
}

const RELEASE_AT_32: &str = "<control> label_cc72=Release set_cc72=32";

#[test]
fn a_state_saved_before_the_sounds_are_in_leaves_the_files_start_values() {
    let (_dir, path) = instrument(&format!("{RELEASE_AT_32} {A}"));
    let knob = params::CC_BASE + 72;
    let waiting = new();
    assert!(waiting.load(&state_of(&path)));
    waiting.flush_values(&[(knob + 1, 0.5)]);
    let reopened = with_state(&waiting.save().expect("save"));
    assert_eq!(reopened.get_value(knob), Some(info(&reopened, knob).1));
    assert!(info(&reopened, knob).1 > 0.2);
    assert_eq!(reopened.get_value(knob + 1), Some(0.5), "the host's stays");
}

#[test]
fn a_path_alone_for_the_file_in_memory_gives_its_start_values_and_names() {
    let (_dir, path) = instrument(&format!("{RELEASE_AT_32} {A}"));
    let knob = params::CC_BASE + 72;
    let plugin = playing(&path);
    let saved = plugin.save().expect("save");
    plugin.flush_values(&[(knob, 1.0), (params::TUNE, 50.0)]);
    assert!(plugin.load(&state_of(&path)));
    assert_eq!(plugin.get_value(knob), Some(info(&plugin, knob).1));
    assert_eq!(plugin.get_value(params::TUNE), Some(0.0));
    assert_eq!(plugin.param_name(knob).as_deref(), Some("Release (CC 72)"));
    assert_eq!(plugin.save().expect("save"), saved);
}

#[test]
fn a_value_from_the_host_is_held_in_its_range() {
    let plugin = new();
    plugin.flush_values(&[(params::CC_BASE + 72, 5.0), (params::LEVEL, -100.0)]);
    assert_eq!(plugin.get_value(params::CC_BASE + 72), Some(1.0));
    assert_eq!(plugin.get_value(params::LEVEL), Some(-24.0));
}

#[test]
fn controller_121_starts_nothing_and_centres_the_wheel() {
    let (_dir, path) = instrument(&format!(
        "{A} <region> sample=b.wav key=-1 on_locc70=64 on_hicc70=127"
    ));
    let plugin = playing(&path);
    plugin.flush_values(&[(params::CC_BASE + 70, 1.0)]);
    plugin.reset();
    let reset = TimedEvent::Midi(0, 0xB0, 121, 0);
    assert_eq!(peak(&plugin.render(&[reset], 512, 256)), 0.0);
    let bent = [
        TimedEvent::Midi(0, 0xE0, 127, 127),
        reset.at(1),
        TimedEvent::On(2, 69, 1.0),
    ];
    assert!((pitch(&plugin.render(&bent, 4_800, 256).0) - 440.0).abs() < 5.0);
}

#[test]
fn a_long_label_gives_way_to_the_controllers_number() {
    let label = "é".repeat(200);
    let (_dir, path) = instrument(&format!("<control> label_cc72={label} {A}"));
    let name = playing(&path)
        .param_name(params::CC_BASE + 72)
        .expect("a name");
    assert!(
        name.starts_with("éé") && name.ends_with("é (CC 72)"),
        "{name}"
    );
}

#[test]
fn what_is_not_there_is_silent_and_said_and_the_rest_plays() {
    let note = [TimedEvent::On(0, 69, 1.0)];
    let empty = new();
    assert_eq!(peak(&empty.render(&note, 512, 256)), 0.0);
    assert!(report(&empty).is_none());

    let (dir, path) = instrument(&format!(
        "<control> label_cc1=Swell {A} <region> sample=gone.wav key=60 \
         <region> sample=broken.wav key=61"
    ));
    dir.file("broken.wav", b"not a sound");
    let plugin = playing(&path);
    assert!(peak(&plugin.render(&note, 512, 256)) > 0.1);
    let mut missing = report(&plugin).expect("loaded").expect("a player").missing;
    missing.sort();
    assert_eq!(missing, ["broken.wav", "gone.wav"]);
    let saved = plugin.save().expect("save");

    std::fs::remove_file(&path).expect("remove the instrument");
    let gone = with_state(&saved);
    assert_eq!(peak(&gone.render(&note, 512, 256)), 0.0);
    assert!(matches!(report(&gone), Some(Err(_))));
    // The path and the names stay.
    assert_eq!(gone.save().expect("save"), saved);
}

#[test]
fn a_controller_in_the_notes_changes_the_sound_and_no_parameter() {
    let (_dir, path) = instrument(&format!(
        "{A} hicc11=63 <region> sample=b.wav pitch_keycenter=69 locc11=64"
    ));
    let plugin = playing(&path);
    let hz = |events: &[TimedEvent]| pitch(&plugin.render(events, 4_800, 256).0);
    let note = TimedEvent::On(0, 69, 1.0);
    let id = params::CC_BASE + 11;
    let pedal = TimedEvent::Midi(0, 0xB0, 11, 127);
    assert!((hz(&[note]) - 440.0).abs() < 5.0);
    plugin.reset();
    assert!((hz(&[pedal, note]) - 880.0).abs() < 10.0);
    assert_eq!(plugin.get_value(id), Some(0.0));
    // Stop: the parameter counts again.
    plugin.reset();
    assert!((hz(&[note]) - 440.0).abs() < 5.0);
    plugin.reset();
    // As it does when it moves.
    let moved = [pedal, TimedEvent::Param(1, id, 0.0), note.at(2)];
    assert!((hz(&moved) - 440.0).abs() < 5.0);
}

#[test]
fn a_loaded_instrument_plays_without_allocating() {
    let (_dir, path) = instrument(&format!("{A} ampeg_release=0.1"));
    let plugin = playing(&path);
    let events = [
        TimedEvent::On(0, 69, 0.9),
        TimedEvent::Midi(20, 0xB0, 11, 90),
        TimedEvent::Param(40, params::CC_BASE + 7, 0.5),
        TimedEvent::Off(100, 69),
    ];
    let list = clap_test_host::EventList::new(&events);
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..16 {
        plugin.process_events(None, &mut l, &mut r, &list);
    }
    plugin.reset();
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(after, before);
}

/// The largest step from one sample to the next.
fn step(left: &[f32]) -> f32 {
    let steps = left.windows(2).map(|w| (w[1] - w[0]).abs());
    steps.fold(0.0, f32::max)
}

/// [`instrument`] with a second one beside it, playing 880 Hz where the first plays 440.
fn two_instruments(first: &str, second: &str) -> (TestDir, PathBuf, PathBuf) {
    let (dir, path) = instrument(&format!("{first} {A}"));
    let text = format!("{second} <region> sample=b.wav pitch_keycenter=69");
    let other = dir.file("other.sfz", text);
    (dir, path, other)
}

#[test]
fn a_swap_under_a_held_note_fades_without_a_click_and_the_next_note_plays_the_new_instrument() {
    let (_dir, path, other) = two_instruments("", "");
    let plugin = playing(&path);
    let note = TimedEvent::On(0, 69, 1.0);
    let before = plugin.render(&[note], 4_800, 256).0;
    pick(&plugin, &other);
    wait(&plugin);

    // The audio thread: fade, swap and hand back without the allocator.
    let list = clap_test_host::EventList::new(&[]);
    let mut after = vec![0.0; 1_024];
    let mut right = vec![0.0; 256];
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let count = counts();
    for left in after.chunks_mut(256) {
        plugin.process_events(None, left, &mut right, &list);
    }
    assert_eq!(counts(), count);

    let joined = [&before[4_799..], &after[..]].concat();
    assert!(step(&joined) <= 1.2 * step(&before), "no click");
    assert!(joined[..200].iter().any(|&s| s != 0.0), "a fade, not a cut");
    assert!(after[512..].iter().all(|&s| s == 0.0), "not started again");
    let next = plugin.render(&[note], 4_800, 256);
    assert!((pitch(&next.0[1_000..]) - 880.0).abs() < 10.0);
}

#[test]
fn the_last_pick_wins_with_what_was_moved_while_it_loaded() {
    let (_dir, path, other) = two_instruments(RELEASE_AT_32, "<control> set_cc72=100 set_cc1=64");
    let release = params::CC_BASE + 72;
    let wheel = params::CC_BASE + 1;
    let plugin = playing(&path);
    plugin.flush_values(&[(release, 1.0)]);
    for next in [&other, &path, &other] {
        pick(&plugin, next);
    }
    plugin.flush_values(&[(wheel, 0.25)]);
    let saved = plugin.save().expect("save");
    let named = other.to_str().expect("UTF-8").as_bytes();
    assert!(saved.windows(named.len()).any(|w| w == named));
    wait(&plugin);

    let out = plugin.render(&[TimedEvent::On(0, 69, 1.0)], 4_800, 256);
    assert!((pitch(&out.0[1_000..]) - 880.0).abs() < 10.0);
    plugin.on_main_thread();
    let done = status(&plugin);
    assert!(!done.loading && done.done == done.total && done.total > 0);
    assert!(done.memory > 0 && !done.pending && text(&done.error).is_empty());
    assert_eq!(plugin.get_value(release), Some(info(&plugin, release).1));
    assert!(info(&plugin, release).1 > 0.7, "the new file's start value");
    assert_eq!(plugin.get_value(wheel), Some(0.25), "the knob's");

    // Destroyed with a load running.
    pick(&plugin, &path);
}

#[test]
fn a_load_that_fails_keeps_the_old_sound_and_says_what_was_asked_for() {
    let (dir, path) = instrument(A);
    let plugin = playing(&path);
    let saved = plugin.save().expect("save");
    let silent = dir.file("silent.sfz", "<region> sample=nowhere.wav");
    for next in [dir.join("gone.sfz"), silent] {
        pick(&plugin, &next);
        wait(&plugin);
        // Said without a block processed, and what plays is what is kept.
        let failed = status(&plugin);
        assert!(!text(&failed.error).is_empty() && !failed.pending);
        assert_eq!(plugin.save().expect("save"), saved);
        let out = plugin.render(&[TimedEvent::On(0, 69, 1.0)], 4_800, 256);
        assert!((pitch(&out.0[1_000..]) - 440.0).abs() < 5.0);
        plugin.reset();
    }

    // Nor do a state's knobs stay when its file does not load.
    let other = new();
    assert!(other.load(&state_of(&dir.join("gone.sfz"))));
    other.flush_values(&[(params::CC_BASE + 20, 0.9), (params::LEVEL, -24.0)]);
    assert!(plugin.load(&other.save().expect("save")));
    wait(&plugin);
    status(&plugin);
    assert_eq!(plugin.get_value(params::LEVEL), Some(0.0));
    assert_eq!(plugin.save().expect("save"), saved);
}

#[test]
fn a_pick_puts_the_shape_knobs_at_rest_and_keeps_the_level() {
    let (_dir, path, other) = two_instruments("", "");
    let plugin = playing(&path);
    let shape = [
        (params::ATTACK, 0.5),
        (params::RELEASE, -0.5),
        (params::TONE, 0.2),
        (params::TUNE, 30.0),
    ];
    plugin.flush_values(&shape);
    plugin.flush_values(&[(params::LEVEL, -24.0)]);
    let note = TimedEvent::On(0, 69, 1.0);
    plugin.reset();
    let settled = plugin.render(&[note], 4_800, 256).0.split_off(2_400);
    let loudest = |left: &[f32]| left.iter().fold(0.0f32, |a, s| a.max(s.abs()));
    plugin.reset();
    pick(&plugin, &other);
    wait(&plugin);
    let first = plugin.render(&[note], 4_800, 256);
    for (id, _) in shape {
        let rest = params::spec(id).expect("a knob").default;
        assert_eq!(plugin.get_value(id), Some(rest), "{id}");
    }
    assert_eq!(plugin.get_value(params::LEVEL), Some(-24.0));
    // No start at 0 dB: the closed filter only made the old one quieter.
    assert!(loudest(&first.0) <= loudest(&settled) * 4.0);
}

#[test]
fn an_instrument_built_for_another_rate_keeps_its_pitch() {
    let (_dir, path) = instrument(A);
    let plugin = new();
    pick(&plugin, &path);
    wait(&plugin);
    let ptr = plugin.ptr();
    unsafe {
        ((*ptr).stop_processing)(ptr);
        ((*ptr).deactivate)(ptr);
        assert!(((*ptr).activate)(ptr, 96_000.0, 1, 4_096));
        assert!(((*ptr).start_processing)(ptr));
    }
    // Counted at 48 kHz, so half the number.
    let out = plugin.render(&[TimedEvent::On(0, 69, 1.0)], 9_600, 256);
    assert!((pitch(&out.0[2_000..]) - 220.0).abs() < 3.0);
}

#[test]
fn a_pick_is_never_known_by_the_old_files_name_and_by_its_own_once_read() {
    let (dir, first) = instrument(A);
    for moved in [false, true] {
        let plugin = playing(&first);
        let known = || {
            let main = unsafe { Plugin::shared_of(plugin.ptr()).main() };
            (
                main.name.clone(),
                main.size > 0,
                main.fingerprint.is_empty(),
            )
        };
        assert_eq!(known(), ("test".to_string(), true, false));
        ask(&plugin, &dir.file("other.sfz", A), moved);
        assert_eq!(known(), (String::new(), false, true), "{moved}");
        // Read, its sounds taken by no block yet.
        wait(&plugin);
        let saved = plugin.save().expect("save");
        let named = b"\x05\0\0\0other";
        assert!(saved.windows(named.len()).any(|w| w == named));
    }
}

#[test]
fn an_sf2_loads_the_preset_asked_for_and_its_state_keeps_the_number() {
    let dir = TestDir::new("soundfont-sf2");
    let path = dir.file("two.sf2", sf2::fixture::font().bytes());
    let name = CString::new(path.to_str().expect("a UTF-8 test path")).expect("no NUL");
    // "Keys" is bank 0 program 5 and reads four sounds, "Drums" bank 128 one.
    for (preset, sounds) in [(128 << 16, 1), (5, 4), (sf2::FIRST, 4)] {
        let plugin = new();
        assert!(unsafe { (soundfont(&plugin).load)(plugin.ptr(), name.as_ptr(), preset, false) });
        wait(&plugin);
        assert_eq!(status(&plugin).memory, sounds * 200, "{preset}");
        plugin.restart();
        let saved = plugin.save().expect("save");
        let reopened = with_state(&saved);
        assert_eq!(status(&reopened).memory, sounds * 200, "{preset}: reopened");
        assert_eq!(reopened.save().expect("save"), saved, "{preset}");
    }
    let plugin = new();
    assert!(unsafe { (soundfont(&plugin).load)(plugin.ptr(), name.as_ptr(), 6, false) });
    wait(&plugin);
    assert!(text(&status(&plugin).error).contains("no such preset"));

    // Eight headers that each claim the whole pool ask for eight times the file.
    use sf2::fixture::{bag, font, INSTRUMENT, SAMPLE};
    let mut greedy = font();
    greedy.presets = vec![("All", 0, 0, vec![bag(&[(INSTRUMENT, 0)])])];
    greedy.instruments = vec![(0..8).map(|i| bag(&[(SAMPLE, i)])).collect()];
    greedy.samples = vec![(10_000, 1, 0); 8];
    let mut bytes = greedy.bytes();
    let first = bytes
        .windows(4)
        .position(|w| w == b"shdr")
        .expect("headers")
        + 8;
    for record in 0..8 {
        let at = first + record * 46 + 20;
        bytes[at..at + 4].copy_from_slice(&0u32.to_le_bytes());
        bytes[at + 4..at + 8].copy_from_slice(&80_000u32.to_le_bytes());
    }
    let path = dir.file("greedy.sf2", bytes);
    pick(&plugin, &path);
    wait(&plugin);
    assert!(text(&status(&plugin).error).contains("overlap"));
}

#[test]
fn a_16_bit_file_is_held_as_it_is() {
    let dir = TestDir::new("soundfont-16");
    let samples = [0, 1, -1, 32_767, -32_768, 12_345, -23_456, 2];
    let tags = wav_writer::WavTags::default();
    let path = dir.join("a.wav");
    wav_writer::write_wav_pcm(&path, 2, 44_100, 16, &samples, &tags).expect("write");
    let data = region_loader::decode(&path).expect("decodes");
    assert_eq!(data.bytes(), samples.len() * 2);
    let whole = region_engine::Sound {
        frames: 0..4,
        ..Default::default()
    };
    let playback = region_engine::Playback::new(&whole, &data);
    let (mut l, mut r) = ([0.0f32; 4], [0.0f32; 4]);
    playback.fill(&data, &playback.playhead(), 0, &mut l, &mut r);
    for i in 0..4 {
        assert_eq!(
            [l[i], r[i]].map(|s| (s * 32768.0) as i32),
            [samples[2 * i], samples[2 * i + 1]]
        );
    }
}
