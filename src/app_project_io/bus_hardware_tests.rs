//! A Bus's hardware through the project file: kind, signal and port round-trip, and the two
//! load-time problems (a port that is gone, hardware on something that is not a Bus).

use super::*;
use crate::app_bus_hardware::{BusHardware, HardwareKind, PortPick, Signal};
use crate::midi::DeviceId;
use crate::InstrumentKind;
use eframe::egui;

/// Removes its directory when the test ends, whether it passed or not.
struct TempDir(PathBuf);

impl TempDir {
    fn new(name: &str) -> Self {
        let dir =
            std::env::temp_dir().join(format!("slimphonic_bus_hw_{name}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Self(dir)
    }
}

impl Drop for TempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn app_with_hardware_bus(hardware: BusHardware) -> SlimphonicApp {
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let bus = app.add_track(InstrumentKind::Bus);
    app.tracks[bus].name = "Monitors".to_string();
    app.tracks[bus].set_hardware(Some(hardware));
    app
}

fn saved_and_reloaded(app: &mut SlimphonicApp, dir: &TempDir) -> SlimphonicApp {
    app.save.home = crate::app_state::ProjectHome::Saved(dir.0.clone());
    app.save_project(crate::app_state::SaveTier::Manual)
        .expect("save");
    let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
    reloaded.open_project(dir.0.clone()).expect("opens");
    reloaded
}

#[test]
fn a_midi_track_round_trips_by_its_own_kind_tag() {
    let kind = crate::TrackKind::Midi;
    assert_eq!(kind.as_project_str(), "midi");
    assert_eq!(crate::TrackKind::from_project_str("midi"), Some(kind));
}

#[test]
fn kind_and_port_round_trip_through_the_project_file() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("round_trip");
        let midi = BusHardware {
            kind: HardwareKind::Output,
            signal: Signal::Midi,
            port: Some(PortPick::Midi {
                id: DeviceId::new("Synth:Port 1"),
                channel: 5,
            }),
        };
        let mut app = app_with_hardware_bus(midi.clone());
        let audio = app.add_track(InstrumentKind::Bus);
        let stereo = BusHardware {
            kind: HardwareKind::Input,
            signal: Signal::Audio,
            port: Some(PortPick::Audio {
                device: "Card".into(),
                ports: vec!["in_1".into(), "in_2".into()],
            }),
        };
        app.tracks[audio].set_hardware(Some(stereo.clone()));
        let plain = app.add_track(InstrumentKind::Bus);
        let reloaded = saved_and_reloaded(&mut app, &dir);
        let hardware: Vec<_> = reloaded
            .tracks
            .iter()
            .map(|t| t.hardware().cloned())
            .collect();
        assert_eq!(hardware, vec![Some(midi), Some(stereo), None]);
        assert!(plain > audio);
    });
}

#[test]
fn a_missing_port_loads_with_a_warning() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("missing");
        let gone = PortPick::Audio {
            device: "Unplugged Card".into(),
            ports: vec!["out_1".into()],
        };
        let mut app = app_with_hardware_bus(BusHardware {
            kind: HardwareKind::Output,
            signal: Signal::Audio,
            port: Some(gone.clone()),
        });
        let reloaded = saved_and_reloaded(&mut app, &dir);
        assert_eq!(
            reloaded.tracks[0].hardware().and_then(|h| h.port.clone()),
            Some(gone),
            "the port stays as saved"
        );
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert_eq!(msg.matches("Monitors").count(), 1, "{msg}");
        assert!(msg.contains("Unplugged Card"), "{msg}");
        assert!(msg.contains("not connected"), "{msg}");
    });
}

#[test]
fn hardware_on_a_non_bus_is_dropped_with_a_warning() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("non_bus");
        let mut app = app_with_hardware_bus(BusHardware::new(HardwareKind::Output));
        app.save.home = crate::app_state::ProjectHome::Saved(dir.0.clone());
        app.save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let mut file = project::read(&dir.0).expect("read back");
        file.tracks[0].kind = "recording".to_string();
        project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).expect("write back");

        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.0.clone()).expect("opens anyway");
        assert!(reloaded.tracks[0].hardware().is_none());
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("not a Bus"), "{msg}");
    });
}

/// An Output Bus and an Input Bus roped together with a measured latency.
fn roped_pair() -> SlimphonicApp {
    let mut app = app_with_hardware_bus(BusHardware::new(HardwareKind::Output));
    let input = app.add_track(InstrumentKind::Bus);
    app.tracks[input].name = "Return".to_string();
    app.tracks[input].set_hardware(Some(BusHardware::new(HardwareKind::Input)));
    let (out_id, in_id) = (app.tracks[0].id, app.tracks[input].id);
    assert_eq!(app.connect_hardware_rope(out_id, in_id), Ok(()));
    app.tracks[input].latency_base_frames = 480;
    app.tracks[input].latency_trim = -0.25;
    app.tracks[input].latency_measured_for = Some(out_id);
    app
}

#[test]
fn the_pair_and_its_latency_round_trip() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("pair");
        let mut app = roped_pair();
        let reloaded = saved_and_reloaded(&mut app, &dir);
        let (out, input) = (&reloaded.tracks[0], &reloaded.tracks[1]);
        assert_eq!(input.returns_from, Some(out.id));
        assert_eq!(input.latency_base_frames, 480);
        assert_eq!(input.latency_trim, -0.25);
        assert_eq!(input.latency_measured_for, Some(out.id));
        assert_eq!(input.applied_latency_frames(), 360);
        assert_eq!(reloaded.returns_into(out.id), vec![input.id]);
    });
}

#[test]
fn a_hardware_rope_to_a_missing_bus_survives_open_and_save_untouched() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("missing_rope");
        let mut app = roped_pair();
        hand_edited(&mut app, &dir, |file| {
            file.tracks[1].returns_from = Some(9999);
        });
        let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
        reloaded.open_project(dir.0.clone()).expect("opens anyway");
        let input = reloaded.tracks[1].id;
        assert_eq!(reloaded.tracks[1].returns_from, Some(9999), "kept");
        assert_eq!(reloaded.tracks[1].latency_base_frames, 480);
        assert!(reloaded.hardware_rope_edges().is_empty(), "not in effect");
        let why: Vec<String> = reloaded
            .routing_view()
            .unresolved_for(crate::RouteTarget::Track(input))
            .map(|(_, why)| why)
            .collect();
        assert_eq!(why, ["waiting for track 9999"]);
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(!msg.contains("rope dropped"), "{msg}");
        reloaded
            .save_project(crate::app_state::SaveTier::Manual)
            .expect("save");
        let file = project::read(&dir.0).expect("read back");
        assert_eq!(file.tracks[1].returns_from, Some(9999));
    });
}

fn hand_edited(
    app: &mut SlimphonicApp,
    dir: &TempDir,
    edit: impl FnOnce(&mut project::ProjectFile),
) {
    app.save.home = crate::app_state::ProjectHome::Saved(dir.0.clone());
    app.save_project(crate::app_state::SaveTier::Manual)
        .expect("save");
    let mut file = project::read(&dir.0).expect("read back");
    edit(&mut file);
    project::write(&dir.0, &file, crate::platform::fs::Durability::Synced).expect("write back");
}

fn reopened(dir: &TempDir) -> SlimphonicApp {
    let mut reloaded = SlimphonicApp::new(egui::Context::default(), None, None);
    reloaded.open_project(dir.0.clone()).expect("opens anyway");
    reloaded
}

#[test]
fn a_cable_that_closes_a_loop_with_a_loaded_rope_is_cut_and_the_rope_stays_in_effect() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("rope_loop");
        let mut app = roped_pair();
        let out_id = app.tracks[0].id;
        hand_edited(&mut app, &dir, |file| {
            // The Input Bus also routes to the Output Bus it returns from.
            file.tracks[1].route_targets.push(project::RouteEdgeData {
                target: project::RouteTargetData::Track { track_id: out_id },
                gain: 100.0,
            });
        });
        let reloaded = reopened(&dir);
        let input = reloaded.tracks[1].id;
        assert_eq!(
            reloaded.tracks[1].returns_from,
            Some(out_id),
            "the rope is kept"
        );
        assert_eq!(
            reloaded.tracks[1].latency_base_frames, 480,
            "the latency stays"
        );
        // A rope is a physical patch: the cable that closes the loop is the one cut.
        assert_eq!(reloaded.hardware_rope_edges(), [(out_id, input)]);
        assert!(
            (reloaded.routing_view().routes_of(input).iter())
                .all(|e| e.target != crate::RouteTarget::Track(out_id)),
            "the cable is cut"
        );
        let why: Vec<String> = reloaded
            .routing_view()
            .unresolved_for(crate::RouteTarget::Track(input))
            .map(|(_, why)| why)
            .collect();
        assert_eq!(why, ["would close a loop"]);
    });
}

#[test]
fn ropes_into_a_loaded_input_bus_are_dropped_with_a_line() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("foreign_rope");
        let mut app = roped_pair();
        let track = app.add_track(InstrumentKind::Sample);
        let (track_id, in_id) = (app.tracks[track].id, app.tracks[1].id);
        hand_edited(&mut app, &dir, |file| {
            file.tracks[track]
                .route_targets
                .push(project::RouteEdgeData {
                    target: project::RouteTargetData::Track { track_id: in_id },
                    gain: 100.0,
                });
        });
        let reloaded = reopened(&dir);
        let loaded = reloaded.tracks.iter().find(|t| t.id == track_id).unwrap();
        assert!(
            loaded
                .route_targets
                .iter()
                .all(|e| e.target != RouteTarget::Track(in_id)),
            "the plain rope into the Input Bus is gone"
        );
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(
            msg.contains("removed: an Input Bus's IN takes only the hardware rope"),
            "{msg}"
        );
        assert_eq!(reloaded.tracks[1].returns_from, Some(reloaded.tracks[0].id));
    });
}

#[test]
fn an_output_bus_with_effects_loads_without_them_and_says_so() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("output_effects");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let bus = app.add_track(InstrumentKind::Bus);
        app.tracks[bus].name = "Monitors".to_string();
        let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
        let info = std::sync::Arc::new(
            crate::clap_host::plugins_in_file(&path)
                .expect("the bundled gate scans")
                .remove(0),
        );
        let chain = app.tracks[bus].track.clone();
        app.add_effect_to_chain(&chain.effects, &crate::AnyPluginInfo::from_arc(info));
        assert_eq!(chain.effects.snapshot().len(), 1);
        // A hand-edited file: the kind changed to Output behind the window's back.
        app.tracks[bus].set_hardware(Some(BusHardware::new(HardwareKind::Output)));
        let reloaded = saved_and_reloaded(&mut app, &dir);
        assert!(reloaded.tracks[0].track.effects.snapshot().is_empty());
        let msg = reloaded.status.text().unwrap_or_default().to_string();
        assert!(msg.contains("Monitors"), "{msg}");
        assert!(msg.contains("effects were dropped"), "{msg}");
    });
}

#[test]
fn a_send_track_survives_save_and_reload() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("send_track");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let bus = app.add_track(InstrumentKind::Bus);
        let bus = app.tracks[bus].id;
        app.apply_bus_action(
            bus,
            crate::ui::bus_window::BusAction::SetKind(Some(HardwareKind::Output)),
        );
        app.apply_bus_action(
            bus,
            crate::ui::bus_window::BusAction::SetSignal(Signal::Midi),
        );
        app.apply_bus_action(
            bus,
            crate::ui::bus_window::BusAction::SetPort(Some(PortPick::Midi {
                id: DeviceId::new("synth"),
                channel: 1,
            })),
        );
        let reloaded = saved_and_reloaded(&mut app, &dir);
        let send = reloaded
            .tracks
            .iter()
            .find(|t| t.linked_to == Some(bus))
            .expect("the send track is still linked to its Bus");
        assert!(send.is_send_track() && send.kind.takes_midi_clips_without_instrument());
        assert_eq!(
            send.kind,
            crate::TrackKind::Midi,
            "saved and reloaded by its own tag"
        );
        assert_eq!(send.parent_id, Some(bus));
        assert!(send
            .route_targets
            .iter()
            .any(|e| e.target == crate::RouteTarget::Track(bus)));
    });
}

#[test]
fn a_linked_track_under_a_plain_bus_is_unlinked_on_load_with_a_line() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("plain_bus_child");
        let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
        let bus = app.add_track(InstrumentKind::Bus);
        let bus = app.tracks[bus].id;
        let child = app.add_empty_instrument_track();
        let child = app.tracks[child].id;
        // What a send track looks like once its Bus has lost its hardware (a hand-edited file).
        let idx = app.tracks.iter().position(|t| t.id == child).unwrap();
        app.tracks[idx].kind = crate::TrackKind::Midi;
        app.tracks[idx].parent_id = Some(bus);
        app.tracks[idx].linked_to = Some(bus);
        let reloaded = saved_and_reloaded(&mut app, &dir);
        let track = reloaded.tracks.iter().find(|t| t.id == child).unwrap();
        assert_eq!((track.linked_to, track.parent_id), (None, None));
        assert!(!track.is_send_track() && !track.is_take_track());
        let message = reloaded.status.text().unwrap_or_default().to_string();
        assert!(
            message.contains("is not its kind: unlinked (clips kept)"),
            "the load says so: {message}"
        );
    });
}

#[test]
fn a_stale_child_is_unlinked_on_load_with_a_line_and_lanes_are_left_alone() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("stale_child");
        let mut app = app_with_hardware_bus(BusHardware::new(HardwareKind::Output));
        let bus = app.tracks[0].id;
        let child = app.add_empty_instrument_track();
        let child = app.tracks[child].id;
        let idx = app.tracks.iter().position(|t| t.id == child).unwrap();
        app.tracks[idx].kind = crate::TrackKind::Midi;
        app.tracks[idx].parent_id = Some(bus);
        app.tracks[idx].linked_to = Some(bus);
        app.tracks[idx].route_targets.push(crate::RouteEdge {
            target: RouteTarget::Track(bus),
            gain: 100.0,
        });
        let reloaded = saved_and_reloaded(&mut app, &dir);
        let track = reloaded.tracks.iter().find(|t| t.id == child).unwrap();
        assert_eq!((track.linked_to, track.parent_id), (None, None));
        assert!(track.bus_child.is_none());
        assert!(
            track
                .route_targets
                .iter()
                .all(|e| e.target != RouteTarget::Track(bus)),
            "the route into the Bus is cut"
        );
        let message = reloaded.status.text().unwrap_or_default().to_string();
        assert!(
            message.contains(&format!(
                "{} was linked to Monitors but is not its kind: unlinked (clips kept)",
                track.name
            )),
            "{message}"
        );
    });
}

/// No MIDI port exists in a test: an idle run stands in for the opened one.
fn open_midi_port(app: &mut SlimphonicApp, bus: u64) {
    let queue = Arc::new(crate::midi::note_sender::NoteOutQueue::new());
    app.hardware_buses.midi_runs.insert(
        bus,
        crate::app_state::MidiOutRun {
            port: DeviceId::new("synth"),
            sender: crate::midi::note_sender::NoteSender::idle_for_test(queue.clone()),
            queue,
        },
    );
}

/// A saved song with an Audio Output Bus and a MIDI Output Bus, both published to the engine:
/// `(app, audio bus id, MIDI bus id)`.
fn app_with_both_output_buses(dir: &TempDir) -> (SlimphonicApp, u64, u64) {
    use crate::ui::bus_window::BusAction;
    let mut app = SlimphonicApp::new(egui::Context::default(), None, None);
    let mut output_bus = |signal, port| {
        let idx = app.add_track(InstrumentKind::Bus);
        let id = app.tracks[idx].id;
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
        app.apply_bus_action(id, BusAction::SetSignal(signal));
        app.apply_bus_action(id, BusAction::SetPort(Some(port)));
        id
    };
    let audio = output_bus(
        Signal::Audio,
        PortPick::Audio {
            device: "Card".into(),
            ports: vec!["Card:playback_3".into()],
        },
    );
    let midi = output_bus(
        Signal::Midi,
        PortPick::Midi {
            id: DeviceId::new("synth"),
            channel: 1,
        },
    );
    open_midi_port(&mut app, midi);
    app.publish_hardware();
    app.save.home = crate::app_state::ProjectHome::Saved(dir.0.clone());
    app.save_project(crate::app_state::SaveTier::Manual)
        .expect("save");
    (app, audio, midi)
}

/// Each Bus's engine handle has its hardware output and its MIDI target.
fn assert_buses_reach_the_engine(app: &SlimphonicApp, audio: u64, midi: u64, when: &str) {
    let handle = |id: u64| {
        app.tracks
            .iter()
            .find(|t| t.id == id)
            .unwrap()
            .track
            .clone()
    };
    let (out, _) = handle(audio).hardware_targets();
    assert!(
        out.is_some(),
        "{when}: the Audio Output Bus has no hardware output"
    );
    let (_, target) = handle(midi).hardware_targets();
    assert!(target, "{when}: the MIDI Output Bus has no MIDI target");
}

#[test]
fn reopening_the_same_song_publishes_its_hardware_buses_to_the_new_tracks() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("reopen_publish");
        let (mut app, audio, midi) = app_with_both_output_buses(&dir);
        app.open_project(dir.0.clone()).expect("opens");
        open_midi_port(&mut app, midi);
        app.sync_hardware_buses();
        assert_buses_reach_the_engine(&app, audio, midi, "after reopening");
    });
}

#[test]
fn reverting_publishes_the_hardware_buses_to_the_new_tracks() {
    crate::settings::with_temp_config_home(|| {
        let dir = TempDir::new("revert_publish");
        let (mut app, audio, midi) = app_with_both_output_buses(&dir);
        let version = app.list_versions().remove(0);
        app.revert_to(&version).expect("reverts");
        open_midi_port(&mut app, midi);
        app.sync_hardware_buses();
        assert_buses_reach_the_engine(&app, audio, midi, "after Revert");
    });
}
