//! The on-disk project format: a plain folder containing `project.json`
//! (everything except the raw media), a `samples/` folder of the WAVs the
//! project actually uses, and a `midi/` folder of one real `.mid` file per
//! channel with piano-roll notes. Nothing here is a custom binary format —
//! zip the folder and you have a complete, portable project; the samples
//! and MIDI are independently openable in anything else, too.

use std::io;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

pub const DAW_VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Serialize, Deserialize)]
pub struct ProjectFile {
    pub daw_version: String,
    pub project_name: String,
    pub tempo_bpm: f32,
    pub time_sig_num: u32,
    pub time_sig_den: u32,
    pub grid_division: u32,
    pub snap_enabled: bool,
    pub master_volume: f32,
    pub master_pan: f32,
    /// Every named MIDI clip in the project's shared library, independent
    /// of which channel(s) place an instance of it — see `MidiLibraryData`.
    pub midi_library: Vec<MidiLibraryData>,
    /// Every named sample in the project's shared library, independent
    /// of which channel(s) place an instance of it — see
    /// `SampleLibraryData`. Defaulted for a project saved before sample
    /// tracks existed.
    #[serde(default)]
    pub sample_library: Vec<SampleLibraryData>,
    pub channels: Vec<ChannelData>,
}

#[derive(Serialize, Deserialize)]
pub struct ChannelData {
    pub name: String,
    pub input_volume: f32,
    pub output_volume: f32,
    pub pan: f32,
    pub muted: bool,
    /// User-set Solo toggle. Defaulted for a project saved before Solo
    /// existed. Whichever *other* channels end up silenced because of it
    /// (`Track::daw_muted`) isn't itself saved — it's fully determined by
    /// every channel's own `solo` flag, recomputed right after load.
    #[serde(default)]
    pub solo: bool,
    /// `"instrument"`, `"bus"`, or `"sample"` — a plain string tag rather
    /// than an enum with `#[serde(tag = ...)]` so a project saved before
    /// this field existed still parses (falls back to `"instrument"`,
    /// its only possible kind at the time).
    #[serde(default = "default_kind")]
    pub kind: String,
    /// Placements of library MIDI clips on this channel's lane — see
    /// `MidiInstanceData`.
    pub midi_instances: Vec<MidiInstanceData>,
    /// Samples placed on this channel's lane — only ever non-empty for a
    /// `"sample"`-kind channel. See `SampleInstanceData`. Defaulted for
    /// the same backward-compatibility reason as `kind`.
    #[serde(default)]
    pub sample_instances: Vec<SampleInstanceData>,
    pub instrument: InstrumentData,
}

fn default_kind() -> String {
    "instrument".to_string()
}

/// A named sample in the project's shared library — see
/// `SampleLibraryClip` on the Rust-side model this mirrors.
#[derive(Serialize, Deserialize)]
pub struct SampleLibraryData {
    pub id: u64,
    pub name: String,
    /// Relative path (e.g. "samples/kick.wav") into the project folder,
    /// same convention as a Sampler instrument's own `sample_path`.
    pub path: String,
    pub natural_length_beats: f32,
}

/// One placement of a library sample (`sample_id`) on a channel's lane —
/// see `SampleClipInstance` on the Rust-side model this mirrors.
#[derive(Serialize, Deserialize)]
pub struct SampleInstanceData {
    pub sample_id: u64,
    pub start_beat: f32,
    pub trim_start: f32,
    pub length_beats: f32,
}

#[derive(Serialize, Deserialize)]
pub struct MidiLibraryData {
    pub id: u64,
    pub name: String,
    /// Relative path (e.g. "midi/Bass Loop.mid") to this clip's notes, a
    /// real standalone Standard MIDI File.
    pub midi_file: String,
}

/// One placement of a library clip (`midi_id`) on a channel's lane: where
/// it starts in the song, and which trimmed window of the clip's own
/// notes it plays — `trim_start`/`length` let the same clip be dropped
/// several times with a different portion of it audible each time,
/// without ever copying or otherwise touching the clip's own notes.
#[derive(Serialize, Deserialize)]
pub struct MidiInstanceData {
    pub midi_id: u64,
    pub start_beat: f32,
    pub trim_start: f32,
    /// `None` means the instance's length was never explicitly pinned by
    /// the user — it should keep tracking the clip's own current length
    /// rather than a fixed saved value. See
    /// `MidiClipInstance::effective_length`.
    pub length: Option<f32>,
}

/// A channel's loaded instrument — every instrument, bundled (Sampler,
/// TriWave) or third-party, is a CLAP plugin, so one variant
/// covers all of them: enough to reload the exact same plugin and put its
/// params back where they were. `plugin_path` is stored as an absolute
/// path rather than relative-to-project, since a plugin (unlike a sample)
/// isn't project media that gets copied into the project folder — it's
/// part of the app/system installation the project just references.
#[derive(Serialize, Deserialize)]
#[serde(tag = "kind")]
pub enum InstrumentData {
    Empty,
    Clap {
        plugin_path: String,
        plugin_id: String,
        display_name: String,
        params: Vec<(String, f32)>,
        /// Relative path (e.g. "samples/kick.wav") into the project
        /// folder — only meaningful for a plugin with a `clap.state`-
        /// backed sample, like the bundled Sampler; `None` otherwise.
        sample_path: Option<String>,
    },
}

pub fn read(dir: &Path) -> Result<ProjectFile, String> {
    let text = std::fs::read_to_string(dir.join("project.json")).map_err(|e| e.to_string())?;
    serde_json::from_str(&text).map_err(|e| e.to_string())
}

pub fn write(dir: &Path, project: &ProjectFile) -> Result<(), String> {
    std::fs::create_dir_all(dir.join("samples")).map_err(|e| e.to_string())?;
    std::fs::create_dir_all(dir.join("midi")).map_err(|e| e.to_string())?;
    let text = serde_json::to_string_pretty(project).map_err(|e| e.to_string())?;
    std::fs::write(dir.join("project.json"), text).map_err(|e| e.to_string())
}

/// True if `path` is already located inside `<project_dir>/samples/`.
pub fn is_in_samples_dir(project_dir: &Path, path: &Path) -> bool {
    path.starts_with(project_dir.join("samples"))
}

/// Copies `source` into `<project_dir>/samples/`, picking a non-colliding
/// filename if one with the same name (but different content) is already
/// there, and returns the copy's absolute path. If `source` is already the
/// project's own copy, returns it unchanged without copying.
pub fn copy_into_samples(project_dir: &Path, source: &Path) -> io::Result<PathBuf> {
    let samples_dir = project_dir.join("samples");
    std::fs::create_dir_all(&samples_dir)?;

    if is_in_samples_dir(project_dir, source) {
        return Ok(source.to_path_buf());
    }

    let file_name = source.file_name().ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "no file name"))?;
    let mut dest = samples_dir.join(file_name);
    if dest.exists() && !same_file_content(source, &dest).unwrap_or(false) {
        let stem = source.file_stem().and_then(|s| s.to_str()).unwrap_or("sample");
        let ext = source.extension().and_then(|s| s.to_str()).unwrap_or("wav");
        let mut n = 1;
        loop {
            let candidate = samples_dir.join(format!("{stem}_{n}.{ext}"));
            if !candidate.exists() {
                dest = candidate;
                break;
            }
            n += 1;
        }
    }
    if !dest.exists() {
        std::fs::copy(source, &dest)?;
    }
    Ok(dest)
}

fn same_file_content(a: &Path, b: &Path) -> io::Result<bool> {
    Ok(std::fs::read(a)? == std::fs::read(b)?)
}

/// A path relative to `project_dir`, using forward slashes for portability
/// regardless of platform. Falls back to the absolute path (unusual — only
/// happens if something outside the project folder was never copied in).
pub fn relative_to(project_dir: &Path, path: &Path) -> String {
    match path.strip_prefix(project_dir) {
        Ok(rel) => rel.to_string_lossy().replace('\\', "/"),
        Err(_) => path.to_string_lossy().to_string(),
    }
}

/// Deletes every file in `<project_dir>/samples/` that isn't in `keep`
/// (absolute, canonicalized paths). Returns how many files were removed.
pub fn cleanup_unused_samples(project_dir: &Path, keep: &std::collections::HashSet<PathBuf>) -> usize {
    let samples_dir = project_dir.join("samples");
    let Ok(entries) = std::fs::read_dir(&samples_dir) else { return 0 };
    let mut removed = 0;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let canonical = path.canonicalize().unwrap_or_else(|_| path.clone());
        if !keep.contains(&canonical) && std::fs::remove_file(&path).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_dir(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("project_test_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn project_json_round_trips() {
        let dir = temp_dir("json");
        let file = ProjectFile {
            daw_version: "0.1.0".to_string(),
            project_name: "Test Song".to_string(),
            tempo_bpm: 128.0,
            time_sig_num: 3,
            time_sig_den: 4,
            grid_division: 16,
            snap_enabled: false,
            master_volume: 90.0,
            master_pan: 55.0,
            midi_library: vec![MidiLibraryData { id: 1, name: "Bass Loop".to_string(), midi_file: "midi/Bass Loop.mid".to_string() }],
            sample_library: vec![SampleLibraryData { id: 1, name: "Kick".to_string(), path: "samples/kick.wav".to_string(), natural_length_beats: 2.0 }],
            channels: vec![ChannelData {
                name: "0. Sampler".to_string(),
                input_volume: 80.0,
                output_volume: 75.0,
                pan: 40.0,
                muted: true,
                solo: false,
                kind: "instrument".to_string(),
                midi_instances: vec![MidiInstanceData { midi_id: 1, start_beat: 0.0, trim_start: 0.0, length: Some(4.0) }],
                sample_instances: vec![SampleInstanceData { sample_id: 1, start_beat: 8.0, trim_start: 0.0, length_beats: 2.0 }],
                instrument: InstrumentData::Clap {
                    plugin_path: "/opt/plugins/sampler.clap".to_string(),
                    plugin_id: "com.slimphony.sampler".to_string(),
                    display_name: "Sampler".to_string(),
                    params: vec![("Decay Tension".to_string(), 0.2)],
                    sample_path: Some("samples/kick.wav".to_string()),
                },
            }],
        };

        write(&dir, &file).unwrap();
        assert!(dir.join("project.json").exists());
        assert!(dir.join("samples").is_dir());
        assert!(dir.join("midi").is_dir());

        let read_back = read(&dir).unwrap();
        assert_eq!(read_back.project_name, "Test Song");
        assert_eq!(read_back.time_sig_num, 3);
        assert_eq!(read_back.midi_library.len(), 1);
        assert_eq!(read_back.midi_library[0].name, "Bass Loop");
        assert_eq!(read_back.sample_library.len(), 1);
        assert_eq!(read_back.sample_library[0].name, "Kick");
        assert_eq!(read_back.sample_library[0].path, "samples/kick.wav");
        assert_eq!(read_back.channels.len(), 1);
        assert_eq!(read_back.channels[0].name, "0. Sampler");
        assert_eq!(read_back.channels[0].kind, "instrument");
        assert_eq!(read_back.channels[0].sample_instances.len(), 1);
        assert_eq!(read_back.channels[0].sample_instances[0].sample_id, 1);
        assert_eq!(read_back.channels[0].sample_instances[0].start_beat, 8.0);
        assert!(read_back.channels[0].muted);
        assert_eq!(read_back.channels[0].midi_instances.len(), 1);
        assert_eq!(read_back.channels[0].midi_instances[0].midi_id, 1);
        assert!((read_back.channels[0].midi_instances[0].length.unwrap() - 4.0).abs() < 0.001);
        match &read_back.channels[0].instrument {
            InstrumentData::Clap { sample_path, params, plugin_id, .. } => {
                assert_eq!(sample_path.as_deref(), Some("samples/kick.wav"));
                assert_eq!(plugin_id, "com.slimphony.sampler");
                assert!((params[0].1 - 0.2).abs() < 0.001);
            }
            _ => panic!("expected Clap instrument data"),
        }

        std::fs::remove_dir_all(&dir).ok();
    }

    /// A project saved before `ChannelData::kind`/`sample_instances`
    /// existed has neither field in its JSON at all — must still parse,
    /// defaulting `kind` to `"instrument"` (the only kind that existed
    /// back then) and `sample_instances` to empty, not fail the whole
    /// project load.
    #[test]
    fn channel_data_without_kind_or_sample_instances_defaults_cleanly() {
        let json = r#"{
            "name": "Old Track",
            "input_volume": 100.0,
            "output_volume": 100.0,
            "pan": 50.0,
            "muted": false,
            "midi_instances": [],
            "instrument": {"kind": "Empty"}
        }"#;
        let channel: ChannelData = serde_json::from_str(json).expect("old-format channel data must still parse");
        assert_eq!(channel.kind, "instrument");
        assert!(channel.sample_instances.is_empty());
    }

    #[test]
    fn copy_into_samples_handles_name_collisions() {
        let dir = temp_dir("copy");
        let outside = temp_dir("copy_src");
        let source_a = outside.join("kick.wav");
        let source_b_dir = outside.join("other");
        std::fs::create_dir_all(&source_b_dir).unwrap();
        let source_b = source_b_dir.join("kick.wav");

        std::fs::write(&source_a, b"AAAA").unwrap();
        std::fs::write(&source_b, b"BBBB").unwrap(); // same name, different content

        let copied_a = copy_into_samples(&dir, &source_a).unwrap();
        assert_eq!(copied_a, dir.join("samples/kick.wav"));

        let copied_b = copy_into_samples(&dir, &source_b).unwrap();
        assert_ne!(copied_b, copied_a, "different content with the same filename must not collide");
        assert!(copied_b.exists());

        // Re-copying the same source again should be a no-op, not create a
        // third file.
        let copied_a_again = copy_into_samples(&dir, &source_a).unwrap();
        assert_eq!(copied_a_again, copied_a);

        let entries: Vec<_> = std::fs::read_dir(dir.join("samples")).unwrap().collect();
        assert_eq!(entries.len(), 2, "expected exactly two distinct files in samples/");

        std::fs::remove_dir_all(&dir).ok();
        std::fs::remove_dir_all(&outside).ok();
    }

    #[test]
    fn relative_to_uses_forward_slashes() {
        let dir = PathBuf::from("/tmp/proj");
        let path = dir.join("samples").join("kick.wav");
        assert_eq!(relative_to(&dir, &path), "samples/kick.wav");
    }
}
