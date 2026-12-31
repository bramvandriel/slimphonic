//! An `.sfz` path into an engine with its sounds in memory, and what there is to say about it.
//! Off the audio thread.

use audio_decode::AudioFileDecoder;
use region_engine::{Bank, Engine, Frames, Region, SoundData, Source};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Mutex, MutexGuard, TryLockError};
use std::time::Duration;
use xorshift::XorShift64Star;

const SEED: u64 = 0x5F2A_11C0;
/// Sound files decoded at once.
const DECODERS: usize = 4;

/// What a loaded instrument is, for the host side. The fields allowed to go unread wait for
/// the extension to hand them to the app.
#[derive(Debug, Clone)]
pub(crate) struct Description {
    pub name: String,
    pub fingerprint: String,
    /// What the files take on disk.
    pub size: u64,
    /// The text of the instrument's `source.json`, empty without one.
    pub source: String,
    /// `label_ccN`, short enough that a parameter's name keeps its number.
    pub labels: BTreeMap<u8, String>,
    /// Every controller's value at load, 0 to 1.
    pub controls: [f32; 128],
    /// The key switches and their `sw_label`, empty without one.
    #[allow(dead_code)]
    pub switches: Vec<(u8, String)>,
    /// The keys a note sounds on, one bit each.
    #[allow(dead_code)]
    pub keys: u128,
    /// The sounds not found or not readable.
    pub missing: Vec<String>,
    /// Opcodes not played, with how many regions use them.
    #[allow(dead_code)]
    pub unsupported: BTreeMap<String, usize>,
    /// What the sounds take in memory.
    #[allow(dead_code)]
    pub bytes: u64,
    /// The controllers the file uses without a label.
    pub unnamed: Vec<u8>,
}

/// No instrument: what the empty path loads.
impl Default for Description {
    fn default() -> Self {
        Self {
            name: String::new(),
            fingerprint: String::new(),
            size: 0,
            source: String::new(),
            labels: BTreeMap::new(),
            controls: [0.0; 128],
            switches: Vec::new(),
            keys: 0,
            missing: Vec::new(),
            unsupported: BTreeMap::new(),
            bytes: 0,
            unnamed: Vec::new(),
        }
    }
}

/// How far a load is, for a worker to show while it runs.
#[derive(Default)]
pub(crate) struct Progress {
    /// Bytes of the sound files decoded, of `total`.
    pub done: AtomicU64,
    pub total: AtomicU64,
    /// What the sounds will take in memory, from their headers: set before the first decode.
    pub memory: AtomicU64,
}

/// A sound in memory: its place among the engine's and the loop its file names (end outside).
type Held = Option<(u32, Option<Range<u64>>)>;

/// What a file's headers say: the bytes it will take decoded and the loop it names.
fn headers(path: &Path, size: u64) -> (u64, Option<Range<u64>>) {
    let meta = wav_meta::read(path).ok();
    let decoder = AudioFileDecoder::open(path).ok();
    let channels = decoder.as_ref().and_then(AudioFileDecoder::channels);
    let channels = u64::from(channels.unwrap_or(2).max(1));
    // 16-bit and below is held as it is, the rest as f32.
    let width = match &meta {
        Some(m) if u64::from(m.block_align) <= 2 * channels => 2,
        _ => 4,
    };
    let frames = decoder.and_then(|d| d.frame_count());
    let memory = frames.map_or(size, |n| n * channels.min(2) * width);
    // The file names the last frame inside.
    let own = meta.and_then(|m| m.smpl).and_then(|s| s.loop_frames);
    (memory, own.map(|(from, to)| from..to.saturating_add(1)))
}

/// The controllers below 128 that a region listens to and `labels` does not name, in order.
fn unnamed_controllers(regions: &[Region], labels: &BTreeMap<u16, String>) -> Vec<u8> {
    let used: BTreeSet<u16> = regions
        .iter()
        .flat_map(|region| {
            let ranges = region.conditions.iter().chain(&region.on_controllers);
            let routes = region.routes.iter().flat_map(|route| {
                let also = route.also.iter().map(|(source, _)| source);
                std::iter::once(&route.source)
                    .chain(also)
                    .filter_map(|s| match s {
                        Source::Cc(cc) => Some(*cc),
                        _ => None,
                    })
            });
            ranges.map(|(cc, _)| *cc).chain(routes)
        })
        .collect();
    used.into_iter()
        .filter(|cc| *cc < 128 && !labels.contains_key(cc))
        .map(|cc| cc as u8)
        .collect()
}

/// Whether the file at `path` holds presets (`.sf2`), else one instrument (`.sfz`).
pub(crate) fn is_sf2(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sf2"))
}

/// Loads the `.sfz` at `path`, or of an `.sf2` the preset of number `preset`; `cancel` is
/// looked at between two sound files.
pub(crate) fn load(
    path: &Path,
    preset: u32,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<(Engine, Description), String> {
    if is_sf2(path) {
        return load_sf2(path, preset, cancel, progress);
    }
    let needs = sfz::needs(path, None, audio_decode::AUDIO_EXTENSIONS)?;
    let mut set = sfz::regions(&needs.instrument);
    // Before the player's own mix is added: only what the file itself listens to.
    let unnamed = unnamed_controllers(&set.regions, &needs.instrument.cc_labels);
    set.add_player_mix(!needs.instrument.owns_cc7, !needs.instrument.owns_cc10);
    let going = || going(cancel);

    // What each file's headers say, beside `needs.sounds`.
    let mut known = Vec::with_capacity(needs.sounds.len());
    for file in &needs.sounds {
        going()?;
        known.push(headers(&file.path, file.size));
        progress.total.fetch_add(file.size, Ordering::Relaxed);
    }
    let memory = known.iter().map(|(bytes, _)| bytes).sum();
    progress.memory.store(memory, Ordering::Relaxed);

    let turn = turn(cancel)?;

    // Files decode independently: a few at once, each taken by one thread.
    let next = AtomicUsize::new(0);
    let decoded = Mutex::new(HashMap::new());
    std::thread::scope(|scope| {
        for _ in 0..needs.sounds.len().min(DECODERS) {
            scope.spawn(|| {
                while going().is_ok() {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((file, (_, own))) = needs.sounds.get(i).zip(known.get(i)) else {
                        break;
                    };
                    let data = decode(&file.path).ok();
                    progress.done.fetch_add(file.size, Ordering::Relaxed);
                    let mut decoded = decoded.lock().unwrap_or_else(|e| e.into_inner());
                    decoded.insert(&file.path, (data, own.clone()));
                }
            });
        }
    });
    drop(turn);
    going()?;
    let mut decoded = decoded.into_inner().unwrap_or_else(|e| e.into_inner());

    let mut sounds = Vec::new();
    let mut missing = needs.missing.clone();
    let mut files: HashMap<&PathBuf, Held> = HashMap::new();
    let mut of_name: Vec<Held> = Vec::with_capacity(set.sounds.len());
    for &name in &set.sounds {
        going()?;
        of_name.push(if name.starts_with('*') {
            let held = generator(name).map(|data| {
                let len = data.len() as u64;
                sounds.push(data);
                (sounds.len() as u32 - 1, Some(0..len))
            });
            if held.is_none() {
                missing.push(name.to_string());
            }
            held
        } else if let Some(file) = needs.files.get(name) {
            let held = files.entry(file).or_insert_with(|| {
                let (data, own) = decoded.remove(file)?;
                sounds.push(data?);
                Some((sounds.len() as u32 - 1, own))
            });
            if held.is_none() {
                missing.push(name.to_string());
            }
            held.clone()
        } else {
            None
        });
    }

    for i in 0..set.regions.len() {
        match of_name[set.regions[i].sound.index as usize].clone() {
            Some((index, own)) => {
                set.regions[i].sound.index = index;
                if let Some(own) = own {
                    set.sound_read(i, own);
                }
            }
            // Past the end of `sounds`: the engine leaves it silent.
            None => set.regions[i].sound.index = u32::MAX,
        }
    }

    let regions = set.regions;
    let mut switches = BTreeMap::new();
    for range in regions.iter().filter_map(|r| r.switches.last.clone()) {
        for key in range {
            let label = set.switch_labels.get(&key).copied().unwrap_or("");
            switches.insert(key, label.to_string());
        }
    }
    let description = Description {
        name: stem(path),
        fingerprint: needs.fingerprint.clone(),
        size: needs
            .texts
            .iter()
            .chain(&needs.sounds)
            .map(|f| f.size)
            .sum(),
        source: sfz::source_note(path).unwrap_or_default(),
        labels: needs
            .instrument
            .cc_labels
            .iter()
            .filter(|(&cc, _)| cc < 128)
            .map(|(&cc, label)| (cc as u8, short(label)))
            .collect(),
        switches: switches.into_iter().collect(),
        missing,
        unsupported: set.unsupported,
        unnamed,
        ..Description::default()
    };
    finish(regions, &set.controls, sounds, description)
}

/// The preset of number `preset` in the `.sf2` at `path`. Its modulators carry volume and
/// pan, so the player adds no mix of its own.
fn load_sf2(
    path: &Path,
    preset: u32,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<(Engine, Description), String> {
    let mut file = sf2::Sf2::open(path)?;
    let index = file.find(preset).ok_or("it has no such preset")?;
    let zones = file.preset(index)?;
    let set = sf2::regions(&zones, &file);
    let bytes: u64 = (set.sounds.iter())
        .map(|&i| u64::from(file.samples()[i].frames) * 2)
        .sum();
    // Headers may each claim the whole pool: thousands of them would exhaust the memory.
    let size = std::fs::metadata(path).map_err(|e| e.to_string())?.len();
    if bytes > size.saturating_mul(4) {
        return Err("is damaged: its sounds overlap".into());
    }
    progress.total.store(bytes, Ordering::Relaxed);
    progress.memory.store(bytes, Ordering::Relaxed);

    let turn = turn(cancel)?;
    let mut sounds = Vec::new();
    let mut missing = Vec::new();
    let mut of_sample = Vec::with_capacity(set.sounds.len());
    for &sample in &set.sounds {
        going(cancel)?;
        let header = &file.samples()[sample];
        let (name, rate, frames) = (header.name.clone(), header.rate, header.frames);
        let read = file.read(sample).ok();
        let data =
            read.and_then(|read| SoundData::new(Frames::Int(read.into_boxed_slice()), 1, rate));
        let bytes = u64::from(frames) * 2;
        progress.done.fetch_add(bytes, Ordering::Relaxed);
        of_sample.push(match data {
            Some(data) => {
                sounds.push(data);
                sounds.len() as u32 - 1
            }
            None => {
                missing.push(name);
                u32::MAX
            }
        });
    }
    drop(turn);
    let mut regions = set.regions;
    for region in &mut regions {
        region.sound.index = of_sample[region.sound.index as usize];
    }
    let mut unsupported = set.unsupported;
    if zones.skipped > 0 {
        unsupported.insert("sounds not in the file".into(), zones.skipped);
    }
    if file.info().ignored_24bit {
        unsupported.insert("sm24 (24-bit sound data)".into(), 1);
    }
    let description = Description {
        name: stem(path),
        fingerprint: file.fingerprint()?,
        size,
        source: sfz::source_note(path).unwrap_or_default(),
        missing,
        unsupported,
        // A preset names no controller: all it listens to are in use.
        unnamed: unnamed_controllers(&regions, &BTreeMap::new()),
        ..Description::default()
    };
    finish(regions, &set.controls, sounds, description)
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The engine over `regions` and the `sounds` read, and what is left to say about them: the
/// keys that sound, the controllers' start values and the memory.
fn finish(
    regions: Vec<Region>,
    controls: &[(u16, f32)],
    sounds: Vec<SoundData>,
    mut description: Description,
) -> Result<(Engine, Description), String> {
    // Silence must not take the place of the sound that plays.
    if regions.iter().all(|r| r.sound.index == u32::MAX) {
        return Err("none of its sounds could be read".into());
    }
    let playable = regions.iter().filter(|r| r.sound.index != u32::MAX);
    description.keys = playable.fold(0u128, |keys, r| {
        r.keys.clone().fold(keys, |keys, k| keys | 1 << (k & 127))
    });
    for &(cc, value) in controls {
        if let Some(c) = description.controls.get_mut(cc as usize) {
            *c = value.clamp(0.0, 1.0);
        }
    }
    description.bytes = sounds.iter().map(|s| s.bytes() as u64).sum();
    let bank = Bank::new(regions, controls).map_err(|e| e.to_string())?;
    // The audio thread gives it the host's rate when it takes it.
    Ok((Engine::new(bank, sounds, 48_000.0, SEED), description))
}

/// Errs once `cancel` is set.
fn going(cancel: &AtomicBool) -> Result<(), String> {
    match cancel.load(Ordering::Relaxed) {
        true => Err(audio_decode::DECODE_CANCELLED.to_string()),
        false => Ok(()),
    }
}

/// One player reads its sounds at a time: a song's players would share the disk and the cores.
fn turn(cancel: &AtomicBool) -> Result<MutexGuard<'static, ()>, String> {
    static DECODING: Mutex<()> = Mutex::new(());
    loop {
        going(cancel)?;
        match DECODING.try_lock() {
            Ok(turn) => return Ok(turn),
            Err(TryLockError::Poisoned(poisoned)) => return Ok(poisoned.into_inner()),
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
}

/// A host cuts a long name at its end: the label gives way, never the " (CC n)" after it.
fn short(label: &str) -> String {
    let room = clap_abi::CLAP_NAME_SIZE - 1 - " (CC 127)".len();
    let mut end = label.len().min(room);
    while !label.is_char_boundary(end) {
        end -= 1;
    }
    label[..end].to_string()
}

/// A file's first two channels: 16-bit when that loses nothing, else f32.
pub(crate) fn decode(path: &Path) -> Result<SoundData, String> {
    let audio = audio_decode::decode_mono_or_stereo(path)?;
    let exact = audio.samples.iter().all(|&s| {
        let x = s * 32768.0;
        x.fract() == 0.0 && (-32768.0..=32767.0).contains(&x)
    });
    let frames = if exact {
        Frames::Int(
            audio
                .samples
                .iter()
                .map(|&s| (s * 32768.0) as i16)
                .collect(),
        )
    } else {
        Frames::Float(audio.samples.into_boxed_slice())
    };
    SoundData::new(frames, usize::from(audio.channels), audio.sample_rate)
        .ok_or_else(|| "more than two channels".to_string())
}

/// sfizz's built-in sounds, short and looped: a wave plays middle C at key 60.
fn generator(name: &str) -> Option<SoundData> {
    /// Frames of one wave.
    const WAVE: usize = 128;
    let at_c4 = (WAVE as f64 * 261.625_565).round() as u32;
    let wave = |f: fn(f32) -> f32| {
        let samples = (0..WAVE).map(|i| f(i as f32 / WAVE as f32)).collect();
        (samples, at_c4)
    };
    let (samples, rate): (Box<[f32]>, u32) = match name {
        "*silence" => (vec![0.0; WAVE].into(), at_c4),
        "*sine" => wave(|p| (p * std::f32::consts::TAU).sin()),
        "*saw" => wave(|p| 2.0 * p - 1.0),
        "*square" => wave(|p| if p < 0.5 { 1.0 } else { -1.0 }),
        "*triangle" => wave(|p| 1.0 - 4.0 * (p - 0.5).abs()),
        "*noise" => {
            let mut random = XorShift64Star::new(SEED);
            let samples = (0..48_000).map(|_| random.next_f32() * 2.0 - 1.0);
            (samples.collect(), 48_000)
        }
        _ => return None,
    };
    SoundData::new(Frames::Float(samples), 1, rate)
}
