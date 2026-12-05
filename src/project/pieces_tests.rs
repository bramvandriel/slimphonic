//! The piece split: every field has one home, the join is exact, bytes and hashes are stable,
//! and bad input is refused with one warning.

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::pieces::*;
use super::ProjectFile;
use crate::load_safety::LoadWarnings;
use test_tmp::TestDir;

fn placement(start: f64) -> Value {
    json!({"start_beat": start, "trim_start": 0.5, "length": 4.0})
}

fn plugin(name: &str, state: &str) -> Value {
    json!({
        "source": {"format": "Clap", "plugin_path": "/p/x.clap", "plugin_id": "x.y"},
        "display_name": name,
        "params": [["Cutoff", 0.25], ["Drive", 0.75]],
        "state_path": state,
    })
}

/// The state file a track's slot `n` is saved as: in the track's folder, named by `n` as its hash.
fn state_path(track_id: u64, n: u64) -> String {
    format!("tracks/{track_id}/{n:064x}.clapstate")
}

fn slot(id: u64, state: &str) -> Value {
    json!({"id": id, "plugin": plugin("Fx", state), "bypassed": true,
           "sidechain_source_track_id": 2, "midi_source_track_id": 3})
}

fn height(state: &str) -> Value {
    json!({"state": state, "expanded_multiple": 2.5})
}

/// A track with every field set to something other than its default; kinds tweak it.
fn track(id: u64, kind: &str) -> Value {
    // Three macros: one `json!` of this size passes the compiler's recursion limit.
    let mut track = json!({
        "id": id, "parent_id": 1, "linked_to": 2,
        "midi_claims": [{"device": "Pad:1"}],
        "height": height("expanded"), "folded": true, "height_before_fold": height("standard"),
        "name": format!("Track {id}"), "color": "#12abef",
        "input_volume": 81.0, "input_pan": 31.0, "output_volume": 76.0, "pan": 41.0,
        "muted": true, "solo": true, "kind": kind,
        "midi_instances": [{"id": 11, "midi_id": 100, "placement": placement(0.0)}],
        "sample_instances": [{
            "id": 12, "sample_id": 200, "placement": placement(8.0),
            "fade_in": {"manual_secs": 0.25, "curve": -0.5},
            "fade_out": {"manual_secs": null, "curve": null},
            "gain_db": -3.5, "stretch": {"ratio": 1.2}}],
    });
    track.as_object_mut().unwrap().extend(
        json!({
            "automation_targets": [{"name": "Volume", "target": {
                "owner_kind": "TrackStrip", "track_id": 1, "control": "volume"}}],
            "automation_instances": [{"id": 13, "clip_id": 300, "placement": placement(2.0)}],
            "instrument": {"kind": "Plugin", "plugin": plugin("Synth", &state_path(id, 1)),
                           "sample_path": "samples/kick.wav"},
            "effects": [slot(5, &state_path(id, 5))], "effects_off": true,
            "midi_effects": [slot(6, &state_path(id, 6))], "midi_effects_off": true,
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    track.as_object_mut().unwrap().extend(
        json!({
        "route_targets": [{"target": {"kind": "Master"}, "gain": 90.0},
                          {"target": {"kind": "Track", "track_id": 1}, "gain": 60.0}],
        "audio_input": {"kind": "Bound", "source_id": "alsa_input.x", "source_channels": 4,
                        "source_name": "M4", "channels": {"kind": "Stereo", "left": 0, "right": 1},
                        "display_name": "M4 1+2"},
        "hardware": {"kind": "output", "signal": "audio",
                     "port": {"kind": "Audio", "device": "hw:1", "ports": ["a", "b"]}},
        "returns_from": 4,
        "latency_base_frames": 480, "latency_trim": 0.5, "latency_measured_for": 4,
        "groovebox": {"length": 16, "rows": 2, "selected": 1, "name": "Beat", "slots": [
            {"rows": [{"note_length": 2, "offset_pct": 10, "velocity": 100,
                       "steps": [100, 0, 90, 0], "pitch": [1, 0, 0, 0], "pan": [0, 2, 0, 0]}]}]},
        "frozen": {"render": 3, "tap": "wet", "start_beat": 0.0, "frames": 96000,
                   "sample_rate": 48000, "meter_denominator": 4, "song_end_beats": 32.0,
                   "song_end_secs": 16.0, "stale": false},
    })
        .as_object()
        .unwrap()
        .clone(),
    );
    track
}

fn schrittmacher_row(note: u8) -> Value {
    json!({"note": note, "rate": "1/16", "length": 1, "velocity": 100, "offset_pct": 0,
           "steps": [100, 0, 0, 0, 100, 0, 0, 0, 100, 0, 0, 0, 100, 0, 0, 0],
           "pitch": [0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 12], "pan": []})
}

fn automation_clip(id: u64, domain: &str, mode: &str) -> Value {
    json!({"id": id, "name": format!("Clip {id}"), "domain": domain, "mode": mode,
           "points": [{"id": 1, "time_beats": 0.0, "value": 0.0, "tension": 0.0},
                      {"id": 2, "time_beats": 4.0, "value": 100.0, "tension": 0.5}],
           "length_beats": 4.0, "generator": null})
}

/// Every track kind, every library kind, a generator clip, a tempo row and a signature change.
fn rich() -> ProjectFile {
    let kinds = [
        "instrument",
        "bus",
        "sample",
        "recording",
        "automation",
        "group",
    ];
    let tracks: Vec<Value> = kinds
        .iter()
        .enumerate()
        .map(|(i, kind)| track(10 + i as u64, kind))
        .collect();
    serde_json::from_value(json!({
        "daw_version": super::DAW_VERSION, "revision": 0,
        "project_name": "Rich", "tempo_bpm": 128.0, "time_sig_num": 7, "time_sig_den": 8,
        "grid_division": 32, "snap_enabled": false, "declick_clip_edges": false, "swing": 62.0,
        "key": {"root": 9, "scale": "dorian"},
        "count_in": {"on_record": false, "on_play": true, "bars": 2},
        "follow": "smooth", "loop_range": {"start": 4.0, "end": 12.0},
        "master_volume": 90.0, "master_pan": 55.0,
        "midi_library": [
            {"id": 150, "name": "Bass", "midi_file": "clips/150.mid",
             "automation_lanes": [{"target": {"kind": "Cc", "number": 74},
                                   "instances": [{"id": 1, "clip_id": 300, "placement": placement(0.0)}]}],
             "generator": {"kind": "Schrittmacher", "phase": "clip-start", "mode": "pulse",
                           "rows": [schrittmacher_row(36), schrittmacher_row(38)]},
             "note_expressions": [], "skips_midi_effects": true, "pitch_view": "scale"},
            {"id": 100, "name": "Plain", "midi_file": "clips/100.mid",
             "automation_lanes": [], "generator": null}],
        "sample_library": [{"id": 200, "name": "Kick", "color": "#00ff00",
                            "path": "samples/kick.wav", "natural_length_secs": 2.0,
                            "tempo_bpm": 100.0}],
        "automation_library": [automation_clip(302, "tempo", "add"),
                               automation_clip(300, "knob", "absolute"),
                               automation_clip(301, "tempo", "absolute")],
        "tempo_row": {"shown": true, "height": height("collapsed"),
                      "instances": [{"id": 20, "clip_id": 301, "placement": placement(0.0)},
                                    {"id": 21, "clip_id": 302, "placement": placement(16.0)}]},
        "master_effects": [slot(7, "master/0000000000000000000000000000000000000000000000000000000000000007.clapstate")], "master_effects_off": true,
        "tracks": tracks,
        "links": [{"device": "Pad:1", "channel": 0, "cc": 74, "mode": "absolute",
                   "mode_overridden": true,
                   "target": {"name": "Volume", "target": {
                       "owner_kind": "TrackStrip", "track_id": 10, "control": "volume"}}}],
        "samples_choice": "collect",
    }))
    .expect("the fixture matches the schema")
}

/// The pieces of `file`, cut by field name: a piece's fields are the project file's own, but a
/// bound input and a hardware port go to the machine, and the tempo clips into the Song.
pub(super) fn pieces_of(file: &ProjectFile, project_id: u64) -> Pieces {
    fn cut<T: serde::de::DeserializeOwned>(from: &Value, keys: &[&str], extra: Value) -> T {
        // Keys the project file leaves out when empty (a serde default there) read as empty.
        let mut piece: serde_json::Map<String, Value> =
            json!({"midi_effects": [], "midi_effects_off": false, "latency_base_frames": 0, "latency_trim": 0.0})
                .as_object()
                .unwrap()
                .clone();
        piece.extend(
            keys.iter()
                .filter_map(|k| Some((k.to_string(), from.get(*k)?.clone()))),
        );
        piece.extend(extra.as_object().unwrap().clone());
        serde_json::from_value(Value::Object(piece)).unwrap()
    }
    let whole = serde_json::to_value(file).unwrap();
    let clip = |index: usize, kind: &str, body: &Value| -> Clip {
        let order = order_key(index);
        let body = json!({"clip_kind": kind})
            .as_object()
            .unwrap()
            .iter()
            .chain(body.as_object().unwrap())
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        serde_json::from_value(json!({"order": order, "body": Value::Object(body)})).unwrap()
    };
    let list = |key: &str| whole[key].as_array().unwrap().clone();
    let mut clips = Vec::new();
    let mut tempo_clips = Vec::new();
    for (i, c) in list("midi_library").iter().enumerate() {
        clips.push(clip(i, "Midi", c));
    }
    for (i, c) in list("sample_library").iter().enumerate() {
        clips.push(clip(i, "Sample", c));
    }
    for (i, c) in list("automation_library").iter().enumerate() {
        let placed = clip(i, "Automation", c);
        if c["domain"] == "tempo" {
            tempo_clips.push(placed)
        } else {
            clips.push(placed)
        }
    }
    let row = &whole["tempo_row"];
    let (mut sounds, mut lanes) = (Vec::new(), Vec::new());
    let mut machines: Vec<TrackMachine> = Vec::new();
    for (i, t) in list("tracks").iter().enumerate() {
        let (mut hardware, mut audio_input) = (t["hardware"].clone(), t["audio_input"].clone());
        let port = hardware
            .get_mut("port")
            .map(Value::take)
            .unwrap_or_default();
        let bound = (audio_input["kind"] == "Bound")
            .then(|| std::mem::replace(&mut audio_input, json!({"kind": "None"})));
        sounds.push(cut(
            t,
            &[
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
                "returns_from",
                "groovebox",
            ],
            json!({"audio_input": audio_input, "hardware": hardware}),
        ));
        lanes.push(cut(
            t,
            &[
                "id",
                "name",
                "color",
                "parent_id",
                "linked_to",
                "midi_instances",
                "sample_instances",
                "automation_targets",
                "automation_instances",
            ],
            json!({"order": order_key(i)}),
        ));
        machines.push(cut(
            t,
            &[
                "id",
                "midi_claims",
                "height",
                "folded",
                "height_before_fold",
                "solo",
                "latency_base_frames",
                "latency_trim",
                "latency_measured_for",
                "frozen",
            ],
            json!({"hardware_port": port, "audio_input_bound": bound}),
        ));
    }
    Pieces {
        song: cut(
            &whole,
            &[
                "project_name",
                "tempo_bpm",
                "time_sig_num",
                "time_sig_den",
                "swing",
                "key",
                "declick_clip_edges",
                "samples_choice",
            ],
            json!({"format_version": FORMAT_VERSION, "project_id": project_id, "tempo_instances": row.get("instances").cloned().unwrap_or(json!([])), "tempo_clips": tempo_clips}),
        ),
        master: cut(
            &whole,
            &[
                "master_effects",
                "master_effects_off",
                "master_volume",
                "master_pan",
            ],
            json!({}),
        ),
        sounds,
        lanes,
        clips,
        machine: cut(
            &whole,
            &[
                "grid_division",
                "snap_enabled",
                "count_in",
                "follow",
                "loop_range",
                "links",
            ],
            json!({"tempo_row": row.get("shown").map(|shown| json!({"shown": shown, "height": row["height"]})), "tracks": machines}),
        ),
    }
}

fn json_of(file: &ProjectFile) -> String {
    serde_json::to_string_pretty(file).unwrap()
}

fn joined(pieces: Pieces) -> ProjectFile {
    let mut warnings = LoadWarnings::default();
    let file = join(pieces, &mut warnings);
    assert!(warnings.into_list().is_empty());
    file
}

#[test]
fn a_joined_project_equals_the_one_its_pieces_were_cut_from() {
    let pieces = pieces_of(&rich(), 77);
    assert_eq!(json_of(&joined(pieces)), json_of(&rich()));
}

#[test]
fn the_same_project_serialises_to_the_same_bytes_twice() {
    let bytes = |pieces: &Pieces| -> Vec<Vec<u8>> {
        let none = BTreeMap::new;
        let mut all = vec![encode(&pieces.song, none()).unwrap()];
        all.push(encode(&pieces.master, none()).unwrap());
        all.extend(pieces.sounds.iter().map(|p| encode(p, none()).unwrap()));
        all.extend(pieces.lanes.iter().map(|p| encode(p, none()).unwrap()));
        all.extend(pieces.clips.iter().map(|p| encode(p, none()).unwrap()));
        all
    };
    let (a, b) = (pieces_of(&rich(), 1), pieces_of(&rich(), 1));
    assert_eq!(bytes(&a), bytes(&b));
}

#[test]
fn a_piece_hash_changes_only_when_its_piece_changes() {
    let hashes = |pieces: &Pieces| -> Vec<String> {
        let mut all = vec![sha256_hex(&encode(&pieces.song, BTreeMap::new()).unwrap())];
        all.push(sha256_hex(
            &encode(&pieces.master, BTreeMap::new()).unwrap(),
        ));
        for s in &pieces.sounds {
            all.push(sha256_hex(&encode(s, BTreeMap::new()).unwrap()));
        }
        for l in &pieces.lanes {
            all.push(sha256_hex(&encode(l, BTreeMap::new()).unwrap()));
        }
        for c in &pieces.clips {
            all.push(sha256_hex(&encode(c, BTreeMap::new()).unwrap()));
        }
        all
    };
    let before = hashes(&pieces_of(&rich(), 1));
    let mut moved = pieces_of(&rich(), 1);
    moved.sounds[2].output_volume = 12.0;
    let after = hashes(&moved);
    let changed: Vec<usize> = (0..before.len())
        .filter(|&i| before[i] != after[i])
        .collect();
    // Song, Master, then the sounds: the third sound sits at index 2 + 2.
    assert_eq!(changed, vec![4]);
    assert_eq!(before[0].len(), 64);
    assert!(before[0]
        .bytes()
        .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)));
}

#[test]
fn a_manifest_changes_its_pieces_hash() {
    let pieces = pieces_of(&rich(), 1);
    let plain = encode(&pieces.master, BTreeMap::new()).unwrap();
    let named = encode(
        &pieces.master,
        BTreeMap::from([("0a1b.clapstate".to_string(), sha256_hex(b"state"))]),
    )
    .unwrap();
    assert_ne!(sha256_hex(&plain), sha256_hex(&named));
}

#[test]
fn a_truncated_piece_is_refused_with_a_warning() {
    let bytes = encode(&pieces_of(&rich(), 1).master, BTreeMap::new()).unwrap();
    let mut warnings = LoadWarnings::default();
    assert!(decode::<Master>(MASTER_FILE, &bytes[..bytes.len() / 2], &mut warnings).is_none());
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn a_hand_edited_piece_with_a_wrong_type_is_refused_with_a_warning() {
    let bytes = encode(&pieces_of(&rich(), 1).master, BTreeMap::new()).unwrap();
    let edited = String::from_utf8(bytes)
        .unwrap()
        .replace("\"master_volume\": 90.0", "\"master_volume\": \"loud\"");
    let mut warnings = LoadWarnings::default();
    assert!(decode::<Master>(MASTER_FILE, edited.as_bytes(), &mut warnings).is_none());
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn a_piece_name_with_dot_dot_is_refused() {
    let bytes = encode(&pieces_of(&rich(), 1).master, BTreeMap::new()).unwrap();
    for name in [
        "../master/master.json",
        "/etc/master.json",
        "tracks/../../x.json",
        "",
    ] {
        let mut warnings = LoadWarnings::default();
        assert!(
            decode::<Master>(name, &bytes, &mut warnings).is_none(),
            "{name}"
        );
        assert_eq!(warnings.into_list().len(), 1, "{name}");
    }
    let escaping = encode(
        &pieces_of(&rich(), 1).master,
        BTreeMap::from([("../../state".to_string(), sha256_hex(b"x"))]),
    )
    .unwrap();
    let mut warnings = LoadWarnings::default();
    assert!(decode::<Master>(MASTER_FILE, &escaping, &mut warnings).is_none());
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn a_song_of_another_format_version_is_refused() {
    let mut pieces = pieces_of(&rich(), 1);
    pieces.song.format_version = FORMAT_VERSION + 1;
    let bytes = encode(&pieces.song, BTreeMap::new()).unwrap();
    let mut warnings = LoadWarnings::default();
    assert!(decode_song(&bytes, &mut warnings).is_none());
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn a_track_needs_both_halves() {
    let mut no_lane = pieces_of(&rich(), 1);
    no_lane.lanes.retain(|l| l.id != 12);
    let file = joined(no_lane);
    assert_eq!(file.tracks.len(), 5);
    assert!(file.tracks.iter().all(|t| t.id != 12));

    let mut no_sound = pieces_of(&rich(), 1);
    no_sound.sounds.retain(|s| s.id != 12);
    let file = joined(no_sound);
    assert_eq!(file.tracks.len(), 5);
    assert!(file.tracks.iter().all(|t| t.id != 12));
}

#[test]
fn tracks_come_back_in_lane_order_with_ties_broken_by_id() {
    let mut pieces = pieces_of(&rich(), 1);
    for lane in &mut pieces.lanes {
        lane.order = "same".to_string();
    }
    let ids: Vec<u64> = joined(pieces).tracks.iter().map(|t| t.id).collect();
    assert_eq!(ids, vec![10, 11, 12, 13, 14, 15]);
}

#[test]
fn a_repeated_id_is_refused_or_reported() {
    let mut file = rich();
    file.midi_library[1].id = 200;
    assert!(check_unique_ids(&pieces_of(&file, 1)).is_err());

    let mut pieces = pieces_of(&rich(), 1);
    let again = serde_json::to_value(&pieces.sounds[0]).unwrap();
    pieces.sounds.push(serde_json::from_value(again).unwrap());
    let mut warnings = LoadWarnings::default();
    let file = join(pieces, &mut warnings);
    assert_eq!(file.tracks.len(), 6);
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn song_files_lists_every_piece_and_nothing_else() {
    let dir = TestDir::new("song_files");
    let root = dir.path();
    let pieces = pieces_of(&rich(), 1);
    let write = |name: &str, bytes: &[u8]| {
        let path = root.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, bytes).unwrap();
    };
    let state = BTreeMap::from([("abc.clapstate".to_string(), sha256_hex(b"s"))]);
    write(SONG_FILE, &encode(&pieces.song, BTreeMap::new()).unwrap());
    write(
        MASTER_FILE,
        &encode(&pieces.master, BTreeMap::new()).unwrap(),
    );
    for s in &pieces.sounds {
        write(&sound_file(s.id), &encode(s, state.clone()).unwrap());
        write(&format!("tracks/{}/abc.clapstate", s.id), b"s");
    }
    for l in &pieces.lanes {
        write(&lane_file(l.id), &encode(l, BTreeMap::new()).unwrap());
    }
    for c in &pieces.clips {
        write(&clip_file(c.id()), &encode(c, BTreeMap::new()).unwrap());
    }
    write("samples/kick-1234abcd.wav", b"riff");
    // Not the song's: other people's files, an unnamed state file, strays, an old project.
    write("locks/a.json", b"{}");
    write("people/a.json", b"{}");
    write("versions/x/song.json", b"{}");
    write("project.json", b"{}");
    write("notes.txt", b"hi");
    write("tracks/10/unlisted.clapstate", b"s");
    write("tracks/not-an-id/sound.json", b"{}");
    write("tracks/10/other.json", b"{}");

    let mut warnings = LoadWarnings::default();
    let files: Vec<String> = song_files(root, &mut warnings)
        .iter()
        .map(|p| p.to_string_lossy().into_owned())
        .collect();
    assert!(warnings.into_list().is_empty());

    let mut expected = vec![
        "song.json".to_string(),
        "master/master.json".to_string(),
        "samples/kick-1234abcd.wav".to_string(),
    ];
    for id in 10..16 {
        expected.push(format!("tracks/{id}/sound.json"));
        expected.push(format!("tracks/{id}/lane.json"));
        expected.push(format!("tracks/{id}/abc.clapstate"));
    }
    for id in [100, 150, 200, 300] {
        expected.push(format!("clips/{id}.json"));
    }
    expected.sort();
    assert_eq!(files, expected);
}

fn library_ids(file: &ProjectFile) -> (Vec<u64>, Vec<u64>, Vec<u64>) {
    (
        file.midi_library.iter().map(|c| c.id).collect(),
        file.sample_library.iter().map(|c| c.id).collect(),
        file.automation_library.iter().map(|c| c.id).collect(),
    )
}

#[test]
fn library_order_survives_a_reload() {
    let mut pieces = pieces_of(&rich(), 1);
    assert_eq!(
        library_ids(&rich()),
        (vec![150, 100], vec![200], vec![302, 300, 301])
    );
    // Pieces arrive in any order; the keys decide.
    pieces.clips.reverse();
    assert_eq!(library_ids(&joined(pieces)), library_ids(&rich()));
}

#[test]
fn a_shared_input_choice_beats_this_machines_bound_device() {
    let mut pieces = pieces_of(&rich(), 1);
    assert!(pieces.machine.tracks[0].audio_input_bound.is_some());
    pieces.sounds[0].audio_input = serde_json::from_value(json!({
        "kind": "Parent", "channels": {"kind": "Mono", "channel": 0}, "display_name": "In 1"
    }))
    .unwrap();
    let file = joined(pieces);
    let shared = serde_json::to_value(&file.tracks[0].audio_input).unwrap();
    assert_eq!(shared["kind"], "Parent");
    // Without a shared choice this machine's device is restored.
    let file = joined(pieces_of(&rich(), 1));
    assert_eq!(
        serde_json::to_value(&file.tracks[0].audio_input).unwrap()["kind"],
        "Bound"
    );
}

#[test]
fn a_piece_whose_id_differs_from_its_file_name_is_refused() {
    let pieces = pieces_of(&rich(), 1);
    let sound = encode(&pieces.sounds[0], BTreeMap::new()).unwrap();
    let lane = encode(&pieces.lanes[0], BTreeMap::new()).unwrap();
    let clip = encode(&pieces.clips[0], BTreeMap::new()).unwrap();
    let mut warnings = LoadWarnings::default();
    assert!(decode_sound(10, &sound, &mut warnings).is_some());
    assert!(decode_lane(10, &lane, &mut warnings).is_some());
    assert!(decode_clip(pieces.clips[0].id(), &clip, &mut warnings).is_some());
    for refused in [
        decode_sound(11, &sound, &mut warnings).is_none(),
        decode_lane(11, &lane, &mut warnings).is_none(),
        decode_clip(1, &clip, &mut warnings).is_none(),
    ] {
        assert!(refused);
    }
    assert_eq!(warnings.into_list().len(), 3);
}

#[test]
fn a_repeated_clip_or_lane_id_is_reported() {
    let mut pieces = pieces_of(&rich(), 1);
    let clip = serde_json::to_value(&pieces.clips[0]).unwrap();
    pieces.clips.push(serde_json::from_value(clip).unwrap());
    // A tempo clip in the Song and a library clip share an id too.
    let tempo = serde_json::to_value(&pieces.song.tempo_clips[0]).unwrap();
    pieces.clips.push(serde_json::from_value(tempo).unwrap());
    let lane = serde_json::to_value(&pieces.lanes[0]).unwrap();
    pieces.lanes.push(serde_json::from_value(lane).unwrap());
    let mut warnings = LoadWarnings::default();
    let file = join(pieces, &mut warnings);
    assert_eq!(warnings.into_list().len(), 3);
    assert_eq!(file.tracks.len(), 6);
    assert_eq!(library_ids(&file), library_ids(&rich()));
}

#[test]
fn a_manifest_key_that_is_not_a_plain_name_is_refused() {
    for key in [".", "a/b"] {
        let bytes = encode(
            &pieces_of(&rich(), 1).master,
            BTreeMap::from([(key.to_string(), sha256_hex(b"x"))]),
        )
        .unwrap();
        let mut warnings = LoadWarnings::default();
        assert!(
            decode::<Master>(MASTER_FILE, &bytes, &mut warnings).is_none(),
            "{key}"
        );
        assert_eq!(warnings.into_list().len(), 1, "{key}");
    }
}

#[cfg(unix)]
#[test]
fn song_files_skips_a_symlink() {
    let dir = TestDir::new("song_files_link");
    let outside = TestDir::new("song_files_outside");
    std::fs::write(outside.join("song.json"), b"{}").unwrap();
    std::fs::write(outside.join("secret.wav"), b"x").unwrap();
    std::os::unix::fs::symlink(outside.join("song.json"), dir.join("song.json")).unwrap();
    std::fs::create_dir_all(dir.join("samples")).unwrap();
    std::os::unix::fs::symlink(outside.join("secret.wav"), dir.join("samples/a.wav")).unwrap();
    std::fs::write(dir.join("samples/b.wav"), b"x").unwrap();
    let mut warnings = LoadWarnings::default();
    let files = song_files(dir.path(), &mut warnings);
    assert_eq!(files, vec![std::path::PathBuf::from("samples/b.wav")]);
    assert_eq!(warnings.into_list().len(), 2);
}

#[test]
fn a_manifest_names_exactly_the_pieces_state_files() {
    let pieces = pieces_of(&rich(), 1);
    let sound = pieces.sounds.iter().find(|s| s.id == 10).unwrap();
    let names: Vec<String> = [1, 5, 6].iter().map(|n| format!("{n:064x}")).collect();
    let expected: BTreeMap<String, String> = names
        .iter()
        .map(|hash| (format!("{hash}.clapstate"), hash.clone()))
        .collect();
    assert_eq!(sound_manifest(sound), expected);
    assert_eq!(
        master_manifest(&pieces.master).keys().collect::<Vec<_>>(),
        [&format!("{:064x}.clapstate", 7)]
    );

    // Written into the piece files, and a file of another folder or shape is not named.
    let files = encode_all(
        &pieces,
        &std::collections::HashMap::from([(100, "ab".to_string())]),
    )
    .unwrap();
    let manifest_of = |name: &str| -> BTreeMap<String, String> {
        let bytes = &files.iter().find(|(n, _)| n == name).unwrap().1;
        decode::<Value>(name, bytes, &mut LoadWarnings::default())
            .unwrap()
            .manifest
    };
    assert_eq!(manifest_of(&sound_file(10)), expected);
    assert_eq!(manifest_of(&lane_file(10)), BTreeMap::new());
    assert_eq!(
        manifest_of(&clip_file(100)),
        BTreeMap::from([("100.mid".to_string(), "ab".to_string())])
    );
    assert_eq!(manifest_of(&clip_file(150)), BTreeMap::new());
}

#[test]
fn a_content_named_file_is_written_once_and_named_by_its_hash() {
    let dir = TestDir::new("content_named");
    let folder = dir.path().join("tracks/1");
    let sync = crate::platform::fs::Durability::Unsynced;
    let name = write_content_named(&folder, b"state", "clapstate", sync).unwrap();
    assert_eq!(name, format!("{}.clapstate", sha256_hex(b"state")));
    assert!(is_state_file_name(&name));
    let old = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000);
    let path = folder.join(&name);
    std::fs::File::options()
        .write(true)
        .open(&path)
        .unwrap()
        .set_modified(old)
        .unwrap();
    assert_eq!(
        write_content_named(&folder, b"state", "clapstate", sync).unwrap(),
        name
    );
    assert_eq!(std::fs::metadata(&path).unwrap().modified().unwrap(), old);
    let other = write_content_named(&folder, b"other", "clapstate", sync).unwrap();
    assert_ne!(other, name);
}

#[test]
fn the_machine_key_is_the_same_before_and_after_the_folder_exists() {
    crate::settings::with_temp_config_home(|| {
        let real = test_tmp::TestDir::new("machine_key_real");
        let links = test_tmp::TestDir::new("machine_key_links");
        let link = links.join("link");
        std::os::unix::fs::symlink(real.path(), &link).unwrap();
        let song = link.join("song");
        let before = machine_folder(&song, 7).unwrap();
        std::fs::create_dir_all(&song).unwrap();
        assert_eq!(machine_folder(&song, 7).unwrap(), before);
        assert_eq!(machine_folder(&real.join("song"), 7).unwrap(), before);
    });
}

#[test]
fn a_project_folder_name_gets_the_suffix_once() {
    assert_eq!(project_folder_name("Night Drive"), "Night Drive.slimphonic");
    assert_eq!(
        project_folder_name("Night Drive.slimphonic"),
        "Night Drive.slimphonic"
    );
    assert_eq!(
        project_folder_name("song.slimphonic.slimphonic"),
        "song.slimphonic"
    );
    assert_eq!(project_folder_name("Song.SLIMPHONIC"), "Song.slimphonic");
}

#[test]
fn a_project_folder_name_is_safe_whatever_the_name() {
    assert_eq!(project_folder_name("AC/DC"), "AC_DC.slimphonic");
    assert_eq!(
        project_folder_name("Ärger über Öl"),
        "Ärger über Öl.slimphonic"
    );
    assert_eq!(project_folder_name("song."), "song.slimphonic");
    assert_eq!(project_folder_name("a.slimphonic."), "a.slimphonic");
    assert_eq!(project_folder_name("song  "), "song.slimphonic");
    assert_eq!(project_folder_name(""), "Untitled.slimphonic");
    assert_eq!(project_folder_name("../x"), "_x.slimphonic");
}

#[test]
fn a_shown_project_name_has_no_suffix() {
    assert_eq!(shown_project_name("song.slimphonic"), "song");
    assert_eq!(shown_project_name("song.slimphonic.slimphonic"), "song");
    assert_eq!(shown_project_name("song"), "song");
    assert_eq!(shown_project_name("Ärger.slimphonic"), "Ärger");
    // Nothing but the extension is a name of its own.
    assert_eq!(shown_project_name(".slimphonic"), ".slimphonic");
    assert_eq!(
        shown_folder_name(std::path::Path::new("/x/song.slimphonic")),
        "song"
    );
}

#[test]
fn save_as_refuses_a_file_and_a_filled_folder_but_not_an_empty_one() {
    let dir = TestDir::new("save_as_refusal");
    let file = dir.join("a.slimphonic");
    std::fs::write(&file, b"x").unwrap();
    assert!(save_as_refusal(&file, false)
        .unwrap()
        .contains("A file named"));
    let folder = dir.join("b.slimphonic");
    assert_eq!(save_as_refusal(&folder, false), None, "not there yet");
    std::fs::create_dir(&folder).unwrap();
    assert_eq!(save_as_refusal(&folder, false), None, "empty");
    std::fs::write(folder.join("x"), b"x").unwrap();
    assert!(save_as_refusal(&folder, false)
        .unwrap()
        .contains("not empty"));
    assert_eq!(save_as_refusal(&folder, true), None, "the project's own");
}

#[test]
fn save_as_refuses_a_place_anywhere_inside_another_project() {
    let dir = TestDir::new("save_as_nested");
    let outer = dir.join("Outer.slimphonic");
    std::fs::create_dir_all(outer.join("deeper/still")).unwrap();
    std::fs::write(outer.join(SONG_FILE), b"{}").unwrap();
    let nested = outer.join("deeper/still/Song.slimphonic");
    let refused = save_as_refusal(&nested, false).expect("two levels inside a song");
    assert!(
        refused.contains("inside the project \"Outer\""),
        "{refused}"
    );
    assert!(save_as_package_refusal(&nested, &nested, false).is_some());
    assert_eq!(save_as_refusal(&dir.join("Fine.slimphonic"), false), None);
}

#[test]
fn save_as_refuses_the_hidden_unsaved_folder() {
    crate::settings::with_temp_config_home(|| {
        let hidden = crate::settings::unsaved_root()
            .unwrap()
            .join("20261204-1-1");
        assert!(save_as_refusal(&hidden.join("S.slimphonic"), false)
            .unwrap()
            .contains("hidden folder"));
        assert!(save_as_package_refusal(&hidden.join("S.slimphonic"), &hidden, false).is_some());
    });
}

#[test]
fn saving_the_open_song_onto_its_own_folder_is_still_allowed() {
    let dir = TestDir::new("save_as_own");
    let outer = dir.join("Outer.slimphonic");
    let own = outer.join("Own.slimphonic");
    std::fs::create_dir_all(&own).unwrap();
    std::fs::write(outer.join(SONG_FILE), b"{}").unwrap();
    std::fs::write(own.join(SONG_FILE), b"{}").unwrap();
    assert_eq!(save_as_refusal(&own, true), None);
    assert_eq!(save_as_package_refusal(&own, &own, true), None);
}

#[test]
fn a_working_folder_is_named_by_its_package_and_maps_back_to_it() {
    let package = std::path::Path::new("/x/Night Drive.slimphonic");
    let working = working_folder_of(package, (2026, 12, 4));
    assert_eq!(
        working,
        std::path::Path::new("/x/Night Drive.slimphonic_20261204.slimphonic-open")
    );
    assert_eq!(package_of_working(&working).as_deref(), Some(package));
    // `song_v2_…` is not `song`'s, and a name without eight digits is no working folder.
    let other = std::path::Path::new("/x/song_v2.slimphonic_20261204.slimphonic-open");
    assert_eq!(
        package_of_working(other),
        Some(std::path::PathBuf::from("/x/song_v2.slimphonic"))
    );
    // Whatever case the package's suffix is spelled in comes back as it was.
    let loud = working_folder_of(std::path::Path::new("/x/Song.SLIMPHONIC"), (2026, 12, 4));
    assert_eq!(
        package_of_working(&loud),
        Some(std::path::PathBuf::from("/x/Song.SLIMPHONIC"))
    );
    for name in [
        "song.slimphonic-open",
        "song.slimphonic_2026120.slimphonic-open",
        "_20261204.slimphonic-open",
        "song.slimphonic_2026120a.slimphonic-open",
        "song_20261204.slimphonic-open",
        "song.slimphonic_20261204",
    ] {
        assert_eq!(
            package_of_working(std::path::Path::new(name)),
            None,
            "{name}"
        );
    }
}
