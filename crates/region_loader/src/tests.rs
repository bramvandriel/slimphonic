use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};

use region_engine::{Event, Region, SoundData};
use test_tmp::TestDir;

use crate::{AudioSide, Description, Loader, Request};

/// 4800 frames of one 16-bit value: `level` of full scale.
fn sound(dir: &TestDir, name: &str, level: f64) -> PathBuf {
    let samples = vec![(level * 32_768.0) as i32; 4_800];
    let tags = wav_writer::WavTags::default();
    let path = dir.join(name);
    wav_writer::write_wav_pcm(&path, 1, 48_000, 16, &samples, &tags).expect("write the sound");
    path
}

/// The files' regions, the last ones, each on a key of its own from 62 on.
fn on_keys_from_62(files: usize) -> impl FnOnce(&mut Vec<Region>) {
    move |regions| {
        let first = regions.len() - files;
        for (key, region) in (62..).zip(&mut regions[first..]) {
            region.keys = key..=key;
        }
    }
}

fn start(loader: &Arc<Loader>, sfz: Option<&Path>, files: &[PathBuf]) {
    let request = Request {
        instrument: sfz.map(|path| (path.to_path_buf(), 0)),
        files: files.to_vec(),
        ..Request::default()
    };
    let edit = on_keys_from_62(files.len());
    // SAFETY: there is no host.
    unsafe {
        loader.start(
            request,
            |_| {},
            move |regions, _| edit(regions),
            std::ptr::null(),
        )
    };
}

fn wait(loader: &Loader) {
    let started = std::time::Instant::now();
    while loader.loading() {
        assert!(started.elapsed().as_secs() < 20, "still loading");
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
}

/// One block of the audio thread: takes what is offered, then renders.
fn block(side: &mut AudioSide, loader: &Loader, left: &mut [f32]) {
    if let Some(swap) = side.swap_in(loader) {
        side.adopt(loader, swap);
    }
    let mut right = [0.0; 512];
    side.render(left, &mut right[..left.len()]);
}

/// Loads and takes in, and what was found.
fn load(
    loader: &Arc<Loader>,
    side: &mut AudioSide,
    sfz: Option<&Path>,
    files: &[PathBuf],
) -> Result<Description, String> {
    start(loader, sfz, files);
    wait(loader);
    side.send(Event::AllSoundOff);
    block(side, loader, &mut [0.0; 512]);
    block(side, loader, &mut [0.0; 512]);
    loader.take_found().expect("a report")
}

/// The level of a note on `key` after `frames`.
fn heard(side: &mut AudioSide, key: u8, velocity: f32, frames: usize) -> f32 {
    side.reset();
    let id = -1;
    side.send(Event::NoteOn { key, velocity, id });
    let (mut left, mut right) = (vec![0.0; frames], vec![0.0; frames]);
    side.render(&mut left, &mut right);
    left[frames - 1]
}

fn audio_side() -> AudioSide {
    let mut side = AudioSide::default();
    side.set_sample_rate(48_000.0);
    side
}

#[test]
fn an_instrument_and_several_files_play_in_one_engine() {
    let dir = TestDir::new("region-loader");
    sound(&dir, "a.wav", 0.25);
    let sfz = dir.file("test.sfz", "<region> sample=a.wav key=60");
    let files = [sound(&dir, "b.wav", 0.5), sound(&dir, "c.wav", 0.125)];
    let (loader, mut side) = (Arc::new(Loader::default()), audio_side());
    let found = load(&loader, &mut side, Some(&sfz), &files).expect("loads");
    assert_eq!(found.name, "test");
    assert!(found.missing.is_empty());
    assert_eq!(found.keys, 1 << 60 | 1 << 62 | 1 << 63);
    // A mono sound in the centre is 3 dB down.
    let centred = std::f32::consts::FRAC_1_SQRT_2;
    for (key, level) in [(60, 0.25), (62, 0.5), (63, 0.125)] {
        let got = heard(&mut side, key, 1.0, 100);
        assert!((got - level * centred).abs() < 1e-3, "{key}: {got}");
    }
    // A file follows the velocity in step, plays at its own pitch on any key, and once.
    let half = heard(&mut side, 62, 0.5, 100);
    assert!((half - 0.25 * centred).abs() < 0.01, "{half}");
    assert!(heard(&mut side, 63, 1.0, 4_700) > 0.08);
    assert_eq!(heard(&mut side, 63, 1.0, 6_000), 0.0);
}

/// The decoded sounds now known, by file name.
fn known(loader: &Loader) -> Vec<(String, Weak<SoundData>)> {
    let held = loader.cache.0.lock().expect("the cache");
    let mut known: Vec<_> = held
        .iter()
        .map(|((path, ..), sound)| {
            let name = path.file_name().expect("a file").to_string_lossy();
            (name.into_owned(), sound.clone())
        })
        .collect();
    known.sort_by_key(|(name, sound)| (name.clone(), sound.strong_count()));
    known
}

/// `name` and how many hold it, for each.
fn holders(loader: &Loader) -> String {
    let count =
        |(name, sound): (String, Weak<SoundData>)| format!("{name} {} ", sound.strong_count());
    known(loader).into_iter().map(count).collect()
}

#[test]
fn a_second_load_shares_the_sounds_that_stayed_and_reads_a_changed_file_anew() {
    let dir = TestDir::new("region-loader");
    let files = [sound(&dir, "a.wav", 0.5), sound(&dir, "b.wav", 0.5)];
    let (loader, mut side) = (Arc::new(Loader::default()), audio_side());
    load(&loader, &mut side, None, &files).expect("loads");
    assert_eq!(holders(&loader), "a.wav 1 b.wav 1 ");
    // The second engine waits in the mailbox, the first still plays.
    let more = [files[0].clone(), sound(&dir, "c.wav", 0.5)];
    start(&loader, None, &more);
    wait(&loader);
    assert_eq!(holders(&loader), "a.wav 2 b.wav 1 c.wav 1 ");
    let samples = vec![0; 9_600];
    let tags = wav_writer::WavTags::default();
    wav_writer::write_wav_pcm(&files[0], 1, 48_000, 16, &samples, &tags).expect("write");
    start(&loader, None, &more);
    wait(&loader);
    // The old `a.wav` is the playing engine's alone, the new one the waiting engine's.
    assert_eq!(holders(&loader), "a.wav 1 a.wav 1 b.wav 1 c.wav 1 ");
}

fn counted<T>(work: impl FnOnce() -> T) -> T {
    let count = || {
        (
            alloc_counter::thread_alloc_count(),
            alloc_counter::thread_free_count(),
        )
    };
    let before = count();
    let out = work();
    assert_eq!(count(), before, "the audio side allocated or freed");
    out
}

#[test]
fn three_quick_picks_lose_and_leak_nothing_and_the_audio_side_never_allocates() {
    let dir = TestDir::new("region-loader");
    let files = [0.1, 0.2, 0.3, 0.4].map(|level| sound(&dir, &format!("{level}.wav"), level));
    let (loader, mut side) = (Arc::new(Loader::default()), audio_side());
    load(&loader, &mut side, None, &files[..1]).expect("loads");
    let mut every = known(&loader);
    let (key, velocity, id) = (62, 1.0, -1);
    counted(|| side.send(Event::NoteOn { key, velocity, id }));
    let mut left = [0.0; 64];
    for file in &files[1..] {
        start(&loader, None, std::slice::from_ref(file));
        counted(|| block(&mut side, &loader, &mut left));
    }
    wait(&loader);
    every.extend(known(&loader));
    // The held note fades, then the last pick's engine is in.
    for _ in 0..10 {
        counted(|| block(&mut side, &loader, &mut left));
    }
    loader.take_found().expect("a report").expect("loads");
    assert!(!loader.has_offer());
    let got = heard(&mut side, 62, 1.0, 100);
    assert!((got - 0.4 * std::f32::consts::FRAC_1_SQRT_2).abs() < 1e-3);
    loader.free();
    loader.join();
    drop((side, loader));
    assert!(every.len() > 1);
    assert!(every.iter().all(|(_, sound)| sound.strong_count() == 0));
}

#[test]
fn a_missing_and_an_undecodable_sound_are_named_and_the_rest_plays() {
    let dir = TestDir::new("region-loader");
    sound(&dir, "a.wav", 0.5);
    dir.file("bad.wav", "no sound");
    let sfz = dir.file(
        "test.sfz",
        "<region> sample=a.wav key=60\n<region> sample=bad.wav\n<region> sample=gone.wav",
    );
    let files = [dir.join("lost.wav"), dir.file("worse.wav", "no sound")];
    let (loader, mut side) = (Arc::new(Loader::default()), audio_side());
    let found = load(&loader, &mut side, Some(&sfz), &files).expect("loads");
    let paths = files.iter().map(|f| f.display().to_string());
    let want: Vec<String> = ["gone.wav", "bad.wav"]
        .map(String::from)
        .into_iter()
        .chain(paths)
        .collect();
    assert_eq!(found.missing, want);
    assert!(heard(&mut side, 60, 1.0, 100) > 0.3);
    // With nothing to play the load fails, and the old engine stays.
    let nothing = load(&loader, &mut side, None, &files);
    assert_eq!(
        nothing.expect_err("fails"),
        "none of its sounds could be read"
    );
    assert!(heard(&mut side, 60, 1.0, 100) > 0.3);
}

/// Loads `request`, an `.sfz` without its regions above key 60, and takes it in.
fn kit_load(
    loader: &Arc<Loader>,
    side: &mut AudioSide,
    request: Request,
) -> Result<Description, String> {
    let key_60 = |sfz: &mut sfz::SfzInstrument| sfz.regions.retain(|r| r.lokey == Some(60));
    // SAFETY: there is no host.
    unsafe { loader.start(request, key_60, |_, _| {}, std::ptr::null()) };
    wait(loader);
    block(side, loader, &mut [0.0; 512]);
    loader.take_found().expect("a report")
}

#[test]
fn a_region_taken_out_of_an_sfz_is_not_read_missed_or_switched_on() {
    let dir = TestDir::new("region-loader");
    sound(&dir, "a.wav", 0.5);
    sound(&dir, "b.wav", 0.5);
    let sfz = dir.file(
        "test.sfz",
        "<region> sample=a.wav key=60\n<region> sample=b.wav key=61 sw_last=24\n\
         <region> sample=gone.wav key=62",
    );
    let (loader, mut side) = (Arc::new(Loader::default()), audio_side());
    let request = Request {
        instrument: Some((sfz, 0)),
        ..Request::default()
    };
    let found = kit_load(&loader, &mut side, request).expect("loads");
    assert_eq!(holders(&loader), "a.wav 1 ");
    assert!(found.missing.is_empty(), "{:?}", found.missing);
    assert!(found.switches.is_empty());
}

#[cfg(unix)]
#[test]
fn files_that_cannot_be_read_are_named_once_and_silent_only_where_allowed() {
    let dir = TestDir::new("region-loader");
    let pipe = dir.join("pipe.wav");
    let made = std::process::Command::new("mkfifo").arg(&pipe).status();
    assert!(made.expect("mkfifo").success());
    let files = vec![dir.join("lost.wav"), pipe, dir.join("lost.wav")];
    let (loader, mut side) = (Arc::new(Loader::default()), audio_side());
    for silence_allowed in [false, true] {
        let request = Request {
            files: files.clone(),
            silence_allowed,
            ..Request::default()
        };
        let found = kit_load(&loader, &mut side, request);
        assert_eq!(found.is_ok(), silence_allowed);
        if let Ok(found) = found {
            let want: Vec<String> = files[..2].iter().map(|f| f.display().to_string()).collect();
            assert_eq!(found.missing, want);
            assert_eq!(heard(&mut side, 60, 1.0, 100), 0.0);
        }
    }
}
