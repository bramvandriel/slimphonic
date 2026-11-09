//! Per-track MIDI claims: which track hears which device, from the
//! GUI-built `LiveRoutes` through the MIDI thread's filter.

use super::group_midi_tests::grouped_pair;
use super::*;
use crate::live_events::LiveEvent::{self, NoteOff, NoteOn};
use crate::midi::routing::{ClaimAction, MidiClaim};
use crate::midi::DeviceId;

const PAD_PORT: &str = "Pad:Pad MIDI 1 20:0";
const KEYS_PORT: &str = "Keys:Keys MIDI 1 21:0";
/// Registry indices once both ports are plugged (1 is the computer keyboard).
const PAD: u16 = 2;
const KEYS: u16 = 3;

fn id(name: &str) -> DeviceId {
    DeviceId::new(name)
}

fn app_with_ports(ports: &[&str]) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    app.midi.plug_for_test(ports);
    app
}

fn instrument(app: &mut SlimphonicApp, name: &str) -> usize {
    let idx = app.add_empty_instrument_track();
    app.tracks[idx].name = name.to_string();
    idx
}

fn focus(app: &mut SlimphonicApp, idx: usize) {
    app.selection = crate::Selection::single(app.tracks[idx].id);
    sync(app);
}

fn sync(app: &SlimphonicApp) {
    app.midi.set_routes(app.live_routes());
}

fn claim(app: &mut SlimphonicApp, idx: usize, device: &str, on: bool) {
    app.apply_claim_action(ClaimAction {
        track_id: app.tracks[idx].id,
        device: id(device),
        on,
    });
    sync(app);
}

fn drain(app: &SlimphonicApp, idx: usize) -> Vec<LiveEvent> {
    std::iter::from_fn(|| app.tracks[idx].track.pop_live_event()).collect()
}

fn note_on() -> [u8; 3] {
    [0x90, 60, 100]
}

fn pad_hit() -> [u8; 3] {
    [0x99, 36, 100]
}

#[test]
fn two_devices_reach_two_tracks() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT, KEYS_PORT]);
        let (a, b, c) = (
            instrument(&mut app, "A"),
            instrument(&mut app, "B"),
            instrument(&mut app, "C"),
        );
        claim(&mut app, a, "Pad:Pad MIDI 1", true);
        claim(&mut app, b, "Keys:Keys MIDI 1", true);
        focus(&mut app, c);
        app.midi.receive_from_for_test(PAD, &note_on());
        assert_eq!(drain(&app, a).len(), 1);
        assert!(drain(&app, b).is_empty() && drain(&app, c).is_empty());
        app.midi.receive_from_for_test(KEYS, &note_on());
        assert_eq!(drain(&app, b).len(), 1);
        assert!(drain(&app, a).is_empty() && drain(&app, c).is_empty());
    });
}

#[test]
fn a_claimed_device_sends_pads_and_keys_to_the_claimant_and_the_rest_follows_focus() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT, KEYS_PORT]);
        let (drums, lead) = (instrument(&mut app, "Drums"), instrument(&mut app, "Lead"));
        claim(&mut app, drums, "Pad:Pad MIDI 1", true);
        focus(&mut app, lead);
        app.midi.receive_from_for_test(PAD, &pad_hit());
        app.midi.receive_from_for_test(PAD, &note_on());
        app.midi.receive_from_for_test(KEYS, &note_on());
        assert_eq!(drain(&app, drums).len(), 2, "both channels of the device");
        assert_eq!(
            drain(&app, lead),
            vec![NoteOn {
                note: 60,
                velocity: 100,
                channel: 0
            }]
        );
    });
}

#[test]
fn claimed_track_ignores_focus_and_pool() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT, KEYS_PORT]);
        let (a, b) = (instrument(&mut app, "A"), instrument(&mut app, "B"));
        claim(&mut app, a, "Pad:Pad MIDI 1", true);
        focus(&mut app, a);
        app.midi.receive_from_for_test(KEYS, &note_on());
        assert!(
            drain(&app, a).is_empty(),
            "the pool never reaches a claimant"
        );
        focus(&mut app, b);
        app.midi.receive_from_for_test(PAD, &note_on());
        app.midi.receive_from_for_test(KEYS, &note_on());
        assert_eq!(drain(&app, a).len(), 1, "its claim, focused or not");
        assert_eq!(drain(&app, b).len(), 1, "only the unclaimed device");
    });
}

/// Plan 3.2: a claiming track is a live-input target, so with Record on it
/// records what it hears even while another track has the focus; an absent
/// device makes the claim inactive and the track no target.
#[test]
fn claimed_track_is_a_recording_target_without_focus() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT, KEYS_PORT]);
        let (a, b) = (instrument(&mut app, "A"), instrument(&mut app, "B"));
        focus(&mut app, b);
        let a_id = app.tracks[a].id;
        assert!(!app.midi_lane_is_target(a_id), "unfocused, unclaimed");
        claim(&mut app, a, "Pad:Pad MIDI 1", true);
        assert!(
            app.midi_lane_is_target(a_id),
            "a claimant records its device"
        );
        app.midi.plug_for_test(&[KEYS_PORT]);
        sync(&app);
        assert!(
            !app.midi_lane_is_target(a_id),
            "an absent device is no target"
        );
    });
}

#[test]
fn absent_claimed_device_means_silence_not_pool() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT, KEYS_PORT]);
        let a = instrument(&mut app, "A");
        claim(&mut app, a, "Pad:Pad MIDI 1", true);
        focus(&mut app, a);
        app.midi.plug_for_test(&[KEYS_PORT]);
        sync(&app);
        assert!(app.live_routes().claims.is_empty(), "inactive");
        app.midi.receive_from_for_test(KEYS, &note_on());
        assert!(drain(&app, a).is_empty(), "no pool for a claimant");
    });
}

#[test]
fn reconnect_restores_claims() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT]);
        let a = instrument(&mut app, "A");
        claim(&mut app, a, "Pad:Pad MIDI 1", true);
        app.midi.plug_for_test(&[]);
        assert!(app.live_routes().claims.is_empty());
        assert_eq!(app.tracks[a].midi_claims.len(), 1, "kept while absent");
        app.midi.plug_for_test(&["Pad:Pad MIDI 1 24:0"]);
        sync(&app);
        assert_eq!(app.live_routes().claims.len(), 1);
        app.midi.receive_from_for_test(PAD, &note_on());
        assert_eq!(drain(&app, a).len(), 1, "same index, same claim");
    });
}

fn saved_project_with_claim(name: &str) -> (std::path::PathBuf, crate::project::ProjectFile) {
    let mut app = app_with_ports(&[PAD_PORT]);
    let a = instrument(&mut app, "A");
    claim(&mut app, a, "Pad:Pad MIDI 1", true);
    let dir = std::env::temp_dir().join(format!("slimphonic_claims_{name}_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    app.save.home = crate::app_state::ProjectHome::Saved(dir.clone());
    app.save_project(crate::app_state::SaveTier::Manual)
        .expect("save");
    let file = crate::project::read(&dir).expect("read back");
    (dir, file)
}

#[test]
fn project_with_claim_loads_without_the_device() {
    crate::settings::with_temp_config_home(|| {
        let (dir, _) = saved_project_with_claim("absent");
        let mut other = SlimphonicApp::new(egui::Context::default(), None, None);
        other.open_project(dir.clone()).expect("opens");
        let track = other.tracks.iter().find(|t| t.name == "A").unwrap();
        assert_eq!(
            track.midi_claims,
            vec![MidiClaim {
                device: id("Pad:Pad MIDI 1"),
            }]
        );
        assert!(other.live_routes().claims.is_empty(), "inactive");
        let message = other.status.text().unwrap_or_default().to_string();
        assert!(!message.contains("MIDI claim"), "{message}");
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn a_saved_keys_or_pads_claim_loads_as_the_whole_device() {
    crate::settings::with_temp_config_home(|| {
        let (dir, _) = saved_project_with_claim("old_half");
        let path = dir.join("project.json");
        let mut json: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
        for track in json["tracks"].as_array_mut().unwrap() {
            if let Some(claims) = track["midi_claims"].as_array_mut() {
                for claim in claims.iter_mut() {
                    claim["half"] = "keys".into();
                }
                let again = claims.clone();
                claims.extend(again);
            }
        }
        std::fs::write(&path, serde_json::to_string(&json).unwrap()).unwrap();
        let mut other = SlimphonicApp::new(egui::Context::default(), None, None);
        other.open_project(dir.clone()).expect("opens");
        let track = other.tracks.iter().find(|t| t.name == "A").unwrap();
        assert_eq!(track.midi_claims.len(), 1, "one claim per device");
        assert_eq!(track.midi_claims[0].device, id("Pad:Pad MIDI 1"));
        std::fs::remove_dir_all(&dir).ok();
    });
}

#[test]
fn unchecking_the_claim_returns_to_pool() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT]);
        let a = instrument(&mut app, "A");
        claim(&mut app, a, "Pad:Pad MIDI 1", true);
        focus(&mut app, a);
        assert!(app.live_routes().pool.is_empty());
        claim(&mut app, a, "Pad:Pad MIDI 1", false);
        app.midi.receive_from_for_test(PAD, &note_on());
        assert_eq!(drain(&app, a).len(), 1, "follows the focus again");
    });
}

#[test]
fn claims_undo_one_step() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT]);
        let a = instrument(&mut app, "A");
        claim(&mut app, a, "Pad:Pad MIDI 1", true);
        assert_eq!(app.tracks[a].midi_claims.len(), 1);
        app.undo();
        assert!(app.tracks[a].midi_claims.is_empty());
        app.redo();
        assert_eq!(app.tracks[a].midi_claims.len(), 1);
    });
}

#[test]
fn focus_change_keeps_a_claimed_chord_and_releases_pool_notes() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT, KEYS_PORT]);
        let (claimant, f, g) = (
            instrument(&mut app, "Claimant"),
            instrument(&mut app, "F"),
            instrument(&mut app, "G"),
        );
        claim(&mut app, claimant, "Pad:Pad MIDI 1", true);
        focus(&mut app, f);
        app.midi.receive_from_for_test(PAD, &note_on());
        app.midi.receive_from_for_test(KEYS, &note_on());
        focus(&mut app, g);
        assert_eq!(
            drain(&app, f),
            vec![
                NoteOn {
                    note: 60,
                    velocity: 100,
                    channel: 0
                },
                NoteOff {
                    note: 60,
                    channel: 0
                }
            ],
            "the pool's note ends where it started"
        );
        assert_eq!(
            drain(&app, claimant),
            vec![NoteOn {
                note: 60,
                velocity: 100,
                channel: 0
            }],
            "the claimed chord keeps sounding"
        );
        app.midi.receive_from_for_test(PAD, &[0x80, 60, 0]);
        assert_eq!(
            drain(&app, claimant),
            vec![NoteOff {
                note: 60,
                channel: 0
            }]
        );
    });
}

#[test]
fn record_now_track_is_a_pool_destination() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT]);
        let (f, r) = (instrument(&mut app, "F"), instrument(&mut app, "R"));
        focus(&mut app, f);
        app.takes.midi_record_now.insert(app.tracks[r].id);
        sync(&app);
        assert_eq!(app.live_routes().pool.len(), 2);
        app.midi.receive_from_for_test(PAD, &note_on());
        assert_eq!(drain(&app, f).len(), 1);
        assert_eq!(drain(&app, r).len(), 1);
    });
}

#[test]
fn group_fanout_marks_one_recording_copy() {
    let (mut app, group, a, b, _clip) = grouped_pair();
    app.selection = crate::Selection::single(app.tracks[group].id);
    let routes = app.live_routes();
    assert_eq!(routes.pool.len(), 2);
    let lanes: Vec<_> = routes.pool.iter().map(|d| d.source.record_lane).collect();
    assert_eq!(lanes, vec![Some(app.tracks[group].id), None]);
    assert_ne!(routes.pool[0].source.device, 0, "the recorded copy");
    assert_eq!(routes.pool[1].source.device, 0, "never recorded");
    let (first, second) = (app.tracks[a].track.clone(), app.tracks[b].track.clone());
    let routed: Vec<_> = crate::midi::routing::route(&routes, PAD, 0).collect();
    assert!(Arc::ptr_eq(&routed[0].0, &first) && Arc::ptr_eq(&routed[1].0, &second));
    assert_eq!(routed[0].1.device, PAD);
    assert_eq!(routed[1].1.device, 0);
}

#[test]
fn reassign_moves_claims_to_the_present_device() {
    crate::settings::with_temp_config_home(|| {
        let mut app = app_with_ports(&[PAD_PORT]);
        let a = instrument(&mut app, "A");
        claim(&mut app, a, "Pad:Pad MIDI 1", true);
        app.midi.plug_for_test(&[KEYS_PORT]);
        let (old, new) = (id("Pad:Pad MIDI 1"), id("Keys:Keys MIDI 1"));
        app.reassign_midi_device(&old, &new);
        assert_eq!(
            app.tracks[a].midi_claims,
            vec![MidiClaim {
                device: new.clone(),
            }]
        );
        assert!(app.midi.devices().index_of(&old).is_none(), "forgotten");
        assert!(app.midi.devices().index_of(&new).is_some());
        app.undo();
        assert_eq!(app.tracks[a].midi_claims[0].device, old, "one undo step");
    });
}
