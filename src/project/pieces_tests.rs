//! The pieces of a song: bytes and hashes are stable, tracks and libraries are read back from
//! their pieces in order, a song is read from disk with every part in its home, and bad input
//! is refused with one warning.

use std::collections::{BTreeMap, HashMap};

use serde_json::{json, Value};

use super::pieces::*;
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
        "audio_input": {"kind": "None"},
        "audio_input_bound": {"kind": "Bound", "source_id": "alsa_input.x", "source_channels": 4,
                              "source_name": "M4",
                              "channels": {"kind": "Stereo", "left": 0, "right": 1},
                              "display_name": "M4 1+2"},
        "hardware": {"kind": "output", "signal": "audio", "port": null},
        "hardware_port": {"kind": "Audio", "device": "hw:1", "ports": ["a", "b"]},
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

fn json(x: &impl serde::Serialize) -> Value {
    serde_json::to_value(x).expect("a piece serialises")
}

fn piece<T: serde::de::DeserializeOwned>(value: Value) -> T {
    serde_json::from_value(value).expect("the fixture matches the schema")
}

/// The key a piece gets in an unedited song.
fn order_key(index: usize) -> String {
    format!("{:010}", (index + 1) * 1024)
}

/// One library clip piece; `index` is its place in its library.
fn clip(index: usize, kind: &str, mut body: Value) -> Value {
    body["clip_kind"] = json!(kind);
    json!({"order": order_key(index), "body": body})
}

/// Every track kind, every library kind, a generator clip, a tempo row and a signature change.
pub(super) fn rich() -> Pieces {
    let kinds = [
        "instrument",
        "bus",
        "sample",
        "recording",
        "automation",
        "group",
    ];
    // A flat track value: each of Sound, Lane and TrackMachine reads the keys it has.
    let tracks: Vec<Value> = kinds
        .iter()
        .enumerate()
        .map(|(i, kind)| {
            let mut track = track(10 + i as u64, kind);
            // Against the ids, so a read that sorted by id alone would show.
            track["order"] = json!(order_key(kinds.len() - i));
            track
        })
        .collect();
    let midi = [
        json!({"id": 150, "name": "Bass", "midi_file": "clips/150.mid",
               "automation_lanes": [{"target": {"kind": "Cc", "number": 74},
                                     "instances": [{"id": 1, "clip_id": 300, "placement": placement(0.0)}]}],
               "generator": {"kind": "Schrittmacher", "phase": "clip-start", "mode": "pulse",
                             "rows": [schrittmacher_row(36), schrittmacher_row(38)]},
               "note_expressions": [], "skips_midi_effects": true, "pitch_view": "scale"}),
        json!({"id": 100, "name": "Plain", "midi_file": "clips/100.mid",
               "automation_lanes": [], "generator": null}),
    ];
    let sample = json!({"id": 200, "name": "Kick", "color": "#00ff00", "path": "samples/kick.wav",
                        "natural_length_secs": 2.0, "tempo_bpm": 100.0});
    let automation =
        |index, id, domain, mode| clip(index, "Automation", automation_clip(id, domain, mode));
    let clips: Vec<Value> = midi
        .into_iter()
        .enumerate()
        .map(|(i, body)| clip(i, "Midi", body))
        .chain([
            clip(0, "Sample", sample),
            automation(1, 300, "knob", "absolute"),
        ])
        .collect();
    let state = "master/0000000000000000000000000000000000000000000000000000000000000007.clapstate";
    Pieces {
        song: piece(json!({
            "format_version": FORMAT_VERSION, "project_id": 1, "project_name": "Rich",
            "tempo_bpm": 128.0, "time_sig_num": 7, "time_sig_den": 8, "swing": 62.0,
            "key": {"root": 9, "scale": "dorian"}, "declick_clip_edges": false,
            "samples_choice": "collect",
            "tempo_instances": [{"id": 20, "clip_id": 301, "placement": placement(0.0)},
                                {"id": 21, "clip_id": 302, "placement": placement(16.0)}],
            "tempo_clips": [automation(0, 302, "tempo", "add"),
                            automation(2, 301, "tempo", "absolute")],
        })),
        master: piece(json!({
            "master_effects": [slot(7, state)], "master_effects_off": true,
            "master_volume": 90.0, "master_pan": 55.0,
        })),
        sounds: tracks.iter().cloned().map(piece).collect(),
        lanes: tracks.iter().cloned().map(piece).collect(),
        clips: clips.into_iter().map(piece).collect(),
        read: Default::default(),
        machine: piece(json!({
            "grid_division": 32, "snap_enabled": false,
            "count_in": {"on_record": false, "on_play": true, "bars": 2},
            "follow": "smooth", "loop_range": {"start": 4.0, "end": 12.0},
            "links": [{"device": "Pad:1", "channel": 0, "cc": 74, "mode": "absolute",
                       "mode_overridden": true,
                       "target": {"name": "Volume", "target": {
                           "owner_kind": "TrackStrip", "track_id": 10, "control": "volume"}}}],
            "tempo_row": {"shown": true, "height": height("collapsed")},
            "tracks": tracks,
        })),
    }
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
    let (a, b) = (rich(), rich());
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
    let before = hashes(&rich());
    let mut moved = rich();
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
    let pieces = rich();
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
    let bytes = encode(&rich().master, BTreeMap::new()).unwrap();
    let mut warnings = LoadWarnings::default();
    assert!(decode::<Master>(MASTER_FILE, &bytes[..bytes.len() / 2], &mut warnings).is_none());
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn a_hand_edited_piece_with_a_wrong_type_is_refused_with_a_warning() {
    let bytes = encode(&rich().master, BTreeMap::new()).unwrap();
    let edited = String::from_utf8(bytes)
        .unwrap()
        .replace("\"master_volume\": 90.0", "\"master_volume\": \"loud\"");
    let mut warnings = LoadWarnings::default();
    assert!(decode::<Master>(MASTER_FILE, edited.as_bytes(), &mut warnings).is_none());
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn a_piece_name_with_dot_dot_is_refused() {
    let bytes = encode(&rich().master, BTreeMap::new()).unwrap();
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
        &rich().master,
        BTreeMap::from([("../../state".to_string(), sha256_hex(b"x"))]),
    )
    .unwrap();
    let mut warnings = LoadWarnings::default();
    assert!(decode::<Master>(MASTER_FILE, &escaping, &mut warnings).is_none());
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn a_song_of_another_format_version_is_refused() {
    let mut pieces = rich();
    pieces.song.format_version = FORMAT_VERSION + 1;
    let bytes = encode(&pieces.song, BTreeMap::new()).unwrap();
    let mut warnings = LoadWarnings::default();
    assert!(decode_song(&bytes, &mut warnings).is_none());
    assert_eq!(warnings.into_list().len(), 1);
}

/// The tracks of `pieces`, with the warnings the read met.
fn read_tracks(pieces: Pieces, warnings: &mut LoadWarnings) -> Vec<TrackPieces> {
    tracks(pieces.sounds, pieces.lanes, pieces.machine.tracks, warnings)
}

fn track_ids(pieces: Pieces) -> Vec<u64> {
    let mut warnings = LoadWarnings::default();
    let ids = read_tracks(pieces, &mut warnings);
    assert!(warnings.into_list().is_empty());
    ids.iter().map(|t| t.sound.id).collect()
}

#[test]
fn a_track_needs_both_halves() {
    let mut no_lane = rich();
    no_lane.lanes.retain(|l| l.id != 12);
    assert_eq!(track_ids(no_lane), vec![15, 14, 13, 11, 10]);

    let mut no_sound = rich();
    no_sound.sounds.retain(|s| s.id != 12);
    assert_eq!(track_ids(no_sound), vec![15, 14, 13, 11, 10]);
}

#[test]
fn tracks_come_back_in_lane_order_with_ties_broken_by_id() {
    assert_eq!(track_ids(rich()), vec![15, 14, 13, 12, 11, 10]);
    let mut pieces = rich();
    for lane in &mut pieces.lanes {
        lane.order = "same".to_string();
    }
    pieces.lanes.reverse();
    assert_eq!(track_ids(pieces), vec![10, 11, 12, 13, 14, 15]);
}

#[test]
fn a_tombstoned_track_or_clip_is_skipped() {
    let mut pieces = rich();
    pieces.sounds[1].deleted = true;
    pieces.lanes[2].deleted = true;
    pieces.clips[0].deleted = true;
    let (tempo, clips) = (
        std::mem::take(&mut pieces.song.tempo_clips),
        std::mem::take(&mut pieces.clips),
    );
    let (midi, ..) = libraries(tempo, clips, &mut LoadWarnings::default());
    assert_eq!(midi.iter().map(|c| c.id).collect::<Vec<_>>(), vec![100]);
    assert_eq!(track_ids(pieces), vec![15, 14, 13, 10]);
}

#[test]
fn a_track_the_machine_has_no_record_of_gets_the_defaults() {
    let mut pieces = rich();
    pieces.machine.tracks.retain(|m| m.id != 10);
    let mut warnings = LoadWarnings::default();
    let track = read_tracks(pieces, &mut warnings).pop().unwrap();
    assert!(warnings.into_list().is_empty());
    assert_eq!(track.machine.id, 10);
    assert!(!track.machine.folded && !track.machine.solo && track.machine.frozen.is_none());
    assert_eq!(
        track.machine.height,
        crate::project::TrackHeightData {
            state: crate::project::HeightStateData::Standard,
            expanded_multiple: None
        }
    );
    assert_eq!(track.machine.latency_base_frames, 0);
    assert_eq!(track.machine.latency_trim, 0.0);
    assert_eq!(track.machine.latency_measured_for, None);
    assert!(matches!(
        track.sound.audio_input,
        crate::project::AudioInputData::None
    ));
}

#[test]
fn a_repeated_id_is_refused_or_reported() {
    let mut pieces = rich();
    if let ClipBody::Midi(c) = &mut pieces.clips[1].body {
        c.id = 200;
    }
    assert!(check_unique_ids(&pieces).is_err());

    let mut pieces = rich();
    let again = serde_json::to_value(&pieces.sounds[0]).unwrap();
    pieces.sounds.push(piece(again));
    let mut warnings = LoadWarnings::default();
    assert_eq!(read_tracks(pieces, &mut warnings).len(), 6);
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn song_files_lists_every_piece_and_nothing_else() {
    let dir = TestDir::new("song_files");
    let root = dir.path();
    let pieces = rich();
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

type LibraryIds = (Vec<u64>, Vec<u64>, Vec<u64>);

fn library_ids(tempo: Vec<Clip>, clips: Vec<Clip>, warnings: &mut LoadWarnings) -> LibraryIds {
    let (midi, sample, automation) = libraries(tempo, clips, warnings);
    (
        midi.iter().map(|c| c.id).collect(),
        sample.iter().map(|c| c.id).collect(),
        automation.iter().map(|c| c.id).collect(),
    )
}

fn rich_library_ids() -> LibraryIds {
    (vec![150, 100], vec![200], vec![302, 300, 301])
}

#[test]
fn library_order_survives_a_reload_and_tempo_clips_join_the_automation_library_in_order() {
    let mut pieces = rich();
    // Pieces arrive in any order; the keys decide.
    pieces.clips.reverse();
    pieces.song.tempo_clips.reverse();
    let mut warnings = LoadWarnings::default();
    assert_eq!(
        library_ids(pieces.song.tempo_clips, pieces.clips, &mut warnings),
        rich_library_ids()
    );
    assert!(warnings.into_list().is_empty());
}

#[test]
fn a_shared_input_choice_beats_this_machines_bound_device() {
    let mut pieces = rich();
    assert!(pieces.machine.tracks[0].audio_input_bound.is_some());
    pieces.sounds[0].audio_input = piece(json!({
        "kind": "Parent", "channels": {"kind": "Mono", "channel": 0}, "display_name": "In 1"
    }));
    let kind_of = |pieces: Pieces| {
        let mut warnings = LoadWarnings::default();
        let track = read_tracks(pieces, &mut warnings).pop().unwrap();
        serde_json::to_value(&track.sound.audio_input).unwrap()["kind"].clone()
    };
    assert_eq!(kind_of(pieces), "Parent");
    // Without a shared choice this machine's device is restored.
    assert_eq!(kind_of(rich()), "Bound");
}

#[test]
fn a_machines_hardware_port_goes_back_into_the_hardware_data() {
    let mut warnings = LoadWarnings::default();
    let track = read_tracks(rich(), &mut warnings).remove(4);
    let port = track.sound.hardware.unwrap().port;
    assert_eq!(port, rich().machine.tracks[1].hardware_port);
    assert!(port.is_some());
}

#[test]
fn the_tempo_row_comes_from_the_machines_view_and_the_songs_placements() {
    let song = rich();

    let row = tempo_row(song.machine.tempo_row, song.song.tempo_instances).unwrap();
    assert!(row.shown);
    assert_eq!(row.instances.len(), 2);
    assert!(matches!(
        row.height.state,
        crate::project::HeightStateData::Collapsed
    ));
    // No view: hidden at the standard height; no view and no placements: no row.
    let row = tempo_row(None, rich().song.tempo_instances).unwrap();
    assert!(!row.shown);
    assert!(matches!(
        row.height.state,
        crate::project::HeightStateData::Standard
    ));
    assert!(tempo_row(None, Vec::new()).is_none());
}

#[test]
fn a_song_read_from_disk_holds_the_merged_tracks_and_the_tempo_parts_in_their_homes() {
    crate::settings::with_temp_config_home(|| {
        let dir = TestDir::new("read_song");
        let durability = crate::platform::fs::Durability::Unsynced;
        crate::app_project_io::write_song_for_tests(dir.path(), &rich(), durability).unwrap();
        let read = crate::project::read_song(dir.path()).unwrap();
        assert_eq!(read.tracks.len(), 6);
        let mut rich = rich();
        // Read tracks come in lane order, which `rich` reverses against the ids.
        let lanes: Vec<&Lane> = read.tracks.iter().map(|t| &t.lane).collect();
        assert_eq!(
            json(&lanes),
            json(&rich.lanes.iter().rev().collect::<Vec<_>>())
        );
        // The merge puts this machine's bound input and hardware port back into each sound.
        let merged: Vec<Value> = read
            .tracks
            .iter()
            .map(|t| {
                let mut sound = json(rich.sounds.iter().find(|s| s.id == t.sound.id).unwrap());
                sound["audio_input"] = json(&t.sound.audio_input);
                sound["hardware"] = json(&t.sound.hardware);
                sound
            })
            .collect();
        let read_sounds: Vec<Value> = read.tracks.iter().map(|t| json(&t.sound)).collect();
        assert_eq!(read_sounds, merged);
        assert_eq!(json(&read.master), json(&rich.master));
        // The tempo parts are in their own homes, not in the song and the machine.
        rich.song.tempo_clips.clear();
        rich.song.tempo_instances.clear();
        rich.machine.tracks.clear();
        rich.machine.tempo_row = None;
        assert_eq!(json(&read.song), json(&rich.song));
        assert_eq!(json(&read.machine), json(&rich.machine));
        let (midi, sample, automation) = (
            read.midi_library.iter().map(|c| c.id).collect(),
            read.sample_library.iter().map(|c| c.id).collect(),
            read.automation_library.iter().map(|c| c.id).collect(),
        );
        assert_eq!((midi, sample, automation), rich_library_ids());
        let sound = &read.tracks[0].sound;
        assert!(matches!(
            sound.audio_input,
            crate::project::AudioInputData::Bound { .. }
        ));
        assert!(read.tempo_row.is_some_and(|row| row.instances.len() == 2));
    });
}

#[test]
fn a_piece_whose_id_differs_from_its_file_name_is_refused() {
    let pieces = rich();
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
    let mut pieces = rich();
    let clip = serde_json::to_value(&pieces.clips[0]).unwrap();
    pieces.clips.push(piece(clip));
    // A tempo clip in the Song and a library clip share an id too.
    let tempo = serde_json::to_value(&pieces.song.tempo_clips[0]).unwrap();
    pieces.clips.push(piece(tempo));
    let lane = serde_json::to_value(&pieces.lanes[0]).unwrap();
    pieces.lanes.push(piece(lane));
    let mut warnings = LoadWarnings::default();
    let tracks = tracks(pieces.sounds, pieces.lanes, vec![], &mut warnings);
    let ids = library_ids(pieces.song.tempo_clips, pieces.clips, &mut warnings);
    assert_eq!(warnings.into_list().len(), 3);
    assert_eq!(tracks.len(), 6);
    assert_eq!(ids, rich_library_ids());
}

#[test]
fn a_manifest_key_that_is_not_a_plain_name_is_refused() {
    for key in [".", "a/b"] {
        let bytes = encode(
            &rich().master,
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

#[cfg(unix)]
#[test]
fn read_one_says_so_when_a_companion_is_a_symlink() {
    let dir = TestDir::new("read_one_link");
    let outside = TestDir::new("read_one_outside");
    let sound = rich().sounds.remove(0);
    let file = sound_file(sound.id);
    let state = BTreeMap::from([("abc.clapstate".to_string(), sha256_hex(b"s"))]);
    let path = dir.join(&file);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, encode(&sound, state).unwrap()).unwrap();
    std::fs::write(outside.join("s"), b"s").unwrap();
    std::os::unix::fs::symlink(outside.join("s"), path.with_file_name("abc.clapstate")).unwrap();
    let mut warnings = LoadWarnings::default();
    let read = read_one(dir.path(), PieceName::Sound(sound.id), &mut warnings);
    assert!(matches!(read, PieceOnDisk::Read { have: 0, of: 1, .. }));
    assert_eq!(warnings.into_list().len(), 1);
}

#[test]
fn a_manifest_names_exactly_the_pieces_state_files() {
    let pieces = rich();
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

#[cfg(unix)]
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

#[test]
fn order_keys_keeps_what_did_not_move() {
    let keys = |ids: &[u64], old: &[(u64, &str)]| {
        let old = old.iter().map(|&(id, k)| (id, k.to_string())).collect();
        let new = order_keys(ids, &old);
        ids.iter()
            .map(|id| new[id].parse().unwrap())
            .collect::<Vec<u64>>()
    };
    let old = [(1, "0000001024"), (2, "0000002048"), (3, "0000003072")];
    // An insert in the middle, a delete, a move up and a swap of neighbours.
    assert_eq!(keys(&[1, 9, 2, 3], &old), [1024, 1536, 2048, 3072]);
    assert_eq!(keys(&[1, 3], &old), [1024, 3072]);
    assert_eq!(keys(&[3, 1, 2], &old), [512, 1024, 2048]);
    assert_eq!(keys(&[2, 1, 3], &old), [2048, 2560, 3072]);
    // Three ids into one gap, three appended in one call.
    assert_eq!(keys(&[1, 7, 8, 9, 2], &old), [1024, 1280, 1536, 1792, 2048]);
    assert_eq!(
        keys(&[1, 2, 3, 7, 8, 9], &old),
        [1024, 2048, 3072, 4096, 5120, 6144]
    );
    // Two ids with one old key: the higher id is renumbered. A nine-digit key is absent.
    let same = [(1, "0000001024"), (2, "0000001024"), (3, "0000004096")];
    assert_eq!(keys(&[1, 2, 3], &same), [1024, 2560, 4096]);
    assert_eq!(
        keys(&[1, 2], &[(1, "000001024"), (2, "0000002048")]),
        [1024, 2048]
    );
    // A key past ten digits' worth: everything is renumbered.
    assert_eq!(keys(&[1, 2], &[(1, "9999999990")]), [1024, 2048]);
    // Nothing known: the positional keys.
    assert_eq!(keys(&[5, 6, 7], &[]), [1024, 2048, 3072]);
    // Eleven inserts into one gap run out of room: everything is renumbered.
    let mut held: HashMap<u64, String> = [(1, "0000001024"), (2, "0000002048")]
        .map(|(id, k)| (id, k.to_string()))
        .into();
    let mut ids = vec![1, 2];
    for id in 10..21 {
        ids.insert(1, id);
        held = order_keys(&ids, &held);
    }
    assert_eq!(held[&1], "0000001024");
    assert_eq!(held[&2], "0000013312");
}
