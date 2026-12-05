//! What the project folder costs in writes, on a 50-track song and a 3-track sketch: the real
//! saves (one file per piece; a version copies the pieces and note files and names the state
//! files, so its bytes are small) next to a model of the plan's section 4 pieces
//! (`plans/20261129.Collaboration.v9.md`).
//! `cargo test --release bench_project_writes -- --ignored --nocapture --test-threads=1`.
//! The model is today's `ProjectFile`, cut into pieces by the plan's field table, each piece
//! serialised with `serde_json`.

use super::*;
use crate::app_state::SaveTier;
use crate::midi_clip::MidiNote;
use crate::ui::drumkit_ui;
use crate::{AnyPluginInfo, InstrumentKind};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap};
use std::os::unix::fs::MetadataExt;
use std::time::Instant;
use test_tmp::TestDir;

/// A piece file's header (writer, lock generation, save serial, manifest line): an assumption.
const HEADER_BYTES: usize = 150;
const REST_SECS: f64 = 120.0;
const SONG_KEYS: &[&str] = &[
    "tempo_bpm",
    "time_sig_num",
    "time_sig_den",
    "swing",
    "key",
    "declick_clip_edges",
    "project_name",
    "tempo_row",
];
const MASTER_KEYS: &[&str] = &[
    "master_effects",
    "master_effects_off",
    "master_volume",
    "master_pan",
];
const SOUND_KEYS: &[&str] = &[
    "id",
    "kind",
    "instrument",
    "effects",
    "effects_off",
    "midi_effects",
    "midi_effects_off",
    "input_volume",
    "input_pan",
    "output_volume",
    "pan",
    "muted",
    "route_targets",
    "groovebox",
    "hardware",
    "returns_from",
    "audio_input",
];
const LANE_KEYS: &[&str] = &[
    "id",
    "name",
    "color",
    "parent_id",
    "linked_to",
    "midi_instances",
    "sample_instances",
    "automation_instances",
    "automation_targets",
];

fn median_worst(v: &mut [f64]) -> (f64, f64) {
    v.sort_by(|a, b| a.total_cmp(b));
    (v[v.len() / 2], v[v.len() - 1])
}

fn ms(d: std::time::Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

fn sha(bytes: &[u8]) -> [u8; 32] {
    let mut h = [0u8; 32];
    h.copy_from_slice(&Sha256::digest(bytes));
    h
}

fn hex8(h: &[u8; 32]) -> String {
    h[..4].iter().map(|b| format!("{b:02x}")).collect()
}

fn tone(path: &Path, hz: f32, secs: f32) {
    let n = (44_100.0 * secs) as usize;
    let data: Vec<f32> = (0..n)
        .map(|i| (i as f32 * hz * std::f32::consts::TAU / 44_100.0).sin() * 0.4)
        .collect();
    wav_writer::write_wav_f32(path, 1, 44_100, &data).unwrap();
}

fn bundled(dir: &str, file: &str) -> AnyPluginInfo {
    let info = crate::clap_host::plugins_in_file(&crate::plugin_library::bundled_clap(dir, file))
        .expect("the bundled plugin scans")
        .remove(0);
    AnyPluginInfo::from_arc(Arc::new(info))
}

// ---------------------------------------------------------------------------------------
// The song

struct Song {
    app: SlimphonicApp,
    dir: PathBuf,
    synth: usize,
    kit: usize,
    clip_track: usize,
    clip_lib: usize,
    mixer: usize,
    pad_wavs: Vec<PathBuf>,
    pad_next: usize,
    serial: usize,
    /// Which third-party plugin the song holds, if any.
    third_party: Option<String>,
}

fn notes(count: usize, seed: u64) -> Vec<MidiNote> {
    (0..count)
        .map(|i| MidiNote {
            id: i as u64 + 1,
            note: 36 + ((i as u64 * 7 + seed) % 48) as u8,
            start_beat: i as f32 * 0.25,
            length_beats: 0.25,
            velocity: 70 + (i % 50) as u8,
            release_velocity: 64,
            expressions: Vec::new(),
        })
        .collect()
}

fn midi_clip_on(app: &mut SlimphonicApp, track: usize, count: usize, seed: u64) -> u64 {
    let clip = app.create_midi_clip(Some(track));
    let library = app.midi_library.iter_mut().find(|c| c.id == clip).unwrap();
    *library.notes = notes(count, seed);
    app.create_midi_instance(track, clip, 0.0);
    app.create_midi_instance(track, clip, 64.0);
    clip
}

/// `sketch`: 3 tracks. Otherwise about 50 tracks: instruments, effect chains, sample clips,
/// automation, two Groups and a Bus.
fn build_song(root: &Path, tag: &str, sketch: bool) -> Song {
    let wavs = root.join(format!("wavs_{tag}"));
    std::fs::create_dir_all(&wavs).unwrap();
    let mut app = SlimphonicApp::for_test();
    let mut instruments = Vec::new();
    let synth = app.add_track(InstrumentKind::TriadicSynth);
    instruments.push(synth);
    let kit = app.add_track_with_clap_plugin(
        &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
        crate::BUNDLED_DRUMKIT_ID,
        "Drum Kit",
    );
    instruments.push(kit);
    // Distinct pads (a new file each load) so a pad load always changes the state.
    let pad_wavs: Vec<PathBuf> = (0..48)
        .map(|i| {
            let p = wavs.join(format!("pad_{i}.wav"));
            tone(&p, 80.0 + i as f32 * 23.0, 0.5);
            p
        })
        .collect();
    let kit_track = app.tracks[kit].track.clone();
    let pads = if sketch { 4 } else { 16 };
    for (pad, wav) in pad_wavs.iter().enumerate().take(pads) {
        assert!(drumkit_ui::load_pad(
            &kit_track,
            pad,
            &wav.display().to_string()
        ));
    }
    let mut third_party = None;
    let sample_track = app.add_track(InstrumentKind::Sample);
    let sample_tracks = if sketch { 1 } else { 8 };
    let mut sample_idx = vec![sample_track];
    if !sketch {
        for _ in 1..sample_tracks {
            sample_idx.push(app.add_track(InstrumentKind::Sample));
        }
        for _ in 0..5 {
            instruments.push(app.add_track_with_clap_plugin(
                &crate::plugin_library::bundled_clap("slimphonic_piano", "piano.clap"),
                crate::BUNDLED_PIANO_ID,
                "Piano",
            ));
        }
        for n in 0..6 {
            let idx = app.add_track(InstrumentKind::Sampler);
            let wav = wavs.join(format!("sampler_{n}.wav"));
            tone(&wav, 110.0 + n as f32 * 40.0, 3.0);
            if n < 3 {
                assert!(app.load_wav_as_sampler(idx, &wav));
            }
            instruments.push(idx);
        }
        for _ in 0..21 {
            instruments.push(app.add_track(InstrumentKind::TriadicSynth));
        }
        let vital =
            PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".clap/Vital.clap");
        if let Ok(mut infos) = crate::clap_host::plugins_in_file(&vital) {
            if !infos.is_empty() {
                let info = infos.remove(0);
                let idx = app.add_track_with_clap_plugin(&vital, &info.plugin_id, "Vital");
                instruments.push(idx);
                third_party = Some(format!("Vital ({})", info.plugin_id));
            }
        }
        app.add_group_track();
        app.add_group_track();
        app.add_track(InstrumentKind::Bus);
        for _ in 0..2 {
            let auto = app.add_automation_track();
            let clip = app.create_automation_clip(16.0);
            app.create_automation_instance(auto, clip, 0.0);
            app.create_automation_instance(auto, clip, 16.0);
        }
    }
    for (n, &idx) in sample_idx.iter().enumerate() {
        for c in 0..3 {
            let wav = wavs.join(format!("clip_{n}_{c}.wav"));
            tone(&wav, 200.0 + (n * 3 + c) as f32 * 31.0, 4.0);
            app.create_sample_instance(idx, &wav, c as f32 * 8.0);
        }
    }
    let chains = if sketch { 1 } else { 12 };
    for (n, &idx) in instruments.iter().enumerate().take(chains) {
        let chain = app.tracks[idx].track.clone();
        for (dir, file) in [
            ("slimphonic_parametric_eq", "parametric_eq.clap"),
            ("slimphonic_compressor", "compressor.clap"),
            ("slimphonic_reverb", "reverb.clap"),
            ("slimphonic_delay", "delay.clap"),
        ]
        .into_iter()
        .take(if n % 3 == 0 { 4 } else { 2 })
        {
            app.add_effect_to_chain(&chain.effects, &bundled(dir, file));
        }
    }
    let count = if sketch { 100 } else { 300 };
    let mut first_clip = None;
    for (n, &idx) in instruments.iter().enumerate() {
        let clip = midi_clip_on(&mut app, idx, count, n as u64);
        first_clip.get_or_insert(clip);
    }
    let clip_lib = app
        .midi_library
        .iter()
        .position(|c| Some(c.id) == first_clip)
        .unwrap();
    let dir = root.join(format!("song_{tag}"));
    app.save_project_as(dir.clone(), None).expect("first save");
    Song {
        app,
        dir,
        synth,
        kit,
        clip_track: synth,
        clip_lib,
        mixer: synth,
        pad_wavs,
        pad_next: pads,
        serial: 0,
        third_party,
    }
}

// ---------------------------------------------------------------------------------------
// The edits

#[derive(Clone, Copy, PartialEq, Debug)]
enum Edit {
    Knob,
    Note,
    MoveClip,
    AddClip,
    Fader,
    Tempo,
    LoadPad,
    Nothing,
}

const EDITS: [Edit; 8] = [
    Edit::Knob,
    Edit::Note,
    Edit::MoveClip,
    Edit::AddClip,
    Edit::Fader,
    Edit::Tempo,
    Edit::LoadPad,
    Edit::Nothing,
];

fn apply(song: &mut Song, edit: Edit) {
    // A new value every time, whatever the caller did before.
    song.serial += 1;
    let k = song.serial;
    let app = &mut song.app;
    match edit {
        Edit::Knob => {
            let handle = app.tracks[song.synth].slot.handle().unwrap().clone();
            let ctl = &handle.controls[k % handle.controls.len()];
            let t = ((k * 37) % 100) as f32 / 100.0;
            ctl.value.set(ctl.min() + (ctl.max() - ctl.min()) * t);
        }
        Edit::Note => {
            let notes = &mut app.midi_library[song.clip_lib].notes;
            let n = k % notes.len();
            notes[n].note = 36 + (notes[n].note - 36 + 1) % 48;
            crate::edit_history::note_edit();
        }
        Edit::MoveClip => {
            app.tracks[song.clip_track].midi_instances[0]
                .placement
                .start_beat += 0.25;
            crate::edit_history::note_edit();
        }
        Edit::AddClip => {
            let id = app.midi_library[song.clip_lib].id;
            app.create_midi_instance(song.clip_track, id, 128.0 + k as f32 * 4.0);
        }
        Edit::Fader => {
            app.tracks[song.mixer]
                .track
                .set_output_gain(0.4 + (k % 50) as f32 * 0.01);
            crate::edit_history::note_edit();
        }
        Edit::Tempo => {
            app.tempo_bpm = 100.0 + (k % 40) as f32;
            crate::edit_history::note_edit();
        }
        Edit::LoadPad => {
            let wav = song.pad_wavs[song.pad_next % song.pad_wavs.len()]
                .display()
                .to_string();
            song.pad_next += 1;
            let track = app.tracks[song.kit].track.clone();
            assert!(drumkit_ui::load_pad(&track, k % 4, &wav));
        }
        Edit::Nothing => {}
    }
}

// ---------------------------------------------------------------------------------------
// Today's folder

/// (length, mtime ns, inode) per file: a rewrite changes the last two.
type Snap = BTreeMap<String, (u64, i64, u64)>;

fn walk(dir: &Path, f: &mut dyn FnMut(&Path, &std::fs::Metadata)) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let Ok(meta) = entry.metadata() else { continue };
        if meta.is_dir() {
            walk(&entry.path(), f);
        } else {
            f(&entry.path(), &meta);
        }
    }
}

fn snapshot(dir: &Path) -> Snap {
    let mut snap = Snap::new();
    walk(dir, &mut |path, meta| {
        let rel = path.strip_prefix(dir).unwrap().display().to_string();
        if !rel.starts_with("versions/") {
            snap.insert(
                rel,
                (
                    meta.len(),
                    meta.mtime_nsec() + meta.mtime() * 1_000_000_000,
                    meta.ino(),
                ),
            );
        }
    });
    snap
}

fn folder_bytes(dir: &Path) -> u64 {
    let mut total = 0;
    walk(dir, &mut |_, meta| total += meta.len());
    total
}

fn version_names(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir.join("versions"))
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect()
}

#[derive(Default, Clone, Copy)]
struct Written {
    bytes: u64,
    files: usize,
    version_bytes: u64,
    secs: f64,
    saves: usize,
}

/// One save of `tier`: the files whose bytes changed, the versions it made, the wall time.
fn timed_save(song: &mut Song, tier: SaveTier) -> (Written, Vec<(String, u64)>) {
    let before = snapshot(&song.dir);
    let versions = version_names(&song.dir);
    let start = Instant::now();
    song.app.save_project(tier).expect("save");
    let secs = start.elapsed().as_secs_f64();
    let after = snapshot(&song.dir);
    let mut w = Written {
        secs,
        saves: 1,
        ..Default::default()
    };
    let mut changed = Vec::new();
    for (path, meta) in &after {
        if before.get(path) != Some(meta) {
            w.bytes += meta.0;
            w.files += 1;
            changed.push((path.clone(), meta.0));
        }
    }
    for name in version_names(&song.dir) {
        if !versions.contains(&name) {
            w.version_bytes += folder_bytes(&song.dir.join("versions").join(name));
        }
    }
    (w, changed)
}

fn today_per_edit(song: &mut Song, label: &str, tiers: &[SaveTier]) {
    for &tier in tiers {
        for edit in EDITS {
            let (mut bytes, mut files, mut times, mut vers) = (vec![], vec![], vec![], vec![]);
            for _ in 0..7 {
                song.app.save_project(SaveTier::Full).expect("settle");
                apply(song, edit);
                let (w, _) = timed_save(song, tier);
                bytes.push(w.bytes as f64);
                files.push(w.files as f64);
                times.push(w.secs * 1000.0);
                vers.push(w.version_bytes as f64);
            }
            let (b, _) = median_worst(&mut bytes);
            let (f, _) = median_worst(&mut files);
            let (v, _) = median_worst(&mut vers);
            let (t, worst) = median_worst(&mut times);
            println!(
                "[bench] today {label} {tier:?} {edit:?}: bytes {b:.0}, files {f:.0}, version bytes {v:.0}, ms median {t:.1}, worst {worst:.1}"
            );
        }
    }
}

// ---------------------------------------------------------------------------------------
// The planned format, modelled

fn pick(obj: &Value, keys: &[&str]) -> Value {
    let mut out = serde_json::Map::new();
    for key in keys {
        if let Some(v) = obj.get(*key) {
            out.insert((*key).to_string(), v.clone());
        }
    }
    Value::Object(out)
}

fn state_paths(v: &Value, out: &mut Vec<String>) {
    match v {
        Value::Object(m) => {
            if let Some(Value::String(s)) = m.get("state_path") {
                out.push(s.clone());
            }
            m.values().for_each(|x| state_paths(x, out));
        }
        Value::Array(a) => a.iter().for_each(|x| state_paths(x, out)),
        _ => {}
    }
}

fn replace_state_paths(v: &mut Value, f: &dyn Fn(&str) -> String) {
    match v {
        Value::Object(m) => {
            if let Some(Value::String(s)) = m.get_mut("state_path") {
                *s = f(s);
            }
            m.values_mut().for_each(|x| replace_state_paths(x, f));
        }
        Value::Array(a) => a.iter_mut().for_each(|x| replace_state_paths(x, f)),
        _ => {}
    }
}

fn to_bytes(v: &Value) -> Vec<u8> {
    serde_json::to_vec_pretty(v).unwrap()
}

/// The pieces of section 4 for a project tree whose `state_path`s are already content names.
fn pieces(root: &Value, dir: &Path) -> BTreeMap<String, Vec<u8>> {
    let mut out = BTreeMap::new();
    let mut song = pick(root, SONG_KEYS);
    song["format"] = json!(1);
    out.insert("song.json".to_string(), to_bytes(&song));
    out.insert(
        "master/master.json".to_string(),
        to_bytes(&pick(root, MASTER_KEYS)),
    );
    for (order, track) in root["tracks"].as_array().into_iter().flatten().enumerate() {
        let id = track["id"].as_u64().unwrap();
        out.insert(
            format!("tracks/{id}/sound.json"),
            to_bytes(&pick(track, SOUND_KEYS)),
        );
        let mut lane = pick(track, LANE_KEYS);
        lane["order_key"] = json!(order as f64);
        out.insert(format!("tracks/{id}/lane.json"), to_bytes(&lane));
    }
    for clip in root["midi_library"].as_array().into_iter().flatten() {
        let id = clip["id"].as_u64().unwrap();
        out.insert(format!("clips/{id}.json"), to_bytes(clip));
        let mid = std::fs::read(dir.join(clip["midi_file"].as_str().unwrap())).unwrap();
        out.insert(format!("clips/{id}.mid"), mid);
    }
    for (prefix, key) in [("a", "automation_library"), ("s", "sample_library")] {
        for clip in root[key].as_array().into_iter().flatten() {
            let id = clip["id"].as_u64().unwrap();
            out.insert(format!("clips/{prefix}{id}.json"), to_bytes(clip));
        }
    }
    out
}

/// Today's project tree (what the pieces hold together) with every state path left as it is.
fn project_value(dir: &Path) -> Value {
    use crate::project::pieces::ClipBody;
    fn object<T: serde::Serialize>(piece: &T) -> serde_json::Map<String, Value> {
        match serde_json::to_value(piece).unwrap() {
            Value::Object(map) => map,
            other => panic!("a piece is an object, not {other}"),
        }
    }
    let saved = project::pieces::read_pieces(dir, &mut LoadWarnings::default()).unwrap();
    let mut root = object(&saved.song);
    root.extend(object(&saved.master));
    root.extend(object(&saved.machine));
    let mut lanes: Vec<_> = saved.lanes.iter().collect();
    lanes.sort_by(|a, b| a.order.cmp(&b.order));
    let tracks = lanes.iter().map(|lane| {
        let mut track = object(saved.sounds.iter().find(|s| s.id == lane.id).unwrap());
        track.extend(object(lane));
        Value::Object(track)
    });
    root.insert("tracks".into(), tracks.collect());
    for clip in &saved.clips {
        let key = match clip.body {
            ClipBody::Midi(_) => "midi_library",
            ClipBody::Sample(_) => "sample_library",
            ClipBody::Automation(_) => "automation_library",
        };
        let list = root.entry(key).or_insert_with(|| json!([]));
        list.as_array_mut().unwrap().push(object(&clip.body).into());
    }
    Value::Object(root)
}

#[derive(Clone, Copy)]
enum Rule {
    /// A state file is written once its plugin has been quiet for `REST_SECS`, or on stop.
    AtRest,
    /// A state file is written at every save that finds its content changed.
    EveryAutosave,
}

struct State {
    seen: [u8; 32],
    size: usize,
    changed_at: f64,
    written: Option<[u8; 32]>,
}

struct Planned {
    rule: Rule,
    dir: PathBuf,
    root: Value,
    states: HashMap<String, State>,
    pieces: BTreeMap<String, [u8; 32]>,
    /// (file name, bytes) of every file the model wrote, in order.
    log: Vec<(String, usize)>,
}

impl Planned {
    fn new(rule: Rule, dir: &Path) -> Self {
        Self {
            rule,
            dir: dir.to_path_buf(),
            root: Value::Null,
            states: HashMap::new(),
            pieces: BTreeMap::new(),
            log: Vec::new(),
        }
    }

    fn write_state(&mut self, path: &str) {
        let s = self.states.get_mut(path).unwrap();
        s.written = Some(s.seen);
        self.log.push((format!("state {path}"), s.size));
    }

    /// The song was saved by today's code at time `now`.
    fn after_save(&mut self, now: f64) {
        self.root = project_value(&self.dir);
        let mut paths = Vec::new();
        state_paths(&self.root, &mut paths);
        for path in paths {
            let bytes = std::fs::read(self.dir.join(&path)).unwrap_or_default();
            let h = sha(&bytes);
            let s = self.states.entry(path.clone()).or_insert(State {
                seen: h,
                size: bytes.len(),
                changed_at: now,
                written: None,
            });
            if s.seen != h {
                (s.seen, s.size, s.changed_at) = (h, bytes.len(), now);
            }
            let dirty = s.written != Some(s.seen);
            if dirty && (s.written.is_none() || matches!(self.rule, Rule::EveryAutosave)) {
                self.write_state(&path);
            }
        }
        self.rebuild();
    }

    /// Time passes with no save: a plugin that has rested long enough gets its state written.
    fn tick(&mut self, now: f64) {
        if !matches!(self.rule, Rule::AtRest) {
            return;
        }
        let due: Vec<String> = self
            .states
            .iter()
            .filter(|(_, s)| s.written != Some(s.seen) && now - s.changed_at >= REST_SECS)
            .map(|(p, _)| p.clone())
            .collect();
        for path in &due {
            self.write_state(path);
        }
        if !due.is_empty() {
            self.rebuild();
        }
    }

    /// "On stop": every changed state is written.
    fn flush(&mut self) {
        let dirty: Vec<String> = self
            .states
            .iter()
            .filter(|(_, s)| s.written != Some(s.seen))
            .map(|(p, _)| p.clone())
            .collect();
        for path in &dirty {
            self.write_state(path);
        }
        if !dirty.is_empty() {
            self.rebuild();
        }
    }

    fn rebuild(&mut self) {
        let mut root = self.root.clone();
        let named: HashMap<String, String> = self
            .states
            .iter()
            .map(|(p, s)| {
                let h = s.written.map(|h| hex8(&h)).unwrap_or_default();
                (
                    p.clone(),
                    format!("{}-{h}.state", p.rsplit('/').next().unwrap()),
                )
            })
            .collect();
        replace_state_paths(&mut root, &|p| named.get(p).cloned().unwrap_or_default());
        for (name, bytes) in pieces(&root, &self.dir) {
            let h = sha(&bytes);
            if self.pieces.insert(name.clone(), h) != Some(h) {
                self.log.push((name, bytes.len() + HEADER_BYTES));
            }
        }
    }

    fn take_log(&mut self) -> Vec<(String, usize)> {
        std::mem::take(&mut self.log)
    }
}

fn describe(log: &[(String, usize)]) -> String {
    let bytes: usize = log.iter().map(|(_, b)| b).sum();
    let names: Vec<String> = log
        .iter()
        .map(|(n, _)| {
            // Short form: the folder id is noise.
            n.rsplit('/')
                .take(2)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .collect::<Vec<_>>()
                .join("/")
        })
        .collect();
    format!("files {}, bytes {bytes} [{}]", log.len(), names.join(", "))
}

fn planned_per_edit(song: &mut Song, label: &str) {
    for edit in EDITS {
        let mut out = Vec::new();
        for _ in 0..3 {
            song.app.save_project(SaveTier::Full).expect("settle");
            let mut at_rest = Planned::new(Rule::AtRest, &song.dir);
            let mut every = Planned::new(Rule::EveryAutosave, &song.dir);
            at_rest.after_save(0.0);
            every.after_save(0.0);
            at_rest.take_log();
            every.take_log();
            apply(song, edit);
            song.app.save_project(SaveTier::Full).expect("save");
            at_rest.after_save(10.0);
            every.after_save(10.0);
            let now = at_rest.take_log();
            at_rest.tick(10.0 + REST_SECS);
            out.push((now, at_rest.take_log(), every.take_log()));
        }
        let (now, rest, every) = &out[2];
        println!(
            "[bench] planned {label} {edit:?} P19 at save: {}",
            describe(now)
        );
        println!(
            "[bench] planned {label} {edit:?} P19 after the rest: {}",
            describe(rest)
        );
        println!(
            "[bench] planned {label} {edit:?} state at every autosave: {}",
            describe(every)
        );
    }
}

// ---------------------------------------------------------------------------------------
// The modelled hour

fn lcg(seed: &mut u64) -> f64 {
    *seed = seed
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    (*seed >> 33) as f64 / (1u64 << 31) as f64
}

/// 600 edits in 360 actions over about an hour: 60 knob gestures of 5 moves, 150 note edits,
/// 60 clip moves, 30 fader moves, 30 clip adds, 20 pad loads, 10 tempo changes.
fn hour_schedule() -> Vec<(f64, Edit)> {
    let mut seed = 7;
    let mut actions: Vec<(Edit, usize)> = Vec::new();
    for (edit, n, per) in [
        (Edit::Knob, 60, 5),
        (Edit::Note, 150, 1),
        (Edit::MoveClip, 60, 1),
        (Edit::Fader, 30, 1),
        (Edit::AddClip, 30, 1),
        (Edit::LoadPad, 20, 1),
        (Edit::Tempo, 10, 1),
    ] {
        actions.extend(std::iter::repeat_n((edit, per), n));
    }
    for i in (1..actions.len()).rev() {
        actions.swap(i, (lcg(&mut seed) * (i + 1) as f64) as usize % (i + 1));
    }
    let mut t = 0.0;
    let mut raw = Vec::new();
    for (edit, per) in &actions {
        t += 2.0 + lcg(&mut seed) * 16.0;
        raw.push((t, *edit, *per));
    }
    let scale = 3500.0 / t;
    let mut out = Vec::new();
    for (t, edit, per) in raw {
        for j in 0..per {
            out.push((t * scale + j as f64 * 0.4, edit));
        }
    }
    out
}

#[derive(Default)]
struct HourTotals {
    today: Written,
    today_kinds: BTreeMap<String, (usize, u64)>,
}

fn kind_of(name: &str) -> &'static str {
    match name {
        n if n.starts_with("state ") => "state files",
        n if n.ends_with("sound.json") => "sound",
        n if n.ends_with("lane.json") => "lane",
        n if n.ends_with(".mid") => "clip .mid",
        n if n.starts_with("clips/") => "clip json",
        _ => "song/master",
    }
}

fn run_hour(root: &Path, tag: &str, playing: bool) {
    let mut song = build_song(root, tag, false);
    let mut totals = HourTotals::default();
    let mut p19 = Planned::new(Rule::AtRest, &song.dir);
    let mut worst = Planned::new(Rule::EveryAutosave, &song.dir);
    p19.after_save(0.0);
    worst.after_save(0.0);
    p19.take_log();
    worst.take_log();
    let tier = if playing {
        SaveTier::Model
    } else {
        SaveTier::Full
    };
    let schedule = hour_schedule();
    let mut next = 0;
    let mut now = 0.0;
    song.app.ui_time = 0.0;
    while now < 3700.0 {
        now += 0.25;
        song.app.ui_time = now;
        while next < schedule.len() && schedule[next].0 <= now {
            apply(&mut song, schedule[next].1);
            next += 1;
        }
        let pair = song.app.change_pair();
        song.app.save.autosave.note_change(now, pair);
        let due = song.app.save.autosave.due(now, pair, playing, false);
        if due.is_some() {
            let (w, changed) = timed_save(&mut song, tier);
            for (path, bytes) in changed {
                let kind = path.split('/').next().unwrap().to_string();
                let e = totals.today_kinds.entry(kind).or_default();
                e.0 += 1;
                e.1 += bytes;
            }
            totals.today.bytes += w.bytes;
            totals.today.files += w.files;
            totals.today.secs += w.secs;
            totals.today.version_bytes += w.version_bytes;
            totals.today.saves += 1;
            p19.after_save(now);
            worst.after_save(now);
        }
        p19.tick(now);
    }
    p19.flush();
    worst.flush();
    let mode = if playing {
        "Model tier (playing)"
    } else {
        "Full tier (stopped)"
    };
    let t = &totals.today;
    println!(
        "[bench] hour today {mode}: saves {}, files {}, bytes {}, version bytes {}, seconds saving {:.2}",
        t.saves, t.files, t.bytes, t.version_bytes, t.secs
    );
    for (kind, (files, bytes)) in &totals.today_kinds {
        println!("[bench]   today {mode} {kind}/: files {files}, bytes {bytes}");
    }
    for (name, rule) in [
        ("P19 at rest", &mut p19),
        ("state at every autosave", &mut worst),
    ] {
        let log = rule.take_log();
        let mut kinds: BTreeMap<&str, (usize, usize)> = BTreeMap::new();
        for (n, b) in &log {
            let e = kinds.entry(kind_of(n)).or_default();
            e.0 += 1;
            e.1 += b;
        }
        let bytes: usize = log.iter().map(|(_, b)| b).sum();
        println!(
            "[bench] hour planned {mode} {name}: files {}, bytes {bytes}",
            log.len()
        );
        for (kind, (files, bytes)) in kinds {
            println!("[bench]   planned {mode} {name} {kind}: files {files}, bytes {bytes}");
        }
    }
}

// ---------------------------------------------------------------------------------------
// Per-frame bounds

fn timed_runs(runs: usize, mut f: impl FnMut()) -> (f64, f64) {
    let mut v: Vec<f64> = (0..runs)
        .map(|_| {
            let start = Instant::now();
            f();
            ms(start.elapsed())
        })
        .collect();
    median_worst(&mut v)
}

fn hash_bounds(song: &Song) {
    let root = project_value(&song.dir);
    let all = pieces(&root, &song.dir);
    let total: usize = all.values().map(Vec::len).sum();
    let (m, w) = timed_runs(9, || {
        for bytes in all.values() {
            std::hint::black_box(sha(bytes));
        }
    });
    println!(
        "[bench] hash all {} pieces ({total} bytes, SHA-256 only): ms median {m:.3}, worst {w:.3}",
        all.len()
    );
    let (m, w) = timed_runs(9, || {
        for bytes in pieces(&root, &song.dir).values() {
            std::hint::black_box(sha(bytes));
        }
    });
    println!(
        "[bench] build and hash all pieces from the project tree: ms median {m:.3}, worst {w:.3}"
    );
    for (what, name) in [("one Sound", "sound.json"), ("one Lane", "lane.json")] {
        let (key, bytes) = all
            .iter()
            .filter(|(k, _)| k.ends_with(name))
            .max_by_key(|(_, b)| b.len())
            .unwrap();
        let (m, w) = timed_runs(9, || {
            std::hint::black_box(sha(bytes));
        });
        println!(
            "[bench] hash {what} (largest, {key}, {} bytes): ms median {m:.4}, worst {w:.4}",
            bytes.len()
        );
        let id: u64 = key.split('/').nth(1).unwrap().parse().unwrap();
        let track = root["tracks"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == id)
            .unwrap();
        let keys = if name == "sound.json" {
            SOUND_KEYS
        } else {
            LANE_KEYS
        };
        let (m, w) = timed_runs(9, || {
            std::hint::black_box(sha(&to_bytes(&pick(track, keys))));
        });
        println!("[bench] pick, serialise and hash {what}: ms median {m:.4}, worst {w:.4}");
    }
    let mut biggest = (String::new(), 0);
    let mut path_bytes = Vec::new();
    walk(&song.dir.join("plugins"), &mut |p, meta| {
        if meta.len() as usize > biggest.1 {
            biggest = (p.display().to_string(), meta.len() as usize);
            path_bytes = std::fs::read(p).unwrap();
        }
    });
    let (m, w) = timed_runs(9, || {
        std::hint::black_box(sha(&path_bytes));
    });
    println!(
        "[bench] hash the largest state file ({} bytes): ms median {m:.3}, worst {w:.3}",
        biggest.1
    );
}

fn poll_bounds(root: &Path) {
    let tree = root.join("poll_tree");
    let mut files = 0;
    let mut make = |sub: String, n: usize, ext: &str| {
        let dir = tree.join(&sub);
        std::fs::create_dir_all(&dir).unwrap();
        for i in 0..n {
            std::fs::write(dir.join(format!("f{i}.{ext}")), b"").unwrap();
        }
        files += n;
    };
    for t in 0..60 {
        make(format!("tracks/{t}"), 5, "json");
    }
    make("clips".into(), 700, "json");
    make("samples".into(), 970, "wav");
    make("locks".into(), 5, "json");
    make("people".into(), 5, "json");
    let (first, _) = timed_runs(1, || {
        walk(&tree, &mut |_, _| {});
    });
    let (m, w) = timed_runs(9, || {
        walk(&tree, &mut |_, meta| {
            std::hint::black_box(meta.len());
        });
    });
    println!("[bench] poll: read_dir + metadata over {files} files: first walk after creating them ms {first:.2}; warm ms median {m:.2}, worst {w:.2}");
    let (m, w) = timed_runs(9, || {
        for sub in ["locks", "people"] {
            walk(&tree.join(sub), &mut |_, meta| {
                std::hint::black_box(meta.len());
            });
        }
    });
    println!("[bench] poll: locks/ and people/ only (10 files): ms median {m:.3}, worst {w:.3}");
}

// ---------------------------------------------------------------------------------------

fn plugin_sizes(song: &Song) {
    let root = project_value(&song.dir);
    let mut by_name: BTreeMap<String, Vec<u64>> = BTreeMap::new();
    fn collect(v: &Value, dir: &Path, out: &mut BTreeMap<String, Vec<u64>>) {
        match v {
            Value::Object(m) => {
                if let (Some(Value::String(path)), Some(Value::String(name))) =
                    (m.get("state_path"), m.get("display_name"))
                {
                    let len = std::fs::metadata(dir.join(path))
                        .map(|m| m.len())
                        .unwrap_or(0);
                    out.entry(name.clone()).or_default().push(len);
                }
                m.values().for_each(|x| collect(x, dir, out));
            }
            Value::Array(a) => a.iter().for_each(|x| collect(x, dir, out)),
            _ => {}
        }
    }
    collect(&root, &song.dir, &mut by_name);
    for (name, mut sizes) in by_name {
        sizes.sort();
        println!(
            "[bench] state size {name}: instances {}, min {}, max {} bytes",
            sizes.len(),
            sizes[0],
            sizes[sizes.len() - 1]
        );
    }
}

fn describe_song(song: &Song, label: &str) {
    let json = std::fs::metadata(song.dir.join("song.json")).unwrap().len();
    let mut states = 0;
    walk(&song.dir.join("plugins"), &mut |_, meta| {
        states += meta.len()
    });
    let mut midi = 0;
    walk(&song.dir.join("midi"), &mut |_, meta| midi += meta.len());
    println!(
        "[bench] {label}: {} tracks, song.json {json} bytes, plugin states {states}, midi {midi}, folder total {} bytes ({} files), third-party plugin: {}",
        song.app.tracks.len(),
        folder_bytes(&song.dir),
        snapshot(&song.dir).len(),
        song.third_party.as_deref().unwrap_or("none (Sforzando is installed only as a standalone under /opt/Plogue; no loadable plugin)")
    );
}

#[test]
#[ignore]
fn bench_project_writes() {
    crate::settings::with_temp_config_home(|| {
        let root = TestDir::new("slim_write_volume");

        let mut sketch = build_song(&root, "sketch", true);
        describe_song(&sketch, "sketch");
        today_per_edit(&mut sketch, "sketch", &[SaveTier::Full]);
        planned_per_edit(&mut sketch, "sketch");
        drop(sketch);

        let mut song = build_song(&root, "big", false);
        describe_song(&song, "song");
        plugin_sizes(&song);
        today_per_edit(
            &mut song,
            "song",
            &[SaveTier::Model, SaveTier::Full, SaveTier::Manual],
        );
        planned_per_edit(&mut song, "song");
        hash_bounds(&song);
        drop(song);
        poll_bounds(&root);

        run_hour(&root, "hour_full", false);
        run_hour(&root, "hour_model", true);
    });
}
