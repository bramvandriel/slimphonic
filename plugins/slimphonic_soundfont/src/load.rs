//! An `.sfz` path into an engine with its sounds in memory, and what there is to say about it.
//! Off the audio thread.

use region_engine::{Bank, Engine, Frames, Region, SoundData};
use std::collections::{BTreeMap, HashMap};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use xorshift::XorShift64Star;

const SEED: u64 = 0x5F2A_11C0;

/// What a loaded instrument is, for the host side.
#[derive(Debug, Clone)]
// The extension that hands it to the app comes with the panel.
#[allow(dead_code)]
pub(crate) struct Description {
    pub name: String,
    pub fingerprint: String,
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
    /// The longest release, seconds.
    pub release_secs: f32,
}

/// A sound in memory: its place among the engine's and the loop its file names (end outside).
type Held = Option<(u32, Option<Range<u64>>)>;

/// Loads the `.sfz` at `path`. `progress` counts the bytes of the sound files done;
/// `cancel` is looked at between two of them.
pub(crate) fn load(
    path: &Path,
    sample_rate: f32,
    cancel: &AtomicBool,
    progress: &AtomicU64,
) -> Result<(Engine, Description), String> {
    let needs = sfz::needs(path, None, audio_decode::AUDIO_EXTENSIONS)?;
    let mut set = sfz::regions(&needs.instrument);
    let mut sounds = Vec::new();
    let mut missing = needs.missing.clone();
    // By file, as two spellings may name one.
    let mut files: HashMap<&PathBuf, Held> = HashMap::new();
    let sizes: HashMap<&PathBuf, u64> = needs.sounds.iter().map(|s| (&s.path, s.size)).collect();

    let mut of_name: Vec<Held> = Vec::with_capacity(set.sounds.len());
    for &name in &set.sounds {
        if cancel.load(Ordering::Relaxed) {
            return Err(audio_decode::DECODE_CANCELLED.to_string());
        }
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
                progress.fetch_add(sizes.get(file).copied().unwrap_or(0), Ordering::Relaxed);
                sounds.push(decode(file).ok()?);
                let smpl = wav_meta::read(file).ok().and_then(|m| m.smpl);
                // The file names the last frame inside.
                let own = smpl.and_then(|s| s.loop_frames);
                let own = own.map(|(from, to)| from..to.saturating_add(1));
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
    let playable = |r: &&Region| r.sound.index != u32::MAX;
    let keys = regions.iter().filter(playable).fold(0u128, |keys, r| {
        r.keys.clone().fold(keys, |keys, k| keys | 1 << (k & 127))
    });
    let mut switches = BTreeMap::new();
    for range in regions.iter().filter_map(|r| r.switches.last.clone()) {
        for key in range {
            let label = set.switch_labels.get(&key).copied().unwrap_or("");
            switches.insert(key, label.to_string());
        }
    }
    let release_secs = regions
        .iter()
        .filter(playable)
        .map(|r| r.eg.stages.release + r.eg.velocity.release)
        .fold(0.0, f32::max);
    let mut controls = [0.0; 128];
    for &(cc, value) in &set.controls {
        if let Some(c) = controls.get_mut(cc as usize) {
            *c = value.clamp(0.0, 1.0);
        }
    }
    let description = Description {
        name: path
            .file_stem()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default(),
        fingerprint: needs.fingerprint.clone(),
        labels: needs
            .instrument
            .cc_labels
            .iter()
            .filter(|(&cc, _)| cc < 128)
            .map(|(&cc, label)| (cc as u8, label.clone()))
            .collect(),
        controls,
        switches: switches.into_iter().collect(),
        keys,
        missing,
        unsupported: needs.instrument.unsupported.clone(),
        bytes: sounds.iter().map(|s| s.bytes() as u64).sum(),
        release_secs,
    };
    let bank = Bank::new(regions, &set.controls).map_err(|e| e.to_string())?;
    Ok((Engine::new(bank, sounds, sample_rate, SEED), description))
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
