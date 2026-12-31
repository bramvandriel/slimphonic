//! A [`Request`] into an engine with its sounds in memory, and what there is to say about it.
//! Off the audio thread.

use crate::worker::lock;
use audio_decode::AudioFileDecoder;
use region_engine::{Bank, Engine, Frames, Region, SoundData, Source};
use std::collections::{BTreeMap, BTreeSet, HashMap, HashSet};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, TryLockError, Weak};
use std::time::{Duration, SystemTime};
use xorshift::XorShift64Star;

const SEED: u64 = 0x5F2A_11C0;
/// Sound files decoded at once.
const DECODERS: usize = 4;

/// What to load: an instrument, single sound files, or both.
#[derive(Debug, Clone, Default)]
pub struct Request {
    /// An `.sfz`, or an `.sf2` and the number of the preset.
    pub instrument: Option<(PathBuf, u32)>,
    /// Each one region on every key: at its own pitch, the gain in step with the velocity,
    /// the whole file once.
    pub files: Vec<PathBuf>,
    /// Without one readable sound, a silent engine that names them instead of a failure.
    pub silence_allowed: bool,
}

/// What a loaded instrument is, for the host side.
#[derive(Debug, Clone)]
pub struct Description {
    pub name: String,
    pub fingerprint: String,
    /// What the instrument's files take on disk.
    pub size: u64,
    /// The text of the instrument's `source.json`, empty without one.
    pub source: String,
    /// `label_ccN`.
    pub labels: BTreeMap<u8, String>,
    /// Every controller's value at load, 0 to 1.
    pub controls: [f32; 128],
    /// The key switches and their `sw_label`, empty without one.
    pub switches: Vec<(u8, String)>,
    /// The keys a note sounds on, one bit each.
    pub keys: u128,
    /// The sounds not found or not readable.
    pub missing: Vec<String>,
    /// Opcodes not played, with how many regions use them.
    pub unsupported: BTreeMap<String, usize>,
    /// What the sounds take in memory.
    pub bytes: u64,
    /// The controllers the file uses without a label.
    pub unnamed: Vec<u8>,
}

/// No instrument: what the empty request loads.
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
pub struct Progress {
    /// Bytes of the sound files decoded, of `total`.
    pub done: AtomicU64,
    pub total: AtomicU64,
    /// What the sounds will take in memory, from their headers: set before the first decode.
    pub memory: AtomicU64,
}

/// The decoded files still in an engine, by path, size and modification time: a second load
/// shares them.
#[derive(Default)]
pub(crate) struct Cache(pub(crate) Mutex<HashMap<(PathBuf, u64, SystemTime), Weak<SoundData>>>);

impl Cache {
    fn decode(&self, path: &Path, size: u64) -> Result<Arc<SoundData>, String> {
        let changed = std::fs::metadata(path).and_then(|m| m.modified());
        let key = (
            path.to_path_buf(),
            size,
            changed.unwrap_or(SystemTime::UNIX_EPOCH),
        );
        if let Some(held) = lock(&self.0).get(&key).and_then(Weak::upgrade) {
            return Ok(held);
        }
        let data = Arc::new(decode(path)?);
        let mut held = lock(&self.0);
        held.retain(|_, sound| sound.strong_count() > 0);
        held.insert(key, Arc::downgrade(&data));
        Ok(data)
    }
}

/// A file's sound and the loop it names (end outside).
type Sounds<'a> = HashMap<&'a Path, (Arc<SoundData>, Option<Range<u64>>)>;

/// A sound in the engine: its place among the sounds and the loop its file names.
type Held = Option<(u32, Option<Range<u64>>)>;

/// What an engine is built of.
#[derive(Default)]
struct Made {
    regions: Vec<Region>,
    sounds: Vec<Arc<SoundData>>,
    /// The files among `sounds`.
    placed: HashMap<PathBuf, u32>,
    controls: Vec<(u16, f32)>,
    description: Description,
}

impl Made {
    fn push(&mut self, data: Arc<SoundData>) -> u32 {
        self.sounds.push(data);
        self.sounds.len() as u32 - 1
    }

    /// The sound of `file`, taken in on its first use.
    fn place(&mut self, file: &Path, read: &Sounds) -> Held {
        let (data, own) = read.get(file)?;
        let index = match self.placed.get(file) {
            Some(&index) => index,
            None => {
                let index = self.push(data.clone());
                self.placed.insert(file.to_path_buf(), index);
                index
            }
        };
        Some((index, own.clone()))
    }

    /// A region for each of `files`, after the instrument's.
    fn add_files(&mut self, files: &[PathBuf], read: &Sounds) {
        let linear = Arc::new(std::array::from_fn(|i| i as f32 / 127.0));
        for file in files {
            let held = self.place(file, read);
            let name = file.display().to_string();
            if held.is_none() && !self.description.missing.contains(&name) {
                self.description.missing.push(name);
            }
            let mut region = Region::default();
            (region.pitch.key_track, region.pitch.bend_up) = (0.0, 0.0);
            region.pitch.bend_down = 0.0;
            region.amp.velocity_curve = Some(Arc::clone(&linear));
            region.sound.frames = 0..u64::MAX;
            // Past the end of `sounds`: the engine leaves it silent.
            region.sound.index = held.map_or(u32::MAX, |(index, _)| index);
            self.regions.push(region);
        }
    }
}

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
pub fn is_sf2(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("sf2"))
}

/// Loads `request`, an `.sfz` passing through `reduce` before its sounds are chosen and the
/// regions through `edit`; `cancel` is looked at between two sound files.
pub(crate) fn load(
    request: &Request,
    reduce: impl FnOnce(&mut sfz::SfzInstrument),
    edit: impl FnOnce(&mut Vec<Region>, Option<&sfz::SfzInstrument>),
    cache: &Cache,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<(Engine, Description), String> {
    let (mut made, needs) = match &request.instrument {
        Some((path, preset)) if is_sf2(path) => (load_sf2(path, *preset, cancel, progress)?, None),
        Some((path, _)) => {
            let mut needs = sfz::needs(path, None, audio_decode::AUDIO_EXTENSIONS)?;
            reduce(&mut needs.instrument);
            (Made::default(), Some((path, needs)))
        }
        None => (Made::default(), None),
    };
    // Of the instrument's sounds, those its regions still name.
    let mut wanted = BTreeMap::new();
    if let Some((_, needs)) = &needs {
        let regions = needs.instrument.regions.iter();
        let named: HashSet<&PathBuf> = regions.filter_map(|r| needs.files.get(&r.sample)).collect();
        let sounds = needs.sounds.iter().filter(|f| named.contains(&f.path));
        wanted.extend(sounds.map(|f| (f.path.as_path(), f.size)));
    }
    for file in &request.files {
        // Not a FIFO or a device: reading one may never end.
        if let Some(meta) = std::fs::metadata(file).ok().filter(|m| m.is_file()) {
            wanted.insert(file.as_path(), meta.len());
        }
    }
    let read = read_files(&wanted, cache, cancel, progress)?;
    if let Some((path, needs)) = &needs {
        made = from_sfz(path, needs, &read);
    }
    going(cancel)?;
    made.add_files(&request.files, &read);
    edit(
        &mut made.regions,
        needs.as_ref().map(|(_, needs)| &needs.instrument),
    );
    finish(made, request.silence_allowed)
}

/// The files of `wanted` (path and size) that can be decoded.
fn read_files<'a>(
    wanted: &BTreeMap<&'a Path, u64>,
    cache: &Cache,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<Sounds<'a>, String> {
    let going = || going(cancel);
    // What each file's headers say.
    let mut known = Vec::with_capacity(wanted.len());
    let mut memory = 0;
    for (&path, &size) in wanted {
        going()?;
        let (bytes, own) = headers(path, size);
        memory += bytes;
        known.push((path, size, own));
        progress.total.fetch_add(size, Ordering::Relaxed);
    }
    progress.memory.fetch_add(memory, Ordering::Relaxed);

    let turn = turn(cancel)?;

    // Files decode independently: a few at once, each taken by one thread.
    let next = AtomicUsize::new(0);
    let decoded = Mutex::new(HashMap::new());
    std::thread::scope(|scope| {
        for _ in 0..known.len().min(DECODERS) {
            scope.spawn(|| {
                while going().is_ok() {
                    let i = next.fetch_add(1, Ordering::Relaxed);
                    let Some((path, size, own)) = known.get(i) else {
                        break;
                    };
                    let data = cache.decode(path, *size);
                    progress.done.fetch_add(*size, Ordering::Relaxed);
                    if let Ok(data) = data {
                        lock(&decoded).insert(*path, (data, own.clone()));
                    }
                }
            });
        }
    });
    drop(turn);
    going()?;
    Ok(decoded.into_inner().unwrap_or_else(|e| e.into_inner()))
}

/// The `.sfz` at `path`, its sounds among `read`.
fn from_sfz(path: &Path, needs: &sfz::Needs, read: &Sounds) -> Made {
    let mut set = sfz::regions(&needs.instrument);
    let mut made = Made::default();
    // Before a caller's own routes are added: only what the file itself listens to.
    let unnamed = unnamed_controllers(&set.regions, &needs.instrument.cc_labels);

    let named = |m: &&String| set.sounds.contains(&m.as_str());
    let mut missing: Vec<String> = needs.missing.iter().filter(named).cloned().collect();
    let mut of_name: Vec<Held> = Vec::with_capacity(set.sounds.len());
    for &name in &set.sounds {
        of_name.push(if name.starts_with('*') {
            let held = generator(name).map(|data| {
                let len = data.len() as u64;
                (made.push(Arc::new(data)), Some(0..len))
            });
            if held.is_none() {
                missing.push(name.to_string());
            }
            held
        } else if let Some(file) = needs.files.get(name) {
            let held = made.place(file, read);
            if held.is_none() {
                missing.push(name.to_string());
            }
            held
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

    let mut switches = BTreeMap::new();
    for range in set.regions.iter().filter_map(|r| r.switches.last.clone()) {
        for key in range {
            let label = set.switch_labels.get(&key).copied().unwrap_or("");
            switches.insert(key, label.to_string());
        }
    }
    made.description = Description {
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
            .map(|(&cc, label)| (cc as u8, label.clone()))
            .collect(),
        switches: switches.into_iter().collect(),
        missing,
        unsupported: set.unsupported,
        unnamed,
        ..Description::default()
    };
    made.regions = set.regions;
    made.controls = set.controls;
    made
}

/// The preset of number `preset` in the `.sf2` at `path`.
fn load_sf2(
    path: &Path,
    preset: u32,
    cancel: &AtomicBool,
    progress: &Progress,
) -> Result<Made, String> {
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
    progress.total.fetch_add(bytes, Ordering::Relaxed);
    progress.memory.fetch_add(bytes, Ordering::Relaxed);

    let turn = turn(cancel)?;
    let mut made = Made::default();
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
            Some(data) => made.push(Arc::new(data)),
            None => {
                missing.push(name);
                u32::MAX
            }
        });
    }
    drop(turn);
    made.regions = set.regions;
    for region in &mut made.regions {
        region.sound.index = of_sample[region.sound.index as usize];
    }
    let mut unsupported = set.unsupported;
    if zones.skipped > 0 {
        unsupported.insert("sounds not in the file".into(), zones.skipped);
    }
    if file.info().ignored_24bit {
        unsupported.insert("sm24 (24-bit sound data)".into(), 1);
    }
    made.description = Description {
        name: stem(path),
        fingerprint: file.fingerprint()?,
        size,
        source: sfz::source_note(path).unwrap_or_default(),
        missing,
        unsupported,
        // A preset names no controller: all it listens to are in use.
        unnamed: unnamed_controllers(&made.regions, &BTreeMap::new()),
        ..Description::default()
    };
    made.controls = set.controls;
    Ok(made)
}

fn stem(path: &Path) -> String {
    path.file_stem()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_default()
}

/// The engine, and what is left to say about it: the keys that sound, the controllers' start
/// values and the memory.
fn finish(made: Made, silence_allowed: bool) -> Result<(Engine, Description), String> {
    let Made {
        regions,
        sounds,
        controls,
        mut description,
        ..
    } = made;
    // Silence must not take the place of the sound that plays.
    if !silence_allowed && regions.iter().all(|r| r.sound.index == u32::MAX) {
        return Err("none of its sounds could be read".into());
    }
    let playable = regions.iter().filter(|r| r.sound.index != u32::MAX);
    description.keys = playable.fold(0u128, |keys, r| {
        r.keys.clone().fold(keys, |keys, k| keys | 1 << (k & 127))
    });
    for &(cc, value) in &controls {
        if let Some(c) = description.controls.get_mut(cc as usize) {
            *c = value.clamp(0.0, 1.0);
        }
    }
    description.bytes = sounds.iter().map(|s| s.bytes() as u64).sum();
    let bank = Bank::new(regions, &controls).map_err(|e| e.to_string())?;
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

/// One loader reads its sounds at a time: a song's players would share the disk and the cores.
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

/// A file's first two channels: 16-bit when that loses nothing, else f32.
pub fn decode(path: &Path) -> Result<SoundData, String> {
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
