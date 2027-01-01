//! The plugin through its C ABI, on tiny kits written into a scratch folder.

use super::*;
use clap_test_host::{
    whole_and_split, EventList, TestPlugin,
    TimedEvent::{self, Choke, Expression, Midi, Off, On, Param},
};
use std::path::Path;
use test_tmp::TestDir;

clap_test_host::standard_plugin_tests! {
    entry: &super::clap_entry, id: super::PLUGIN_ID, instrument: true,
    shared: super::Shared,
}

const RATE: usize = 48_000;
const KEY: i16 = FIRST_PAD_NOTE as i16;
/// The Transients lookahead: what every output frame is late by.
const LATE: usize = 72;

fn write_wav(path: &Path, channels: u16, samples: &[i16]) {
    let samples: Vec<i32> = samples.iter().map(|&s| i32::from(s)).collect();
    let tags = wav_writer::WavTags::default();
    wav_writer::write_wav_pcm(path, channels, RATE as u32, 16, &samples, &tags)
        .expect("write the sound");
}

/// A second of `level` of full scale.
fn flat(level: f32) -> Vec<i16> {
    vec![(level * 32_768.0).min(32_767.0) as i16; RATE]
}

/// `frames` of a cosine of `hz`, so the first frame already sounds.
fn tone(hz: f64, frames: usize) -> Vec<i16> {
    let step = hz / RATE as f64 * std::f64::consts::TAU;
    (0..frames)
        .map(|i| ((i as f64 * step).cos() * 16_000.0) as i16)
        .collect()
}

/// A folder holding `sounds`, each a mono file.
fn folder(sounds: &[(&str, Vec<i16>)]) -> TestDir {
    let dir = TestDir::new("drumkit");
    for (name, samples) in sounds {
        write_wav(&dir.join(name), 1, samples);
    }
    dir
}

fn new() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

fn kit(plugin: &TestPlugin) -> &ClapPluginDrumkit {
    unsafe { plugin.extension(CLAP_EXT_DRUMKIT) }.expect("the kit's own extension")
}

fn pad_data(key: i32, source: u32, path: &str) -> ClapDrumkitPadData {
    ClapDrumkitPadData {
        key,
        source,
        path: path.as_ptr(),
        path_len: path.len() as u32,
        name: std::ptr::null(),
        name_len: 0,
    }
}

fn set_pad(plugin: &TestPlugin, pad: u32, source: u32, path: &Path) {
    let path = path.to_str().expect("a UTF-8 test path");
    let data = pad_data(-1, source, path);
    assert!(unsafe { (kit(plugin).set_pad)(plugin.ptr(), pad, &data) });
}

fn file(plugin: &TestPlugin, pad: u32, path: &Path) {
    set_pad(plugin, pad, CLAP_DRUMKIT_SOURCE_FILE, path);
}

/// The `.sfz` at `path` on pads 0.., one per key.
fn sfz_kit(plugin: &TestPlugin, path: &Path, keys: &[i32]) {
    let path = path.to_str().expect("a UTF-8 test path");
    let pads: Vec<_> = keys
        .iter()
        .map(|&key| pad_data(key, CLAP_DRUMKIT_SOURCE_KIT, ""))
        .collect();
    let (ptr, count) = (pads.as_ptr(), pads.len() as u32);
    assert!(unsafe {
        (kit(plugin).set_kit)(plugin.ptr(), path.as_ptr(), path.len() as u32, ptr, count)
    });
}

/// Polls until the latest load is read, without a block processed.
fn wait(plugin: &TestPlugin) {
    let started = std::time::Instant::now();
    loop {
        let mut status: ClapSoundfontStatus = unsafe { std::mem::zeroed() };
        assert!(unsafe { (kit(plugin).status)(plugin.ptr(), &mut status) });
        if !status.loading {
            return;
        }
        assert!(started.elapsed().as_secs() < 20, "still loading");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// Waits for the sounds and has the engine take them.
fn ready(plugin: &TestPlugin) {
    wait(plugin);
    plugin.restart();
}

/// A kit whose first pad plays `samples`, which its first block takes: the bus stands as it
/// was activated.
fn loaded(samples: Vec<i16>) -> TestPlugin {
    let dir = folder(&[("a.wav", samples)]);
    let plugin = new();
    file(&plugin, 0, &dir.join("a.wav"));
    wait(&plugin);
    plugin
}

/// [`loaded`], and the bus at rest on whatever the test sets next.
fn playing(samples: Vec<i16>) -> TestPlugin {
    let plugin = loaded(samples);
    plugin.restart();
    plugin
}

/// A kit of the `.sfz` of `text` over `sounds`, on `keys`.
fn playing_sfz(text: &str, sounds: &[(&str, Vec<i16>)], keys: &[i32]) -> TestPlugin {
    let dir = folder(sounds);
    let path = dir.file("kit.sfz", text);
    let plugin = new();
    sfz_kit(&plugin, &path, keys);
    ready(&plugin);
    plugin
}

fn set_param(plugin: &TestPlugin, id: u32, value: f64) {
    // SAFETY: nothing processes this instance while it's written here.
    unsafe { Plugin::shared_of(plugin.ptr()).set_value(id, value) };
}

/// Leaves the bus out of `plugin`'s output.
fn voices_only(plugin: &TestPlugin) {
    // SAFETY: as above.
    unsafe { Plugin::audio_of(plugin.ptr()).voices_only = true };
}

fn envelope_id(pad: usize, slot: u32) -> u32 {
    ENVELOPE_BASE_ID + pad as u32 * ENVELOPE_SLOTS_PER_PAD + slot
}

/// `blocks` of 256 frames, `events` at (block, event's own frame): the left side.
fn render(plugin: &TestPlugin, events: &[(usize, TimedEvent)], blocks: usize) -> Vec<f32> {
    let mut out = Vec::with_capacity(blocks * 256);
    for block in 0..blocks {
        let here: Vec<TimedEvent> = events
            .iter()
            .filter(|e| e.0 == block)
            .map(|e| e.1)
            .collect();
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_events(None, &mut l, &mut r, &EventList::new(&here));
        out.extend_from_slice(&l);
    }
    out
}

fn peak(out: &[f32]) -> f32 {
    out.iter().fold(0.0, |a, s| a.max(s.abs()))
}

/// Sign changes of `signal`: twice the cycles in it.
fn crossings(signal: &[f32]) -> usize {
    signal
        .windows(2)
        .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
        .count()
}

/// Every `clap.note-name` entry, as `(key, name)`.
fn names(plugin: &TestPlugin) -> Vec<(i16, String)> {
    let ext = unsafe { plugin.extension::<ClapPluginNoteName>(CLAP_EXT_NOTE_NAME) }.unwrap();
    (0..unsafe { (ext.count)(plugin.ptr()) })
        .map(|index| {
            let mut out: ClapNoteName = unsafe { std::mem::zeroed() };
            assert!(unsafe { (ext.get)(plugin.ptr(), index, &mut out) });
            let name = unsafe { CStr::from_ptr(out.name.as_ptr()) };
            (out.key, name.to_string_lossy().into_owned())
        })
        .collect()
}

type PathGetter = unsafe extern "C" fn(*const ClapPlugin, u32, *mut u8, u32) -> u32;

fn read_path(plugin: &TestPlugin, get: PathGetter, pad: u32) -> Option<String> {
    let mut buf = vec![0u8; 4096];
    let n = unsafe { get(plugin.ptr(), pad, buf.as_mut_ptr(), buf.len() as u32) };
    (n > 0).then(|| String::from_utf8(buf[..n as usize].to_vec()).unwrap())
}

/// Pad `pad`'s key, source, file and what of it is missing.
fn pad_of(plugin: &TestPlugin, pad: u32) -> (i32, u32, Option<String>, Option<String>) {
    let ext = kit(plugin);
    let (key, source) = unsafe {
        (
            (ext.get_pad_key)(plugin.ptr(), pad),
            (ext.get_pad_source)(plugin.ptr(), pad),
        )
    };
    let path = read_path(plugin, ext.get_pad_path, pad);
    let missing = read_path(plugin, ext.get_unloaded_path, pad);
    (key, source, path, missing)
}

fn said(plugin: &TestPlugin) -> String {
    let mut buf = vec![0u8; 4096];
    let n = unsafe { (kit(plugin).describe)(plugin.ptr(), buf.as_mut_ptr(), 4096) };
    String::from_utf8_lossy(&buf[..n as usize]).into_owned()
}

fn kit_path(plugin: &TestPlugin) -> Option<String> {
    let said = said(plugin);
    let path = said.lines().find_map(|line| line.strip_prefix("p "))?;
    (!path.is_empty()).then(|| path.to_string())
}

const EMPTY: u32 = CLAP_DRUMKIT_SOURCE_EMPTY;
const KIT: u32 = CLAP_DRUMKIT_SOURCE_KIT;
const FILE: u32 = CLAP_DRUMKIT_SOURCE_FILE;

/// A pad of an `.sfz` plays its key's regions, a file pad its file; a file dropped on a kit's
/// pad takes over its key and plays at its own pitch there; with its last pad the `.sfz` goes.
#[test]
fn a_kit_plays_its_sfz_and_single_files_on_their_pads() {
    let dir = folder(&[("a.wav", tone(500.0, RATE)), ("own.wav", tone(200.0, RATE))]);
    let sfz = dir.file(
        "kit.sfz",
        "<region> sample=a.wav key=36 pitch_keycenter=24\n<region> sample=a.wav key=40\n",
    );
    let plugin = new();
    sfz_kit(&plugin, &sfz, &[36, 40]);
    file(&plugin, 2, &dir.join("own.wav"));
    ready(&plugin);
    let shown = |name: &str| Some(dir.join(name).display().to_string());
    assert_eq!(pad_of(&plugin, 0), (36, KIT, shown("a.wav"), None));
    assert_eq!(pad_of(&plugin, 2), (38, FILE, shown("own.wav"), None));
    assert_eq!(
        names(&plugin),
        [(36, "a".into()), (40, "a".into()), (38, "own".into())]
    );
    assert!(peak(&render(&plugin, &[(0, On(0, 40, 1.0))], 4)) > 0.1);

    file(&plugin, 0, &dir.join("own.wav"));
    ready(&plugin);
    assert_eq!(pad_of(&plugin, 0), (36, FILE, shown("own.wav"), None));
    assert_eq!(kit_path(&plugin), Some(sfz.display().to_string()));
    let out = render(&plugin, &[(0, On(0, 36, 1.0))], 40);
    // 200 Hz over 4096 frames: 17 cycles, not the region's octave up.
    assert!(
        (33..=35).contains(&crossings(&out[1024..5120])),
        "{}",
        crossings(&out[1024..5120])
    );

    set_pad(&plugin, 1, EMPTY, Path::new(""));
    ready(&plugin);
    assert_eq!(kit_path(&plugin), None);
    assert_eq!(pad_of(&plugin, 1), (40, EMPTY, None, None));
    assert_eq!(peak(&render(&plugin, &[(0, On(0, 40, 1.0))], 4)), 0.0);
}

/// A pad without a key gets one as it takes a sound: 36 + its index, else the next free key
/// above, else the nearest free one below. A key plays one pad.
#[test]
fn a_keyless_pad_gets_a_free_key() {
    let dir = folder(&[("a.wav", flat(0.5))]);
    let a = dir.join("a.wav");
    let plugin = new();
    let put = |pad: u32, key: i32| {
        let data = pad_data(key, FILE, a.to_str().unwrap());
        assert!(unsafe { (kit(&plugin).set_pad)(plugin.ptr(), pad, &data) });
        pad_of(&plugin, pad).0
    };
    assert_eq!(put(20, -1), 56);
    assert_eq!(put(3, -1), 39, "a keyed pad keeps its key");
    assert_eq!(put(3, 57), 57);
    assert_eq!(put(21, -1), 58, "57 is taken");
    assert_eq!(put(100, -1), 127, "136 is past the top");
    assert_eq!(put(101, -1), 126);
    assert_eq!(put(4, 56), 56);
    assert_eq!(pad_of(&plugin, 20).0, -1, "the key moved");
}

/// A hit is as loud as its file times the velocity, mono and stereo, from its first frame,
/// and lands on its own frame.
#[test]
fn a_hit_plays_its_file_at_the_velocitys_level() {
    let dir = folder(&[("mono.wav", flat(0.25))]);
    write_wav(&dir.join("stereo.wav"), 2, &vec![8192i16; 2 * RATE]);
    for name in ["mono.wav", "stereo.wav"] {
        let plugin = new();
        file(&plugin, 0, &dir.join(name));
        ready(&plugin);
        voices_only(&plugin);
        for velocity in [32.0f64, 64.0, 127.0] {
            plugin.reset();
            let out = render(&plugin, &[(0, On(100, KEY, velocity / 127.0))], 4);
            let want = 0.25 * (velocity / 127.0) as f32;
            assert_eq!(peak(&out[..100]), 0.0);
            for at in [100, 500] {
                assert!(
                    // Within 0.02 dB: the engine's stereo centre is not quite the mono one.
                    (out[at] - want).abs() < 2e-3 * want,
                    "{name} {velocity} at {at}: {}",
                    out[at]
                );
            }
        }
    }
}

/// Run plays a sound once to its end, loop and note-off ignored; Gate and Envelope loop it and
/// release on the note-off, a `one_shot` too; a release region starts in Run as well.
#[test]
fn each_mode_treats_loops_and_note_offs_its_own_way() {
    let sounds = [("a.wav", flat(0.25)[..4_800].to_vec())];
    for (opcodes, mode, looped, rings) in [
        ("loop_mode=loop_continuous", 0.0, false, true),
        ("loop_mode=loop_continuous", 1.0, true, false),
        ("loop_mode=loop_continuous", 2.0, true, false),
        ("loop_mode=one_shot", 0.0, false, true),
        ("loop_mode=one_shot", 1.0, false, false),
        ("loop_mode=one_shot", 2.0, false, false),
    ] {
        let text = format!("<region> sample=a.wav key=36 {opcodes}\n");
        let plugin = playing_sfz(&text, &sounds, &[36]);
        set_param(&plugin, MODE_BASE_ID, mode);
        voices_only(&plugin);
        // The key down past the file's 4800 frames, then up early in a second hit.
        let held = render(&plugin, &[(0, On(0, KEY, 1.0))], 40);
        assert_eq!(peak(&held[8_000..]) > 0.1, looped, "{opcodes} mode {mode}");
        plugin.reset();
        let off = render(&plugin, &[(0, On(0, KEY, 1.0)), (2, Off(0, KEY))], 16);
        assert_eq!(
            peak(&off[1_024..2_048]) > 0.1,
            rings,
            "{opcodes} mode {mode}"
        );
    }
    let text = "<region> sample=a.wav key=36 volume=-60\n\
                <region> sample=a.wav key=36 trigger=release\n";
    let plugin = playing_sfz(text, &sounds, &[36]);
    voices_only(&plugin);
    let out = render(&plugin, &[(0, On(0, KEY, 1.0)), (4, Off(0, KEY))], 8);
    assert!(peak(&out[..1_024]) < 0.01);
    assert!(peak(&out[1_024..]) > 0.1, "the release region in Run");
}

/// Gate fades over 3 ms; Envelope shapes the hit with the pad's knobs; the velocity layers of
/// an `.sfz` and its starting key switch choose what plays.
#[test]
fn the_pads_knobs_and_the_files_layers_shape_the_hit() {
    let plugin = playing(flat(0.5));
    voices_only(&plugin);
    set_param(&plugin, MODE_BASE_ID, 1.0);
    let out = render(&plugin, &[(0, On(0, KEY, 1.0)), (4, Off(0, KEY))], 8);
    let largest = out[512..].windows(2).map(|w| (w[1] - w[0]).abs());
    assert!(largest.fold(0.0, f32::max) < 0.5 / 120.0, "no click");
    assert!(peak(&out[1_024 + 150..]) == 0.0, "silent 3 ms after");

    plugin.reset();
    set_param(&plugin, MODE_BASE_ID, 2.0);
    set_param(&plugin, envelope_id(0, ENV_ATTACK), 20.0);
    set_param(&plugin, envelope_id(0, ENV_DECAY), 10.0);
    set_param(&plugin, envelope_id(0, ENV_SUSTAIN), 0.0);
    let out = render(&plugin, &[(0, On(0, KEY, 1.0))], 16);
    assert!(out[48] < 0.1 && peak(&out[900..1_000]) > 0.3 && peak(&out[3_000..]) == 0.0);

    let text = "<region> sample=a.wav key=36 hivel=63 volume=-12\n\
                <region> sample=a.wav key=36 lovel=64\n\
                <region> sample=a.wav key=36 sw_lokey=24 sw_hikey=25 sw_last=25 sw_default=24\n";
    let plugin = playing_sfz(text, &[("a.wav", flat(0.25))], &[36]);
    voices_only(&plugin);
    for (velocity, gain) in [(32.0f32, 0.251_189), (100.0, 1.0)] {
        plugin.reset();
        let out = render(&plugin, &[(0, On(0, KEY, f64::from(velocity) / 127.0))], 2);
        let squared = (velocity / 127.0).powi(2);
        let want = 0.25 * gain * squared;
        assert!(
            (out[300] - want).abs() < 2e-4,
            "{velocity}: {} {want}",
            out[300]
        );
    }
}

/// A roll of hats never steals a long crash, a pad sounds eight hits at most, and a choke
/// group fades the other pads over 6 ms.
#[test]
fn hits_are_limited_per_pad_and_choked_per_group() {
    let dir = folder(&[("crash.wav", flat(0.25)), ("hat.wav", flat(0.01))]);
    let plugin = new();
    file(&plugin, 0, &dir.join("crash.wav"));
    file(&plugin, 1, &dir.join("hat.wav"));
    ready(&plugin);
    voices_only(&plugin);
    // 32nds at 200 BPM: every 1800 frames, 7 blocks here.
    let mut events = vec![(0, On(0, KEY, 1.0))];
    events.extend((1..24).map(|i| (7 * i, On(0, KEY + 1, 1.0))));
    let out = render(&plugin, &events, 170);
    let at = 165 * 256;
    assert!((out[at] - (0.25 + 8.0 * 0.01)).abs() < 1e-3, "{}", out[at]);

    set_param(&plugin, SLOT_CHOKE_GROUP, 1.0);
    set_param(&plugin, SLOTS_PER_PAD + SLOT_CHOKE_GROUP, 1.0);
    plugin.reset();
    let out = render(
        &plugin,
        &[(0, On(0, KEY, 1.0)), (4, On(0, KEY + 1, 1.0))],
        8,
    );
    assert!(out[1_024 + 20] > 0.05, "fading, not cut");
    assert!(
        (out[1_024 + 400] - 0.01).abs() < 1e-4,
        "gone: {}",
        out[1_024 + 400]
    );
}

/// An empty pad, a lost sound and a velocity no layer covers are hits too.
#[test]
fn a_hit_chokes_its_group_even_where_it_plays_nothing() {
    let text = "<region> sample=a.wav key=60\n<region> sample=a.wav key=61 lovel=100\n\
                <region> sample=gone.wav key=62";
    let plugin = playing_sfz(text, &[("a.wav", flat(0.25))], &[60, 61, 62]);
    let empty = pad_data(63, CLAP_DRUMKIT_SOURCE_EMPTY, "");
    assert!(unsafe { (kit(&plugin).set_pad)(plugin.ptr(), 3, &empty) });
    ready(&plugin);
    voices_only(&plugin);
    for pad in 0..4 {
        set_param(&plugin, pad * SLOTS_PER_PAD + SLOT_CHOKE_GROUP, 1.0);
    }
    for key in [61, 62, 63] {
        plugin.reset();
        let out = render(&plugin, &[(0, On(0, 60, 1.0)), (4, On(0, key, 0.5))], 8);
        assert!(out[1_023] > 0.1 && out[1_024 + 400] == 0.0, "{key}");
    }
}

/// A host's choke fades its pad and reports the note's end.
#[test]
fn a_hosts_choke_ends_the_pads_note() {
    let plugin = playing(flat(0.5));
    voices_only(&plugin);
    let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    plugin.process_events(None, &mut l, &mut r, &EventList::new(&[On(0, KEY, 1.0)]));
    let choke = EventList::new(&[Choke(0, KEY), Choke(1, KEY + 1)]);
    assert_eq!(plugin.note_ends(&mut l, &mut r, &choke), [(KEY, -1)]);
    plugin.process_events(None, &mut l, &mut r, &EventList::new(&[]));
    assert_eq!(peak(&l), 0.0);
}

/// Tune takes whole semitones from the next hit; a note's own tuning and pan reach it.
#[test]
fn tune_and_a_notes_expressions_move_the_hit() {
    let plugin = playing(tone(375.0, RATE));
    let count = |events: &[(usize, TimedEvent)]| {
        plugin.reset();
        crossings(&render(&plugin, events, 24)[1_024..]) as f32
    };
    let plain = count(&[(0, On(0, KEY, 1.0))]);
    let octave = CLAP_NOTE_EXPRESSION_TUNING;
    let bent = count(&[(0, On(0, KEY, 1.0)), (0, Expression(0, KEY, octave, 12.0))]);
    set_param(&plugin, SLOT_TUNE_SEMITONES, 12.0);
    let tuned = count(&[(0, On(0, KEY, 1.0))]);
    for up in [bent, tuned] {
        assert!((up / plain - 2.0).abs() < 0.05, "{up} against {plain}");
    }
    let pan = CLAP_NOTE_EXPRESSION_PAN;
    let events = [(0, On(0, KEY, 1.0)), (0, Expression(0, KEY, pan, 1.0))];
    plugin.reset();
    assert!(
        peak(&render(&plugin, &events, 8)[1_024..]) < 1e-3,
        "hard right"
    );
}

/// CC 121 puts a controller back where the kit's file starts it, and a reset does too.
#[test]
fn a_kits_controllers_start_where_its_file_says() {
    let text = "<control> set_cc4=127\n<global> key=36\n\
                <region> sample=a.wav locc4=64 amp_veltrack=0\n\
                <region> sample=b.wav hicc4=63 amp_veltrack=0\n";
    let dir = folder(&[
        ("a.wav", flat(0.25)),
        ("b.wav", flat(0.5)),
        ("own.wav", flat(0.125)),
    ]);
    let plugin = new();
    sfz_kit(&plugin, &dir.file("kit.sfz", text), &[36]);
    ready(&plugin);
    voices_only(&plugin);
    let level = |events: &[(usize, TimedEvent)]| render(&plugin, events, 2)[300];
    let near = |got: f32, want: f32| assert!((got - want).abs() < 1e-3, "{got} {want}");
    let hit = (0, On(0, KEY, 1.0));
    near(level(&[hit]), 0.25);
    plugin.reset();
    near(level(&[(0, Midi(0, 0xB0, 4, 0)), hit]), 0.5);
    render(&plugin, &[(0, Midi(0, 0xB0, 120, 0))], 4);
    near(level(&[(0, Midi(0, 0xB0, 121, 0)), hit]), 0.25);

    // A pad change keeps a controller MIDI moved: the pedal half down.
    render(&plugin, &[(0, Midi(0, 0xB0, 4, 60))], 1);
    render(&plugin, &[(0, Midi(0, 0xB0, 120, 0))], 4);
    file(&plugin, 1, &dir.join("own.wav"));
    wait(&plugin);
    render(&plugin, &[], 2);
    near(level(&[hit]), 0.5);

    // A single file ignores the pedals: in Gate its note-off releases it under a held one.
    set_param(&plugin, MODE_BASE_ID + 1, 1.0);
    plugin.reset();
    let events = [
        (0, Midi(0, 0xB0, 64, 127)),
        (0, On(0, KEY + 1, 1.0)),
        (2, Off(0, KEY + 1)),
    ];
    assert_eq!(peak(&render(&plugin, &events, 8)[1_024..]), 0.0);
}

/// A state names the kit and its pads: keys, names and files that are gone are known at once,
/// the reference kept. A lost `.sfz` silences its pads only.
#[test]
fn a_state_brings_the_kit_back_and_keeps_what_is_missing() {
    let dir = folder(&[("a.wav", flat(0.25)), ("own.wav", flat(0.25))]);
    let sfz = dir.file(
        "kit.sfz",
        "<region> sample=a.wav key=36\n<region> sample=gone.wav key=38\n",
    );
    let sfz_needs = sfz::needs(&sfz, None, audio_decode::AUDIO_EXTENSIONS).unwrap();
    let plugin = new();
    sfz_kit(&plugin, &sfz, &[36, 38]);
    file(&plugin, 2, &dir.join("own.wav"));
    let name = "Boom";
    let named =
        unsafe { (kit(&plugin).set_pad_name)(plugin.ptr(), 0, name.as_ptr(), name.len() as u32) };
    assert!(named);
    set_param(&plugin, SLOTS_PER_PAD + SLOT_VOLUME_DB, -9.0);
    ready(&plugin);
    let state = plugin.save().expect("state");

    let again = new();
    assert!(again.load(&state));
    let gone = dir.join("gone.wav").display().to_string();
    assert_eq!(pad_of(&again, 1).3, Some(gone));
    assert_eq!(
        names(&again),
        [(36, "Boom".into()), (38, "gone".into()), (39, "own".into())]
    );
    ready(&again);
    assert_eq!(again.get_value(SLOTS_PER_PAD + SLOT_VOLUME_DB), Some(-9.0));
    assert_eq!(again.save(), Some(state.clone()));
    // The same kit again loads nothing once nothing is missing.
    let whole = playing(flat(0.5));
    let same = whole.save().expect("state");
    assert!(whole.load(&same));
    let shared = unsafe { Plugin::shared_of(whole.ptr()) };
    assert!(!shared.loader.loading() && !shared.loader.has_offer());
    assert!(peak(&render(&again, &[(0, On(0, 36, 1.0))], 4)) > 0.1);

    let moved = dir.join("moved.sfz");
    std::fs::rename(&sfz, &moved).unwrap();
    let lost = new();
    assert!(lost.load(&state));
    let at = Some(sfz.display().to_string());
    assert_eq!(pad_of(&lost, 0), (36, KIT, None, at.clone()));
    assert_eq!(pad_of(&lost, 1).3, at);
    // What a lost `.sfz` is looked for by comes from the state, and it moves with its pads.
    let print = sfz_needs.fingerprint;
    assert!(
        said(&lost).contains(&format!("i {print} ")),
        "{}",
        said(&lost)
    );
    ready(&lost);
    assert_eq!(peak(&render(&lost, &[(0, On(0, 36, 1.0))], 4)), 0.0);
    lost.reset();
    assert!(peak(&render(&lost, &[(0, On(0, 39, 1.0))], 4)) > 0.1);
    assert_eq!(lost.save(), Some(state.clone()));
    let path = moved.to_str().unwrap();
    assert!(unsafe { (kit(&lost).set_kit_path)(lost.ptr(), path.as_ptr(), path.len() as u32) });
    ready(&lost);
    assert_eq!(pad_of(&lost, 0).3, None);
    assert!(peak(&render(&lost, &[(0, On(0, 36, 1.0))], 4)) > 0.1);

    // Another version or a blob cut short is refused and changes nothing.
    let mut old = state.clone();
    old[4..8].copy_from_slice(&8u32.to_le_bytes());
    for bad in [&old[..], &state[..state.len() - 3]] {
        assert!(!plugin.load(bad));
        assert_eq!(plugin.save(), Some(state.clone()));
    }
}

/// A sound that cannot be decoded is known after the load, and leaves the pad silent.
#[test]
fn a_file_that_cannot_be_decoded_is_named_after_the_load() {
    let dir = TestDir::new("drumkit");
    let bad = dir.file("bad.wav", "not a sound");
    let plugin = new();
    file(&plugin, 0, &bad);
    ready(&plugin);
    assert_eq!(pad_of(&plugin, 0).3, Some(bad.display().to_string()));
    assert_eq!(peak(&render(&plugin, &[(0, On(0, KEY, 1.0))], 4)), 0.0);
}

/// A new kit fades the old one out and is taken in `process` without an allocation or a free.
#[test]
fn a_pad_change_while_sounding_swaps_without_allocating() {
    let dir = folder(&[("a.wav", flat(0.5)), ("b.wav", flat(0.25))]);
    let plugin = new();
    file(&plugin, 0, &dir.join("a.wav"));
    ready(&plugin);
    voices_only(&plugin);
    set_param(&plugin, WARMTH_PARAM_ID, 50.0);
    render(&plugin, &[(0, On(0, KEY, 1.0))], 2);
    file(&plugin, 0, &dir.join("b.wav"));
    wait(&plugin);
    let (mut l, mut r) = (vec![0.0f32; 512], vec![0.0f32; 512]);
    let none = EventList::new(&[]);
    let hit = EventList::new(&[On(0, KEY, 1.0)]);
    let counts = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = counts();
    for _ in 0..3 {
        plugin.process_events(None, &mut l, &mut r, &none);
    }
    plugin.process_events(None, &mut l, &mut r, &hit);
    plugin.reset();
    assert_eq!(counts(), before);
    assert!(peak(&l) > 0.1, "the new kit plays");
}

/// The first block with events doesn't allocate.
#[test]
fn the_first_block_with_events_does_not_allocate() {
    let plugin = playing(flat(0.5));
    let (mut l, mut r) = (vec![0.0; 256], vec![0.0; 256]);
    let events = EventList::new(&[On(0, KEY, 1.0), On(3, KEY + 1, 1.0), Choke(9, KEY)]);
    let before = alloc_counter::thread_alloc_count();
    plugin.process_events(None, &mut l, &mut r, &events);
    assert_eq!(alloc_counter::thread_alloc_count(), before);
}

fn noise() -> Vec<i16> {
    let mut seed = 0x1234_5678u32;
    (0..RATE)
        .map(|_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 17) as i16
        })
        .collect()
}

/// Events in the middle of a block render bit for bit as that block split at their frames.
#[test]
fn mid_block_events_match_a_block_split_at_their_frames() {
    let new = || playing(noise());
    let attack = envelope_id(0, ENV_ATTACK);
    let release = envelope_id(0, ENV_RELEASE);
    let mode = MODE_BASE_ID;
    for events in [
        &[On(70, KEY, 0.5), Param(190, SLOT_VOLUME_DB, -6.0)][..],
        &[
            On(30, KEY, 0.8),
            Param(60, attack, 40.0),
            On(110, KEY, 0.6),
            Param(120, release, 2.0),
            Off(130, KEY),
            Param(150, mode, 0.0),
            On(170, KEY, 0.7),
            Param(180, mode, 1.0),
            Off(190, KEY),
            On(200, KEY, 0.9),
            Param(220, TRANSIENTS_PARAM_ID, 90.0),
            Off(240, KEY),
        ],
    ] {
        let (whole, split) = whole_and_split(new, &[Param(0, mode, 2.0), On(0, KEY, 0.8)], events);
        assert_eq!(whole, split);
    }
}

/// FNV-1a over the bits of every sample.
fn hash_bits(samples: &[f32]) -> u64 {
    samples.iter().fold(0xcbf2_9ce4_8422_2325u64, |h, s| {
        (h ^ u64::from(s.to_bits())).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// Hits, releases, a choke, expressions, controllers, a key with no pad and parameter
/// changes (the bus's too) at mixed frames, several on one frame, over three blocks render
/// to exactly these bits: the event walk moved no event to another frame or order.
#[test]
fn a_dense_block_of_notes_and_parameter_changes_renders_as_pinned() {
    let plugin = loaded(noise());
    // A block before the events, so Glue glides from where it stands.
    plugin.process(None, &mut [0.0; 256], &mut [0.0; 256], &[]);
    plugin.on_main_thread();
    let blocks = [
        vec![
            Param(0, SLOT_VOLUME_DB, -3.0),
            Param(0, TRANSIENTS_PARAM_ID, 70.0),
            On(0, KEY, 0.9),
            On(0, KEY + 1, 0.5),
            Midi(0, 0xB0, 1, 90),
            Param(17, SLOT_PAN, 0.2),
            On(17, KEY, 0.4),
            Expression(30, KEY, CLAP_NOTE_EXPRESSION_TUNING, 7.0),
            Param(40, GLUE_PARAM_ID, 30.0),
            Param(40, WARMTH_PARAM_ID, 20.0),
            Midi(50, 0xE0, 0, 100),
            On(60, 20, 1.0),
            Param(100, MODE_BASE_ID, 2.0),
            Off(100, KEY),
            On(100, KEY, 0.7),
            Param(150, TRANSIENTS_PARAM_ID, 30.0),
            Param(150, TOTAL_PARAM_COUNT, 1.0),
            Expression(200, KEY, CLAP_NOTE_EXPRESSION_PAN, 0.8),
            Off(255, KEY),
        ],
        vec![
            On(3, KEY, 1.0),
            Param(3, envelope_id(0, ENV_RELEASE), 40.0),
            Param(130, TRANSIENTS_PARAM_ID, 55.0),
            Choke(131, KEY),
            On(131, KEY, 0.3),
        ],
        vec![Param(0, MODE_BASE_ID, 0.0), Off(120, KEY), Choke(200, -1)],
    ];
    let mut out = Vec::new();
    for events in &blocks {
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_events(None, &mut l, &mut r, &EventList::new(events));
        out.extend(l.into_iter().chain(r));
    }
    assert!(peak(&out) > 0.001, "the blocks sound");
    assert_eq!(hash_bits(&out), 0x3df2_d999_9330_ff20);
}

// The bus

/// A 70 Hz decaying kick.
fn kick() -> Vec<i16> {
    (0..14_400)
        .map(|i| {
            let t = i as f32 / RATE as f32;
            let s = (std::f32::consts::TAU * 70.0 * t).sin() * (-t / 0.08).exp();
            (s * 0.9 * i16::MAX as f32) as i16
        })
        .collect()
}

/// `plugin` over `blocks`, pad 1 hit on frame 30 of every 47th (about 250 ms apart): both
/// channels.
fn render_hits(plugin: &TestPlugin, blocks: usize) -> (Vec<f32>, Vec<f32>) {
    let (mut left, mut right) = (Vec::new(), Vec::new());
    for block in 0..blocks {
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        let events: &[_] = if block % 47 == 0 {
            &[On(30, KEY, 0.9)]
        } else {
            &[]
        };
        plugin.process_timed(None, &mut l, &mut r, events);
        left.extend_from_slice(&l);
        right.extend_from_slice(&r);
    }
    (left, right)
}

fn rms_db(x: &[f32]) -> f64 {
    let e: f64 = x.iter().map(|s| f64::from(*s).powi(2)).sum();
    10.0 * (e / x.len() as f64).log10()
}

/// What the host does for Export: the offline mode, then the restart that applies it.
fn go_offline(plugin: &TestPlugin) {
    let render = unsafe { plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }.unwrap();
    assert!(unsafe { (render.set)(plugin.ptr(), CLAP_RENDER_OFFLINE) });
    plugin.restart();
}

/// The kick with the whole bus on: Glue, Transients off-centre and Warmth at `warmth`.
fn bus_hits(warmth: f64, offline: bool) -> Vec<f32> {
    let plugin = playing(kick());
    if offline {
        go_offline(&plugin);
    }
    set_param(&plugin, WARMTH_PARAM_ID, warmth);
    set_param(&plugin, GLUE_PARAM_ID, 50.0);
    set_param(&plugin, TRANSIENTS_PARAM_ID, 70.0);
    let (l, r) = render_hits(&plugin, 300);
    l.into_iter().zip(r).flat_map(|(l, r)| [l, r]).collect()
}

/// A hit on the block's first frame at full velocity, every 47th block, the whole bus on.
#[test]
fn the_playback_bus_renders_as_pinned() {
    let plugin = loaded(kick());
    set_param(&plugin, WARMTH_PARAM_ID, 100.0);
    set_param(&plugin, GLUE_PARAM_ID, 50.0);
    set_param(&plugin, TRANSIENTS_PARAM_ID, 70.0);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let mut out = Vec::new();
    for block in 0..300 {
        let keys: &[i16] = if block % 47 == 0 { &[KEY] } else { &[] };
        plugin.process(None, &mut l, &mut r, keys);
        plugin.on_main_thread();
        out.extend(l.iter().zip(&r).flat_map(|(l, r)| [*l, *r]));
    }
    // Per system: the platform's C maths library rounds the last bit differently.
    let pinned = if cfg!(windows) {
        0x742b_257e_b509_6f6f
    } else {
        0x1740_f15e_27c4_b1c9
    };
    assert_eq!(hash_bits(&out), pinned);
}

/// Offline, Warmth's oversampler delays the whole bus (bypass included) by exactly the latency
/// `clap.latency` adds to the lookahead; with Warmth on the two renders line up at it.
#[test]
fn offline_renders_the_bus_at_the_reported_latency() {
    let extra = warmth::OVERSAMPLED_LATENCY as usize;
    let (playback, offline) = (bus_hits(0.0, false), bus_hits(0.0, true));
    assert!(peak(&playback) > 0.1, "a hit was heard");
    assert_eq!(offline[2 * extra..], playback[..playback.len() - 2 * extra]);
    let (playback, offline) = (bus_hits(100.0, false), bus_hits(100.0, true));
    let error_at = |lag: usize| -> f64 {
        (0..playback.len() / 2 - 64)
            .map(|i| f64::from(offline[2 * (i + lag)] - playback[2 * i]).powi(2))
            .sum()
    };
    let best = (0..64usize).min_by(|&a, &b| error_at(a).total_cmp(&error_at(b)));
    assert_eq!(best, Some(extra));
}

/// The oversampled Warmth neither allocates nor frees in `process`.
#[test]
fn offline_process_neither_allocates_nor_frees() {
    let plugin = playing(kick());
    go_offline(&plugin);
    set_param(&plugin, WARMTH_PARAM_ID, 100.0);
    render_hits(&plugin, 60);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    for block in 0..100 {
        let keys: &[i16] = if block % 7 == 0 { &[KEY] } else { &[] };
        plugin.process(None, &mut l, &mut r, keys);
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
}

/// The latency is the Transients lookahead, 1.5 ms; a render-mode change while active asks
/// the host to restart, which reports Warmth's on top.
#[test]
fn the_latency_is_the_lookahead_and_offline_the_oversampler_too() {
    let plugin = new();
    let render = unsafe { plugin.extension::<ClapPluginRender>(CLAP_EXT_RENDER) }.unwrap();
    assert_eq!(plugin.latency(), Some(LATE as u32));
    assert!(unsafe { (render.set)(plugin.ptr(), CLAP_RENDER_OFFLINE) });
    assert_eq!(plugin.restart_requests(), 1);
    plugin.restart();
    let both = LATE as u32 + warmth::OVERSAMPLED_LATENCY;
    assert_eq!(plugin.latency(), Some(both));
}

/// A steady tone at full Warmth: the offline render's aliasing sits at least 10 dB under the
/// playback one's.
#[test]
fn offline_warmth_aliases_at_least_10_db_less_than_playback() {
    const N: usize = 2048;
    for k0 in [227usize, 331, 479, 613] {
        // Bins of 2048 at 48 kHz: 5.3, 7.7, 11.2 and 14.4 kHz.
        let samples: Vec<i16> = (0..8 * N)
            .map(|i| {
                let ph = std::f64::consts::TAU * ((k0 * i) % N) as f64 / N as f64;
                (ph.sin() * 0.9 * i16::MAX as f64) as i16
            })
            .collect();
        let alias = |offline: bool| -> f64 {
            let plugin = playing(samples.clone());
            if offline {
                go_offline(&plugin);
            }
            set_param(&plugin, WARMTH_PARAM_ID, 100.0);
            let x = render(&plugin, &[(0, On(0, KEY, 1.0))], 40);
            // Past the hit's start and the level follower's first moves, N whole periods.
            let seg = &x[3 * N..4 * N];
            let mut total = 0.0;
            for h in (1..=60usize).filter(|h| h * k0 > N / 2) {
                let m = (h * k0) % N;
                let k = if m > N / 2 { N - m } else { m };
                let (mut re, mut im) = (0.0f64, 0.0f64);
                for (i, &v) in seg.iter().enumerate() {
                    let a = -std::f64::consts::TAU * ((k * i) % N) as f64 / N as f64;
                    re += f64::from(v) * a.cos();
                    im += f64::from(v) * a.sin();
                }
                total += re * re + im * im;
            }
            10.0 * (total + 1e-30).log10()
        };
        let (a, b) = (alias(false), alias(true));
        assert!(a - b >= 10.0, "bin {k0}: playback {a} dB vs 2x {b} dB");
    }
}

/// Warmth colours the kit without turning it up: Warmth 0 against 100 matches in level within
/// 1 dB once its level follower has settled.
#[test]
fn warmth_changes_the_tone_but_not_the_level() {
    let render = |warmth: f64| {
        let plugin = playing(kick());
        set_param(&plugin, WARMTH_PARAM_ID, warmth);
        render_hits(&plugin, 750).0
    };
    let (dry, warm) = (render(0.0), render(100.0));
    let settled = dry.len() / 2;
    let delta = rms_db(&warm[settled..]) - rms_db(&dry[settled..]);
    assert!(
        delta.abs() < 1.0,
        "Warmth 100 moved the level {delta:+.2} dB"
    );
    assert!(dry != warm, "Warmth 100 changed nothing");
}

#[test]
fn a_glue_move_glides_and_a_glue_at_zero_costs_nothing() {
    let plugin = playing(flat(0.01));
    let glue_is_idle = || unsafe { Plugin::audio_of(plugin.ptr()).glue.value() == 0.0 };
    let at_rest = render(&plugin, &[(0, On(0, KEY, 1.0))], 20);
    let level = *at_rest.last().unwrap();
    assert!(
        level > 0.0 && glue_is_idle(),
        "Glue at 0 leaves the compressor out"
    );
    let step = |out: &[f32]| {
        let steps = out.windows(2).map(|w| (w[1] - w[0]).abs());
        steps.fold(0.0, f32::max)
    };
    set_param(&plugin, GLUE_PARAM_ID, 100.0);
    let up = render(&plugin, &[], 60);
    // One-pole at 10 ms: the first step is 1/480 of the 0.41 jump; a jump is 0.41.
    assert!(step(&up) < 0.005 * level, "largest step {}", step(&up));
    assert!(*up.last().unwrap() > 1.4 * level, "Glue reached its gain");
    set_param(&plugin, GLUE_PARAM_ID, 0.0);
    let down = render(&plugin, &[], 80);
    assert!(step(&down) < 0.005 * level);
    assert!(
        glue_is_idle(),
        "the compressor stops once Glue has faded out"
    );
    assert!((*down.last().unwrap() - level).abs() < 1e-4 * level);
}

/// At 50 % (the default) the bus changes no level: the kit's output is its voices through the
/// LR4 split-and-sum at 150 Hz (an all-pass) delayed by the latency. Elsewhere it is them
/// through a `DrumPunch` at a fifth of the knob's travel, each change on its own frame.
#[test]
fn transients_hand_the_punch_a_fifth_of_the_travel() {
    let blocks = 100;
    let voices = playing(kick());
    voices_only(&voices);
    let (voice, _) = render_hits(&voices, blocks);
    let (out, _) = render_hits(&playing(kick()), blocks);
    let mut xo = crossover::Lr4Crossover::new(150.0, RATE as f32);
    let allpassed: Vec<f32> = voice
        .iter()
        .map(|v| {
            let (lo, hi) = xo.split(*v);
            lo + hi
        })
        .collect();
    let apart = out[LATE..].iter().zip(&allpassed);
    assert!(apart.map(|(a, b)| (a - b).abs()).fold(0.0, f32::max) < 1e-5);
    assert!(out[..LATE].iter().all(|&s| s == 0.0));

    for (stored, amount) in [(0.0, 0.4), (25.0, 0.45), (50.0, 0.5), (100.0, 0.6)] {
        assert!((punch_amount(stored) - amount).abs() < 1e-6, "{stored}");
        let plugin = playing(kick());
        set_param(&plugin, TRANSIENTS_PARAM_ID, f64::from(stored));
        let (out, _) = render_hits(&plugin, blocks);
        let mut punch = transient_core::DrumPunch::new(RATE as f32);
        punch.set_amount(punch_amount(stored));
        let (mut l, mut r) = (voice.clone(), voice.clone());
        for (l, r) in l.chunks_mut(256).zip(r.chunks_mut(256)) {
            punch.process_stereo(l, r);
        }
        assert_eq!(out, l, "{stored}");
    }
    let (whole, split) = whole_and_split(
        || playing(kick()),
        &[On(0, KEY, 0.8), Param(0, TRANSIENTS_PARAM_ID, 100.0)],
        &[
            Param(40, TRANSIENTS_PARAM_ID, 0.0),
            On(70, KEY, 0.5),
            Param(190, TRANSIENTS_PARAM_ID, 80.0),
        ],
    );
    assert_eq!(whole, split);
}

/// `reset` returns the bus to its start-up state: after it, hits render as on a fresh kit.
#[test]
fn reset_returns_the_bus_to_its_start_up_state() {
    let kit = || {
        let plugin = playing(kick());
        set_param(&plugin, TRANSIENTS_PARAM_ID, 90.0);
        plugin
    };
    let used = kit();
    render_hits(&used, 60);
    used.reset();
    assert_eq!(render_hits(&used, 60), render_hits(&kit(), 60));
}

/// The Mode reads and writes its names, and any value lands on a mode.
#[test]
fn mode_values_and_names() {
    let id = MODE_BASE_ID + 4;
    for (value, name) in [(0.0, "Run"), (1.0, "Gate"), (2.0, "Envelope")] {
        assert_eq!(Shared::value_to_text(id, value).as_deref(), Some(name));
        assert_eq!(Shared::text_to_value(id, name), Some(value));
    }
    assert_eq!(
        Shared::text_to_value(id, "2"),
        None,
        "a bare number is no mode"
    );
    let plugin = new();
    for (value, want) in [
        (-3.0, 0.0),
        (0.4, 0.0),
        (1.6, 2.0),
        (9.0, 2.0),
        (f64::NAN, 0.0),
    ] {
        set_param(&plugin, id, value);
        assert_eq!(plugin.get_value(id), Some(want), "{value}");
    }
}

#[test]
fn a_pad_named_from_a_project_sample_shows_no_hash() {
    let named = |path| sample_display_name(path);
    assert_eq!(named("/song/samples/kick-1a2b3c4d.wav"), "kick");
    assert_eq!(named("/kits/my-song.wav"), "my-song");
}

/// The `.clap` lists both instruments, the Groovebox being the Drum Kit under another id: the
/// same params, and a state saved from one loads into the other and saves back byte for byte.
#[test]
fn the_groovebox_is_the_drum_kit_with_another_id() {
    unsafe {
        let factory =
            (clap_entry.get_factory)(c"clap.plugin-factory".as_ptr()) as *const ClapPluginFactory;
        let f = &*factory;
        assert_eq!((f.get_plugin_count)(factory), 2);
        let id = |i| CStr::from_ptr((*(f.get_plugin_descriptor)(factory, i)).id);
        assert_eq!((id(0), id(1)), (PLUGIN_ID, GROOVEBOX_ID));
        assert!((f.get_plugin_descriptor)(factory, 2).is_null());
    }
    let drum_kit = new();
    let groovebox = TestPlugin::new(&clap_entry, GROOVEBOX_ID);
    assert_eq!(drum_kit.params(), groovebox.params());
    drum_kit.flush_values(&[(GLUE_PARAM_ID, 0.7), (SLOT_PAN, -0.5)]);
    let state = drum_kit.save().expect("state");
    assert!(groovebox.load(&state));
    assert_eq!(groovebox.save().expect("state"), state);
}
