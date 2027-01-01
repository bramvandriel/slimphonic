#[test]
fn aux_ports_pair_even_with_odd() {
    let ports: Vec<String> = (0..4).map(|n| format!("sys:playback_AUX{n}")).collect();
    assert_eq!(stereo_pairs(&ports), [(0, 1), (2, 3)]);
    assert_eq!(
        stereo_pairs(&ports[1..]),
        [(1, 2)],
        "AUX1 has no even partner"
    );
}

use super::*;
use crate::{InstrumentKind, RouteTarget};

fn app_with_bus() -> (SlimphonicApp, u64) {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::Bus);
    let id = app.tracks[idx].id;
    (app, id)
}

fn hardware_of(app: &SlimphonicApp, id: u64) -> Option<BusHardware> {
    app.tracks
        .iter()
        .find(|t| t.id == id)
        .and_then(|t| t.hardware().cloned())
}

#[test]
fn stop_recording_is_the_main_windows_stop() {
    let (mut app, id) = app_with_bus();
    app.playing = true;
    app.playhead_beats = 6.0;
    app.apply_bus_action(id, BusAction::StopRecording);
    assert!(!app.playing);
    assert_eq!(app.playhead_beats, 0.0);
}

#[test]
fn changing_the_kind_clears_the_port_in_one_undo_step() {
    let (mut app, id) = app_with_bus();
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    let port = PortPick::Audio {
        device: "Card".into(),
        ports: vec!["out_1".into(), "out_2".into()],
    };
    app.apply_bus_action(id, BusAction::SetPort(Some(port.clone())));
    assert_eq!(hardware_of(&app, id).unwrap().port, Some(port.clone()));

    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
    let now = hardware_of(&app, id).unwrap();
    assert_eq!((now.kind, now.port), (HardwareKind::Input, None));

    app.undo();
    let back = hardware_of(&app, id).unwrap();
    assert_eq!((back.kind, back.port), (HardwareKind::Output, Some(port)));
}

#[test]
fn a_signal_change_that_deletes_a_held_take_track_is_refused_and_a_port_pick_is_free() {
    let (mut app, bus) = app_with_bus();
    app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
    let take = app.ensure_child_track(bus).expect("an Input Bus has one");
    let held = PieceName::Lane(take);
    app.save.locks.others.insert(held, "studio-pc".into());
    app.apply_bus_action(bus, BusAction::SetPort(Some(two_ports())));
    assert!(hardware_of(&app, bus).unwrap().port.is_some(), "free");

    let depth = app.undo.undo_stack.len();
    app.apply_bus_action(bus, BusAction::SetSignal(Signal::Midi));
    assert_eq!(hardware_of(&app, bus).unwrap().signal, Signal::Audio);
    assert_eq!(app.undo.undo_stack.len(), depth);
    assert_eq!(app.status.text(), app.edit_refusal(held).as_deref());

    app.save.locks.others.clear();
    app.apply_bus_action(bus, BusAction::SetSignal(Signal::Midi));
    assert_eq!(hardware_of(&app, bus).unwrap().signal, Signal::Midi);
    assert!(!app.tracks.iter().any(|t| t.id == take), "free, it goes");
}

#[test]
fn changing_the_signal_clears_the_port_and_a_repeat_pick_is_no_undo_step() {
    let (mut app, id) = app_with_bus();
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    let depth = app.undo.undo_stack.len();
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    assert_eq!(app.undo.undo_stack.len(), depth);
    app.apply_bus_action(
        id,
        BusAction::SetPort(Some(PortPick::Midi {
            id: DeviceId::new("x"),
            channel: 1,
        })),
    );
    assert_eq!(hardware_of(&app, id).unwrap().port, None, "wrong signal");
    app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
    assert_eq!(hardware_of(&app, id).unwrap().signal, Signal::Midi);
    app.apply_bus_action(id, BusAction::SetKind(None));
    assert_eq!(hardware_of(&app, id), None);
}

#[test]
fn a_group_takes_no_hardware_action() {
    let mut app = SlimphonicApp::for_test();
    let idx = app.add_track(InstrumentKind::Bus);
    app.tracks[idx].kind = TrackKind::Group;
    let id = app.tracks[idx].id;
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    assert_eq!(hardware_of(&app, id), None);
    assert!(app.bus_view(id).is_none());
}

fn fake_app() -> (SlimphonicApp, crate::audio_backend::fake::FakeDriver) {
    let (backend, driver) = crate::audio_backend::fake::FakeBackend::new((48_000, 48_000));
    let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
    let app = SlimphonicApp::new(eframe::egui::Context::default(), Some(engine), None);
    (app, driver)
}

fn two_ports() -> PortPick {
    PortPick::Audio {
        device: "Card".into(),
        ports: vec!["Card:playback_3".into(), "Card:playback_4".into()],
    }
}

#[test]
fn port_pick_to_input_pick_maps_mono_and_stereo() {
    let ports = |p: &[&str]| p.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let mono = port_pick_to_input_pick("dev", &ports(&["Input 3"]), 4).unwrap();
    assert_eq!(mono.source_id, "dev");
    assert_eq!(mono.source_channels, 4);
    assert_eq!(mono.channels, InputChannels::Mono(2));
    let stereo = port_pick_to_input_pick("dev", &ports(&["Input 1", "Input 2"]), 4).unwrap();
    assert_eq!(stereo.channels, InputChannels::Stereo(0, 1));
    assert!(port_pick_to_input_pick("dev", &ports(&["Input 5"]), 4).is_none());
    assert!(port_pick_to_input_pick("dev", &ports(&["Input 0"]), 4).is_none());
    assert!(port_pick_to_input_pick("dev", &ports(&["out_1"]), 4).is_none());
    assert!(port_pick_to_input_pick("dev", &ports(&[]), 4).is_none());
    assert!(
        port_pick_to_input_pick("dev", &ports(&["Input 1", "Input 2", "Input 3"]), 4).is_none()
    );
}

#[test]
fn a_hardware_input_bus_shows_its_input_knobs() {
    let (mut app, id) = app_with_bus();
    let bus = |app: &SlimphonicApp| app.tracks.iter().position(|t| t.id == id).unwrap();
    assert!(!app.tracks[bus(&app)].shows_input_knobs(), "a plain Bus");
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    assert!(!app.tracks[bus(&app)].shows_input_knobs(), "an Output Bus");
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
    assert!(app.tracks[bus(&app)].shows_input_knobs(), "an Input Bus");
    let listed = crate::parameters::list_parameters(&app.tracks, None)
        .iter()
        .filter(|p| {
            matches!(p.id, crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackStrip(t), index)
                if t == id && (index == crate::parameters::strip::INPUT_GAIN
                    || index == crate::parameters::strip::INPUT_PAN))
        })
        .count();
    assert_eq!(listed, 2, "automatable again");
    app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
    assert!(
        !app.tracks[bus(&app)].shows_input_knobs(),
        "a MIDI Input Bus"
    );
}

#[test]
fn a_bus_of_every_kind_lists_its_input_gain_and_pan_as_parameters() {
    let (mut app, id) = app_with_bus();
    let listed = |app: &SlimphonicApp| {
        crate::parameters::list_parameters(&app.tracks, None)
            .iter()
            .filter(|p| {
                matches!(p.id, crate::parameters::ParameterId::PluginParam(
                    crate::parameters::ParameterOwner::TrackStrip(t), index)
                    if t == id && (index == crate::parameters::strip::INPUT_GAIN
                        || index == crate::parameters::strip::INPUT_PAN))
            })
            .count()
    };
    for kind in [None, Some(HardwareKind::Output), Some(HardwareKind::Input)] {
        app.apply_bus_action(id, BusAction::SetKind(kind));
        assert_eq!(listed(&app), 2, "{kind:?}");
    }
    app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
    assert_eq!(listed(&app), 2, "a MIDI Input Bus");
}

#[test]
fn only_a_samples_track_has_no_input_knobs_in_the_model() {
    let (mut app, _) = app_with_bus();
    let recording = app.add_track(InstrumentKind::Recording);
    let sample = app.add_track(InstrumentKind::Sample);
    assert!(
        !app.tracks[recording].shows_input_knobs(),
        "unbound: not drawn"
    );
    assert!(app.tracks[recording].has_input_knobs());
    assert!(!app.tracks[sample].shows_input_knobs());
    assert!(!app.tracks[sample].has_input_knobs());
}

#[test]
fn a_bus_keeps_its_input_gain_and_pan_when_its_role_changes() {
    let (mut app, id) = app_with_bus();
    let at = |app: &SlimphonicApp| app.tracks.iter().position(|t| t.id == id).unwrap();
    let knobs = |app: &SlimphonicApp| {
        let t = &app.tracks[at(app)].track;
        (t.input_gain(), t.input_pan())
    };
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
    let i = at(&app);
    app.tracks[i].track.set_input_gain(63.0);
    app.tracks[i].track.set_input_pan(20.0);
    app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
    assert_eq!(knobs(&app), (63.0, 20.0), "the knobs are hidden, not reset");
    app.undo();
    assert_eq!(knobs(&app), (63.0, 20.0), "undo");
    app.redo();
    assert_eq!(knobs(&app), (63.0, 20.0), "redo");
    app.apply_bus_action(id, BusAction::SetKind(None));
    assert_eq!(knobs(&app), (63.0, 20.0), "a plain Bus again");
}

#[test]
fn accepts_audio_input_for_recording_and_input_bus_only() {
    let (mut app, id) = app_with_bus();
    let bus = |app: &SlimphonicApp| app.tracks.iter().position(|t| t.id == id).unwrap();
    assert!(!app.tracks[bus(&app)].accepts_audio_input(), "a plain Bus");
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    assert!(
        !app.tracks[bus(&app)].accepts_audio_input(),
        "an Output Bus"
    );
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
    assert!(app.tracks[bus(&app)].accepts_audio_input(), "an Input Bus");
    app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
    assert!(
        !app.tracks[bus(&app)].accepts_audio_input(),
        "a MIDI Input Bus"
    );
    let recording = app.add_track(InstrumentKind::Recording);
    assert!(app.tracks[recording].accepts_audio_input());
    let instrument = app.add_track(InstrumentKind::Sample);
    assert!(!app.tracks[instrument].accepts_audio_input());
}

#[test]
fn an_output_bus_stages_no_master_edge() {
    let (mut app, _driver) = fake_app();
    let idx = app.add_track(InstrumentKind::Bus);
    let id = app.tracks[idx].id;
    app.stage_routes();
    assert!(
        app.tracks[idx].track.stages_master_edge(),
        "a plain Bus feeds Master"
    );
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    app.stage_routes();
    assert!(!app.tracks[idx].track.stages_master_edge());
    app.apply_bus_action(id, BusAction::SetKind(None));
    app.stage_routes();
    assert!(app.tracks[idx].track.stages_master_edge(), "plain again");
}

#[test]
fn publishing_an_output_bus_asks_the_stream_for_its_ports_and_keeps_its_slots() {
    let (mut app, driver) = fake_app();
    driver.set_output_devices(vec![OutputDevice {
        name: "Card".to_string(),
        ports: vec!["Card:playback_3".to_string(), "Card:playback_4".to_string()],
    }]);
    let idx = app.add_track(InstrumentKind::Bus);
    let id = app.tracks[idx].id;
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    app.apply_bus_action(id, BusAction::SetPort(Some(two_ports())));
    let asked = driver.extra_outputs();
    assert_eq!(asked.len(), 2);
    assert_eq!(asked[0].links, vec!["Card:playback_3"]);
    assert_eq!(asked[1].links, vec!["Card:playback_4"]);
    assert_ne!(asked[0].slot, asked[1].slot);
    // A repeat publish with nothing changed leaves the slots alone.
    app.publish_hardware();
    assert_eq!(driver.extra_outputs(), asked);
    app.apply_bus_action(id, BusAction::SetKind(None));
    assert!(
        driver.extra_outputs().is_empty(),
        "a plain Bus again asks for none"
    );
}

#[test]
fn a_kind_change_to_output_is_refused_with_effects() {
    let (mut app, _driver) = fake_app();
    let idx = app.add_track(InstrumentKind::Bus);
    let id = app.tracks[idx].id;
    let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
    let info = std::sync::Arc::new(
        crate::clap_host::plugins_in_file(&path)
            .expect("the bundled gate scans")
            .remove(0),
    );
    let track = app.tracks[idx].track.clone();
    app.add_effect_to_chain(
        &track.effects,
        &crate::AnyPluginInfo::from_arc(info.clone()),
    );
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    assert_eq!(hardware_of(&app, id), None);
    assert_eq!(app.status.text(), Some("Remove this Bus's effects first"));
    // An Input Bus keeps its chain; only Output refuses.
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
    assert!(hardware_of(&app, id).is_some());

    let other = app.add_track(InstrumentKind::Bus);
    let other_id = app.tracks[other].id;
    app.apply_bus_action(other_id, BusAction::SetKind(Some(HardwareKind::Output)));
    let chain = app.tracks[other].track.clone();
    app.add_effect_to_chain(&chain.effects, &crate::AnyPluginInfo::from_arc(info));
    assert!(
        chain.effects.snapshot().is_empty(),
        "no effect lands on an Output Bus"
    );
    assert_eq!(app.status.text(), Some(OUTPUT_BUS_TAKES_NO_EFFECTS));
}

#[test]
fn picking_an_input_bus_port_binds_its_input_without_renaming_or_arming() {
    let (mut app, _driver) = fake_app();
    let idx = app.add_track(InstrumentKind::Bus);
    let id = app.tracks[idx].id;
    app.input_sources.push(crate::audio_input::InputSource {
        id: "card".to_string(),
        display_name: "Card".to_string(),
        product_name: None,
        mic_port: None,
        card: None,
        port_description: None,
        channels: 4,
        kind: crate::audio_input::InputSourceKind::Interface,
        monitors_default_output: false,
    });
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
    let name = app.tracks[idx].name.clone();
    app.apply_bus_action(
        id,
        BusAction::SetPort(Some(PortPick::Audio {
            device: "card".into(),
            ports: vec!["Input 3".into(), "Input 4".into()],
        })),
    );
    let binding = app.tracks[idx].audio_input.as_ref().expect("bound");
    assert_eq!(binding.channels, InputChannels::Stereo(2, 3));
    assert!(matches!(binding.arm, crate::ArmState::Off));
    assert_eq!(app.tracks[idx].name, name);
    app.apply_bus_action(id, BusAction::SetPort(None));
    assert!(app.tracks[idx].audio_input.is_none(), "no port, no binding");
}

#[test]
fn a_midi_output_bus_makes_the_tracks_roped_into_it_log_their_notes() {
    let (mut app, _driver) = fake_app();
    let source = app.add_track(InstrumentKind::Bus);
    let bus = app.add_track(InstrumentKind::Bus);
    let (source_id, bus_id) = (app.tracks[source].id, app.tracks[bus].id);
    assert!(app.connect_route(source_id, RouteTarget::Track(bus_id), 100.0));
    app.stage_routes();
    assert_eq!(app.tracks[source].track.note_listeners(), 0);
    app.apply_bus_action(bus_id, BusAction::SetKind(Some(HardwareKind::Output)));
    app.apply_bus_action(bus_id, BusAction::SetSignal(Signal::Midi));
    app.apply_bus_action(
        bus_id,
        BusAction::SetPort(Some(PortPick::Midi {
            id: DeviceId::new("not-plugged-in"),
            channel: 3,
        })),
    );
    app.stage_routes();
    assert_eq!(app.tracks[source].track.note_listeners(), 1);
    assert!(
        app.status.text().is_some_and(|m| m.contains("not found")),
        "a port that cannot open says so: {:?}",
        app.status.text()
    );
}

#[test]
fn the_lists_say_when_a_saved_port_is_gone() {
    let lists = PortLists {
        audio: vec![PortGroup {
            device: "Card".into(),
            label: "Card".into(),
            ports: vec!["out_1".into(), "out_2".into()],
        }],
        ..Default::default()
    };
    let audio = |device: &str, port: &str| BusHardware {
        kind: HardwareKind::Output,
        signal: Signal::Audio,
        port: Some(PortPick::Audio {
            device: device.into(),
            ports: vec![port.into()],
        }),
    };
    assert!(!lists.lacks(&audio("Card", "out_2")));
    assert!(lists.lacks(&audio("Card", "out_3")));
    assert!(lists.lacks(&audio("Other", "out_1")));
    assert!(!lists.lacks(&BusHardware::new(HardwareKind::Output)));
}

/// An Output Bus, an Input Bus and a plain track, as ids.
fn rope_rig() -> (SlimphonicApp, u64, u64, u64) {
    let (mut app, out) = app_with_bus();
    let input = app.add_track(InstrumentKind::Bus);
    let input = app.tracks[input].id;
    let track = app.add_track(InstrumentKind::Sample);
    let track = app.tracks[track].id;
    app.apply_bus_action(out, BusAction::SetKind(Some(HardwareKind::Output)));
    app.apply_bus_action(input, BusAction::SetKind(Some(HardwareKind::Input)));
    (app, out, input, track)
}

fn bus(app: &SlimphonicApp, id: u64) -> &Track {
    app.tracks.iter().find(|t| t.id == id).unwrap()
}

#[test]
fn a_hardware_rope_blocks_a_loop_back() {
    let (mut app, out, input, track) = rope_rig();
    assert!(app.connect_route(input, crate::RouteTarget::Track(track), 100.0));
    assert!(app.connect_route(track, crate::RouteTarget::Track(out), 100.0));
    assert!(app.connect_hardware_rope(out, input).is_err());
    assert_eq!(bus(&app, input).returns_from, None);
    // The other way round: with the rope there, closing the loop is refused.
    let (mut app, out, input, track) = rope_rig();
    assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
    assert!(app.connect_route(input, crate::RouteTarget::Track(track), 100.0));
    assert!(!app.connect_route(track, crate::RouteTarget::Track(out), 100.0));
    // Grouping asks the same: a Group that feeds the Output Bus cannot take the Input Bus.
    let (mut app, out, input, track) = rope_rig();
    assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
    let group = app.group_tracks(&[track]).expect("grouped");
    assert!(app.connect_route(group, crate::RouteTarget::Track(out), 100.0));
    assert!(!app.drop_tracks(input, crate::track_hierarchy::DropSlot::Into(group)));
}

#[test]
fn a_second_hardware_rope_is_refused() {
    let (mut app, out, input, _) = rope_rig();
    let second = app.add_track(InstrumentKind::Bus);
    let second = app.tracks[second].id;
    app.apply_bus_action(second, BusAction::SetKind(Some(HardwareKind::Input)));
    assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
    assert_eq!(app.returns_into(out), vec![input]);
    assert!(app.connect_hardware_rope(out, second).is_err());
    assert_eq!(
        app.status.text(),
        Some("An Output Bus returns to one Input Bus for now")
    );
    assert_eq!(bus(&app, second).returns_from, None);
}

#[test]
fn a_plain_rope_onto_an_input_bus_is_refused() {
    let (mut app, _, input, track) = rope_rig();
    assert!(!app.connect_route(track, crate::RouteTarget::Track(input), 100.0));
    assert_eq!(
        app.status.text(),
        Some("An Input Bus's IN takes only an Output Bus's rope")
    );
    assert!(app.tracks.iter().all(|t| t
        .route_targets
        .iter()
        .all(|e| e.target != crate::RouteTarget::Track(input))));
}

#[test]
fn disconnecting_keeps_the_latency_and_reconnecting_the_same_pair_applies_it() {
    let (mut app, out, input, _) = rope_rig();
    assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
    let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
    app.tracks[idx].latency_base_frames = 480;
    app.tracks[idx].latency_trim = 0.1;
    app.tracks[idx].latency_measured_for = Some(out);
    assert_eq!(app.tracks[idx].applied_latency_frames(), 528);
    app.disconnect_hardware_rope(input);
    assert_eq!(app.tracks[idx].returns_from, None);
    assert_eq!(app.tracks[idx].latency_base_frames, 480);
    assert_eq!(
        app.tracks[idx].track.return_latency(),
        0,
        "no rope, no delay"
    );
    assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
    assert_eq!(app.tracks[idx].applied_latency_frames(), 528);
    assert_eq!(app.tracks[idx].track.return_latency(), 528);
    // Disconnect is one undo step.
    app.disconnect_hardware_rope(input);
    app.undo();
    assert_eq!(bus(&app, input).returns_from, Some(out));
}

#[test]
fn a_different_output_bus_starts_unmeasured() {
    let (mut app, out, input, _) = rope_rig();
    let other = app.add_track(InstrumentKind::Bus);
    let other = app.tracks[other].id;
    app.apply_bus_action(other, BusAction::SetKind(Some(HardwareKind::Output)));
    assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
    let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
    app.tracks[idx].latency_base_frames = 480;
    app.tracks[idx].latency_measured_for = Some(out);
    app.disconnect_hardware_rope(input);
    assert_eq!(app.connect_hardware_rope(other, input), Ok(()));
    assert_eq!(app.tracks[idx].latency_base_frames, 0);
    assert_eq!(app.tracks[idx].latency_measured_for, None);
    assert_eq!(app.tracks[idx].applied_latency_frames(), 0);
}

#[test]
fn the_applied_latency_is_capped_at_what_the_delay_lines_hold() {
    let (mut app, _, input, _) = rope_rig();
    let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
    app.tracks[idx].latency_base_frames = u32::MAX;
    app.tracks[idx].latency_trim = 1.0;
    assert_eq!(
        app.tracks[idx].applied_latency_frames() as usize,
        crate::audio::MAX_COMPENSATION_SAMPLES
    );
    app.tracks[idx].latency_base_frames = 100;
    app.tracks[idx].latency_trim = -1.0;
    assert_eq!(app.tracks[idx].applied_latency_frames(), 0);
}

#[test]
fn an_unmuted_take_track_adds_no_latency_and_silences_the_output_bus() {
    let (mut app, out, input, _) = rope_rig();
    assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
    let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
    app.tracks[idx].latency_base_frames = 480;
    app.publish_hardware();
    let take = app.ensure_child_track(input).expect("an Input Bus has one");
    let take = app.tracks.iter().position(|t| t.id == take).unwrap();
    assert!(app.tracks[take].muted, "a new take track starts muted");
    let expected = match app.tracks[take].kind {
        TrackKind::Recording => "Take",
        _ => "MIDI",
    };
    assert_eq!(app.tracks[take].name, expected);
    assert_eq!(app.tracks[idx].track.return_latency(), 480, "live");
    assert!(app.silenced_outputs().is_empty());
    app.tracks[take].muted = false;
    app.sync_take_tracks();
    assert_eq!(app.tracks[idx].track.return_latency(), 0, "plays takes");
    assert_eq!(app.silenced_outputs(), vec![out]);
    app.tracks[take].muted = true;
    app.sync_take_tracks();
    assert_eq!(app.tracks[idx].track.return_latency(), 480);
}

#[test]
fn an_output_bus_made_plain_takes_its_rope_out_of_effect_and_keeps_the_latency() {
    let (mut app, out, input, _) = rope_rig();
    assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
    let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
    app.tracks[idx].latency_base_frames = 480;
    app.apply_bus_action(out, BusAction::SetKind(None));
    app.sync_hardware_buses();
    assert_eq!(bus(&app, input).returns_from, Some(out), "stored, waiting");
    assert!(app.hardware_rope_edges().is_empty());
    assert!(app.returns_picture().is_empty());
    assert_eq!(bus(&app, input).latency_base_frames, 480);
}

/// A second hardware pair beside `rope_rig`'s, both roped: the ids `(out, input)` of each.
fn two_roped_pairs() -> (SlimphonicApp, [(u64, u64); 2]) {
    let (mut app, out, input, _) = rope_rig();
    let second_out = app.add_track(InstrumentKind::Bus);
    let second_out = app.tracks[second_out].id;
    let second_in = app.add_track(InstrumentKind::Bus);
    let second_in = app.tracks[second_in].id;
    app.apply_bus_action(second_out, BusAction::SetKind(Some(HardwareKind::Output)));
    app.apply_bus_action(second_in, BusAction::SetKind(Some(HardwareKind::Input)));
    for (from, to, frames) in [(out, input, 480), (second_out, second_in, 96)] {
        assert_eq!(app.connect_hardware_rope(from, to), Ok(()));
        app.tracks
            .iter_mut()
            .find(|t| t.id == to)
            .unwrap()
            .latency_base_frames = frames;
    }
    app.publish_hardware();
    (app, [(out, input), (second_out, second_in)])
}

#[test]
fn a_healthy_song_publishes_the_same_returns_as_before() {
    let (app, [(out, input), (second_out, second_in)]) = two_roped_pairs();
    let mut picture = app.returns_picture();
    picture.sort_unstable();
    let mut expected = vec![(input, out, 480, false), (second_in, second_out, 96, false)];
    expected.sort_unstable();
    assert_eq!(picture, expected);
    assert_eq!(app.hardware_buses.returns, app.returns_picture());
    assert_eq!(bus(&app, input).track.return_latency(), 480);
    assert_eq!(bus(&app, second_in).track.return_latency(), 96);
    let mut edges = app.hardware_rope_edges();
    edges.sort_unstable();
    assert_eq!(edges, [(out, input), (second_out, second_in)]);
}

#[test]
fn an_unresolved_hardware_rope_is_not_published_to_the_engine() {
    let (mut app, [(out, input), (second_out, second_in)]) = two_roped_pairs();
    app.apply_bus_action(out, BusAction::SetKind(None));
    app.sync_hardware_buses();
    assert_eq!(bus(&app, input).returns_from, Some(out), "still stored");
    assert_eq!(bus(&app, input).track.return_latency(), 0);
    assert_eq!(
        app.hardware_buses.returns,
        [(second_in, second_out, 96, false)]
    );
    assert_eq!(app.hardware_rope_edges(), [(second_out, second_in)]);
    let reason: Vec<String> = app
        .routing_view()
        .unresolved_for(crate::RouteTarget::Track(input))
        .map(|(_, why)| why)
        .collect();
    assert_eq!(reason.len(), 1, "{reason:?}");
}

#[test]
fn a_hardware_rope_works_again_when_its_bus_arrives() {
    let (mut app, [(out, input), _]) = two_roped_pairs();
    app.apply_bus_action(out, BusAction::SetKind(None));
    app.sync_hardware_buses();
    assert_eq!(bus(&app, input).track.return_latency(), 0);
    app.apply_bus_action(out, BusAction::SetKind(Some(HardwareKind::Output)));
    app.sync_hardware_buses();
    assert_eq!(bus(&app, input).track.return_latency(), 480);
    assert!(app.hardware_rope_edges().contains(&(out, input)));
    assert_eq!(
        app.routing_view()
            .unresolved_for(crate::RouteTarget::Track(input))
            .count(),
        0
    );
}

/// The cables in effect (what the engine plays, not what is stored) and the ropes in effect.
fn engine_edges(app: &SlimphonicApp) -> Vec<(u64, u64)> {
    let mut edges = app.hardware_rope_edges();
    let view = app.routing_view();
    for t in &app.tracks {
        for e in view.routes_of(t.id) {
            if let RouteTarget::Track(to) = e.target {
                edges.push((t.id, to));
            }
        }
    }
    edges
}

/// What the Mixer says about `id`'s rope or cable when it is not in effect.
fn rope_reasons(app: &SlimphonicApp, id: u64) -> Vec<String> {
    app.routing_view()
        .unresolved_for(crate::RouteTarget::Track(id))
        .map(|(_, why)| why)
        .collect()
}

/// The rope `out` -> `input` is stored, then `out` is made plain, the cable `input` -> `out` is
/// drawn (nothing sees the dormant rope) and `out` is made an Output Bus again.
fn rope_returning_into_a_loop() -> (SlimphonicApp, u64, u64) {
    let (mut app, out, input, _) = rope_rig();
    assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
    app.apply_bus_action(out, BusAction::SetKind(None));
    app.sync_hardware_buses();
    assert!(app.connect_route(input, RouteTarget::Track(out), 100.0));
    app.apply_bus_action(out, BusAction::SetKind(Some(HardwareKind::Output)));
    app.sync_hardware_buses();
    (app, out, input)
}

#[test]
fn a_cable_that_closes_a_loop_with_a_returning_rope_is_cut_and_the_rope_stays() {
    let (app, out, input) = rope_returning_into_a_loop();
    assert_eq!(bus(&app, input).returns_from, Some(out), "stored");
    assert_eq!(
        app.hardware_rope_edges(),
        [(out, input)],
        "the rope is published"
    );
    assert_eq!(app.returns_picture().len(), 1);
    assert!(app.connection_edges().contains(&(out, input)));
    assert!(
        !engine_edges(&app).contains(&(input, out)),
        "the cable is not in effect"
    );
    assert!(app.routes_between(input, RouteTarget::Track(out)), "stored");
    assert_eq!(rope_reasons(&app, input), ["would close a loop"]);
}

#[test]
fn a_cut_cable_comes_back_when_the_returning_rope_goes_plain_again() {
    let (mut app, out, input) = rope_returning_into_a_loop();
    app.apply_bus_action(out, BusAction::SetKind(None));
    app.sync_hardware_buses();
    assert!(app.hardware_rope_edges().is_empty());
    assert!(engine_edges(&app).contains(&(input, out)));
    // The rope is out (its bus is plain) but nothing is cut for a loop.
    assert_eq!(
        rope_reasons(&app, input),
        ["it no longer returns from an Output Bus"]
    );
}

/// Two Input Buses roped from one Output Bus: `(app, out, first, second)`, `first` the lower id.
fn two_ropes_from_one_output_bus() -> (SlimphonicApp, u64, u64, u64) {
    let (mut app, out, first, _) = rope_rig();
    let second = app.add_track(InstrumentKind::Bus);
    let second = app.tracks[second].id;
    app.apply_bus_action(second, BusAction::SetKind(Some(HardwareKind::Input)));
    assert_eq!(app.connect_hardware_rope(out, first), Ok(()));
    // The first is a plain Bus for a moment, so the second rope is allowed, then it is back.
    app.apply_bus_action(first, BusAction::SetKind(None));
    assert_eq!(app.connect_hardware_rope(out, second), Ok(()));
    app.apply_bus_action(first, BusAction::SetKind(Some(HardwareKind::Input)));
    app.sync_hardware_buses();
    assert!(first < second);
    (app, out, first, second)
}

#[test]
fn a_second_rope_from_one_output_bus_stays_out_of_effect() {
    let (app, out, first, second) = two_ropes_from_one_output_bus();
    assert_eq!(bus(&app, first).returns_from, Some(out), "stored");
    assert_eq!(bus(&app, second).returns_from, Some(out), "stored");
    // The lower track id keeps the Output Bus.
    assert_eq!(app.hardware_rope_edges(), [(out, first)]);
    assert!(rope_reasons(&app, first).is_empty());
    assert_eq!(
        rope_reasons(&app, second),
        ["its Output Bus already returns to another Input Bus"]
    );
    assert_eq!(bus(&app, second).track.return_latency(), 0);
}

#[test]
fn undo_and_redo_across_a_kind_change_never_publish_a_loop() {
    let (mut app, _, _) = rope_returning_into_a_loop();
    // Cables and ropes in effect together, as the engine sees them.
    let acyclic = |app: &SlimphonicApp| {
        let mut edges = engine_edges(app);
        while !edges.is_empty() {
            let Some(&(root, _)) = edges
                .iter()
                .find(|(from, _)| edges.iter().all(|(_, to)| to != from))
            else {
                return false;
            };
            edges.retain(|(from, _)| *from != root);
        }
        true
    };
    assert!(acyclic(&app));
    for _ in 0..3 {
        app.undo();
        app.sync_hardware_buses();
        assert!(acyclic(&app));
    }
    for _ in 0..3 {
        app.redo();
        app.sync_hardware_buses();
        assert!(acyclic(&app));
    }
}

#[test]
fn the_bus_window_shows_no_latency_row_for_a_rope_out_of_effect() {
    let (app, out, first, second) = two_ropes_from_one_output_bus();
    let rows = app.bus_view(out).unwrap().latency_rows;
    assert_eq!(rows.len(), 1, "only the rope in effect has a row");
    assert_eq!(rows[0].input_bus_id, first);
    assert_eq!(app.bus_view(first).unwrap().latency_rows.len(), 1);
    assert!(app.bus_view(second).unwrap().latency_rows.is_empty());
}

/// An Output Bus whose port feeds an Input Bus's device again, delayed by `delay` frames
/// (`None`: nothing comes back), on the fake backend; the app measures through it.
struct Loopback {
    app: SlimphonicApp,
    driver: crate::audio_backend::fake::FakeDriver,
    inputs: Arc<crate::audio_backend::fake::FakeInputBackend>,
    out: u64,
    input: u64,
    /// The Output Bus's first extra-output slot (an audio Output Bus).
    slot: Option<u32>,
    delay: Option<usize>,
    /// Everything the Output Bus's port has played so far, by output frame.
    sent: Vec<f32>,
    /// A MIDI Output Bus: the frames its pings left at, each answered by a click.
    midi_starts: Option<Vec<u64>>,
    /// A MIDI Input Bus: the pings already answered with a note-on.
    tapped: Vec<u64>,
    audio_in: bool,
}

const PAD_PORT: &str = "Pad:Pad MIDI 1 20:0";

const BLOCK: usize = 256;

impl Loopback {
    fn new(delay: Option<usize>) -> Self {
        Self::build(delay, Signal::Audio, Signal::Audio)
    }

    /// A rig whose Output Bus has signal `out_signal` and whose Input Bus has `in_signal`.
    /// A MIDI Output Bus's note is answered by a click `delay` frames after it was due; an
    /// audio one is looped back through its port.
    fn build(delay: Option<usize>, out_signal: Signal, in_signal: Signal) -> Self {
        use crate::audio_backend::fake::{FakeBackend, FakeInputBackend};
        let inputs = FakeInputBackend::new(&[("loop", 2)]);
        inputs.set_output_clock("loop", 0);
        let (backend, driver) = FakeBackend::with_capture_inputs((48_000, 48_000), inputs.clone());
        driver.set_output_devices(vec![OutputDevice {
            name: "Card".to_string(),
            ports: vec!["Card:playback_3".to_string()],
        }]);
        let engine = crate::audio::AudioEngine::with_backend(Box::new(backend)).unwrap();
        let mut app = SlimphonicApp::new(eframe::egui::Context::default(), Some(engine), None);
        app.input_sources.push(crate::audio_input::InputSource {
            id: "loop".to_string(),
            display_name: "Loop".to_string(),
            product_name: None,
            mic_port: None,
            card: None,
            port_description: None,
            channels: 2,
            kind: crate::audio_input::InputSourceKind::Interface,
            monitors_default_output: false,
        });
        let out = app.add_track(InstrumentKind::Bus);
        let out = app.tracks[out].id;
        let input = app.add_track(InstrumentKind::Bus);
        let input = app.tracks[input].id;
        app.apply_bus_action(out, BusAction::SetKind(Some(HardwareKind::Output)));
        if out_signal == Signal::Midi {
            app.apply_bus_action(out, BusAction::SetSignal(Signal::Midi));
            let port = DeviceId::new("synth");
            app.apply_bus_action(
                out,
                BusAction::SetPort(Some(PortPick::Midi {
                    id: port.clone(),
                    channel: 1,
                })),
            );
            // No MIDI port exists in a test: the run stands in for an opened one.
            let queue = Arc::new(NoteOutQueue::new());
            app.hardware_buses.midi_runs.insert(
                out,
                MidiOutRun {
                    port,
                    sender: NoteSender::idle_for_test(queue.clone()),
                    queue,
                },
            );
            app.publish_hardware();
        } else {
            app.apply_bus_action(
                out,
                BusAction::SetPort(Some(PortPick::Audio {
                    device: "Card".into(),
                    ports: vec!["Card:playback_3".into()],
                })),
            );
        }
        app.apply_bus_action(input, BusAction::SetKind(Some(HardwareKind::Input)));
        if in_signal == Signal::Midi {
            app.midi.plug_for_test(&[PAD_PORT]);
            let pad = app
                .midi
                .devices()
                .inputs()
                .find(|e| e.index == 2)
                .unwrap()
                .id
                .clone();
            app.apply_bus_action(input, BusAction::SetSignal(Signal::Midi));
            app.apply_bus_action(
                input,
                BusAction::SetPort(Some(PortPick::Midi {
                    id: pad,
                    channel: 1,
                })),
            );
        } else {
            app.apply_bus_action(
                input,
                BusAction::SetPort(Some(PortPick::Audio {
                    device: "loop".into(),
                    ports: vec!["Input 1".into()],
                })),
            );
        }
        if in_signal == Signal::Audio {
            let idx = app.tracks.iter().position(|t| t.id == input).unwrap();
            for _ in 0..2500 {
                app.poll_pending_input_connects();
                if app.tracks[idx].track.input_capture().is_some() {
                    break;
                }
                std::thread::sleep(std::time::Duration::from_millis(2));
            }
            assert!(app.tracks[idx].track.input_capture().is_some(), "bound");
        }
        assert_eq!(app.connect_hardware_rope(out, input), Ok(()));
        let slot = app.hardware_buses.slots.get(&out).map(|s| s[0]);
        let mut rig = Self {
            app,
            driver,
            inputs,
            out,
            input,
            slot,
            delay,
            sent: Vec::new(),
            midi_starts: (out_signal == Signal::Midi).then(Vec::new),
            tapped: Vec::new(),
            audio_in: in_signal == Signal::Audio,
        };
        // Both clocks running before anything is measured.
        for _ in 0..8 {
            rig.block();
        }
        rig
    }

    /// One output block, its port fed back into the input as `delay` frames later.
    fn block(&mut self) {
        assert!(self.driver.pump(BLOCK));
        let first = self
            .app
            .audio
            .as_ref()
            .unwrap()
            .transport_stamps()
            .latest_frame;
        if self.slot.is_some() {
            assert_eq!(first as usize, self.sent.len(), "blocks follow each other");
        }
        if let Some(slot) = self.slot {
            let played = self.driver.extra_output(slot).expect("the port");
            self.sent.extend_from_slice(&played);
        }
        if let (Some(starts), Some(m)) = (
            self.midi_starts.as_mut(),
            self.app.hardware_buses.measurement.as_ref(),
        ) {
            for s in m.ping.started_frames().into_iter().flatten() {
                if !starts.contains(&s) {
                    starts.push(s);
                }
            }
        }
        // A MIDI Input Bus hears a note-on `delay` frames after each ping left.
        if let (Some(d), Some(m)) = (self.delay, self.app.hardware_buses.measurement.as_ref()) {
            for (s, ns) in m.ping.started_frames().iter().zip(m.ping.sent_ns()) {
                if let (Some(s), Some(ns)) = (s, ns) {
                    if !self.tapped.contains(s) {
                        self.tapped.push(*s);
                        if matches!(m.listening, Listening::Midi) {
                            let late = d as u64 * 1_000_000_000 / 48_000;
                            self.app.midi.tap_note_on_for_test(2, ns + late);
                        }
                    }
                }
            }
        }
        let click = hardware_latency::click(48_000);
        let raw: Vec<f32> = (first as usize..first as usize + BLOCK)
            .flat_map(|k| {
                let heard = match (&self.midi_starts, self.delay) {
                    (Some(starts), Some(d)) => starts
                        .iter()
                        .find_map(|&s| click.get((k as u64).checked_sub(s + d as u64)? as usize))
                        .copied()
                        .unwrap_or(0.0),
                    (None, Some(d)) if k >= d => self.sent[k - d],
                    _ => 0.0,
                };
                [heard, 0.0]
            })
            .collect();
        if self.audio_in {
            assert!(self.inputs.pump_on_output_clock("loop", &raw, first));
        }
        self.app.push_mutes_to_engine();
        self.app.sync_hardware_buses();
    }

    /// Presses Measure latency and runs the engine until the result is in.
    fn measure(&mut self) {
        self.app
            .apply_bus_action(self.input, BusAction::MeasureLatency(self.input));
        assert!(
            self.app.hardware_buses.measurement.is_some(),
            "{:?}",
            self.app.status.text()
        );
        // The measurement takes seconds; its result must not be held by a refusal.
        self.app.status.tick(10.0);
        for _ in 0..4000 {
            self.block();
            if self.app.hardware_buses.measurement.is_none() {
                return;
            }
            // The worker reads the take in real time.
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        panic!("the measurement never finished");
    }

    fn input_bus(&self) -> &Track {
        bus(&self.app, self.input)
    }
}

#[test]
fn a_loopback_on_the_fake_backend_measures_its_delay_exactly() {
    let delay = 517;
    let mut rig = Loopback::new(Some(delay));
    let row = &rig.app.bus_view(rig.out).unwrap().latency_rows[0];
    assert_eq!(row.hint.as_deref(), Some("Set the unit to dry or bypass"));
    assert_eq!(row.measuring, None);
    rig.app
        .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
    let row = &rig.app.bus_view(rig.out).unwrap().latency_rows[0];
    assert_eq!(row.measuring, Some(5), "the countdown starts at five");
    rig.measure();
    assert_eq!(rig.input_bus().latency_base_frames, delay as u32);
    assert_eq!(rig.input_bus().latency_trim, 0.0);
    assert_eq!(rig.input_bus().latency_measured_for, Some(rig.out));
    assert_eq!(
        rig.app.status.text(),
        Some("Latency 10.8 ms"),
        "an output-clock input is exact, not approximate"
    );
    let row = &rig.app.bus_view(rig.out).unwrap().latency_rows[0];
    assert!(row.measured && row.hint.is_none());
    assert!(
        !rig.app.undo.undo_stack.is_empty(),
        "the result is an undo step"
    );
}

#[test]
fn a_midi_output_bus_returns_to_an_audio_input_bus() {
    let rig = Loopback::build(Some(700), Signal::Midi, Signal::Audio);
    assert_eq!(rig.input_bus().returns_from, Some(rig.out));
    let row = &rig.app.bus_view(rig.out).unwrap().latency_rows[0];
    assert_eq!(row.other_bus_id, rig.input);
    assert_eq!(
        row.hint.as_deref(),
        Some("Sends C4 on channel 1: use a patch that sounds it, with a fast attack")
    );
    let row = &rig.app.bus_view(rig.input).unwrap().latency_rows[0];
    assert_eq!(row.other_bus_id, rig.out);
    // The other mixed pair connects too, and carries no hint.
    let rig = Loopback::build(Some(700), Signal::Audio, Signal::Midi);
    assert_eq!(rig.input_bus().returns_from, Some(rig.out));
    assert_eq!(
        rig.app.bus_view(rig.out).unwrap().latency_rows[0].hint,
        None
    );
}

#[test]
fn a_midi_ping_with_an_audio_reply_measures_the_delay() {
    let delay = 700;
    let mut rig = Loopback::build(Some(delay), Signal::Midi, Signal::Audio);
    rig.measure();
    assert_eq!(
        rig.app.status.text().map(|m| m.starts_with("Latency")),
        Some(true),
        "{:?}",
        rig.app.status.text()
    );
    // The onset is found within one detector hop of the click's first sample.
    let base = rig.input_bus().latency_base_frames as i64;
    assert!((base - delay as i64).abs() < 128, "{base}");
    assert_eq!(rig.input_bus().latency_measured_for, Some(rig.out));
}

#[test]
fn an_audio_ping_with_a_midi_reply_counts_the_first_note_on() {
    let delay = 480;
    let mut rig = Loopback::build(Some(delay), Signal::Audio, Signal::Midi);
    rig.measure();
    assert_eq!(rig.input_bus().latency_base_frames, delay as u32);
    assert_eq!(rig.app.status.text(), Some("Latency 10.0 ms"));
    assert_eq!(rig.input_bus().latency_measured_for, Some(rig.out));
}

#[test]
fn measuring_while_the_take_track_plays_is_refused() {
    let mut rig = Loopback::new(Some(100));
    let take = rig.app.ensure_child_track(rig.input).unwrap();
    let take = rig.app.tracks.iter().position(|t| t.id == take).unwrap();
    rig.app.tracks[take].muted = false;
    rig.app.sync_take_tracks();
    rig.app
        .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
    assert!(rig.app.hardware_buses.measurement.is_none());
    assert_eq!(
        rig.app.status.text(),
        Some("Mute the take track first: a playing take track silences the Output Bus")
    );
}

#[test]
fn nothing_back_names_the_port() {
    let mut rig = Loopback::new(None);
    rig.app
        .tracks
        .iter_mut()
        .find(|t| t.id == rig.input)
        .unwrap()
        .latency_base_frames = 99;
    rig.measure();
    let said = rig.app.status.text().unwrap().to_string();
    assert_eq!(
        said,
        "No signal back on loop: Input 1: 5 of 5 pings unanswered; check the cable"
    );
    assert_eq!(rig.input_bus().latency_base_frames, 99, "the base is kept");
    assert_eq!(rig.input_bus().latency_measured_for, None);
}

#[test]
fn the_input_bus_is_silent_and_the_output_bus_sends_only_pings_while_measuring() {
    let mut rig = Loopback::new(Some(100));
    rig.app
        .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
    rig.block();
    let input = rig.input_bus().track.clone();
    assert!(input.is_muted(), "the Input Bus is muted for the run");
    let mut guard = 0;
    while rig.app.hardware_buses.measurement.is_some() && guard < 4000 {
        rig.block();
        std::thread::sleep(std::time::Duration::from_millis(1));
        guard += 1;
    }
    rig.block();
    assert!(!input.is_muted(), "and heard again afterwards");
}

#[test]
fn measuring_is_refused_while_the_transport_plays() {
    let mut rig = Loopback::new(Some(100));
    rig.app.playing = true;
    rig.app
        .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
    assert!(rig.app.hardware_buses.measurement.is_none());
    assert_eq!(
        rig.app.status.text(),
        Some("Stop the transport to measure latency")
    );
}

#[test]
fn a_silent_input_ends_the_measurement_in_time() {
    let mut rig = Loopback::new(Some(100));
    // The input stops delivering audio altogether (an unplugged device).
    rig.audio_in = false;
    rig.measure();
    assert_eq!(
        rig.app.status.text(),
        Some("No signal back on loop: Input 1: the input delivered no audio")
    );
    assert_eq!(rig.input_bus().latency_measured_for, None);
    assert_eq!(
        rig.app.measured_input_bus(),
        None,
        "the Input Bus is audible again"
    );
}

#[test]
fn deleting_a_bus_ends_its_measurement() {
    for delete_output in [true, false] {
        let mut rig = Loopback::new(Some(100));
        rig.app
            .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
        assert!(rig.app.hardware_buses.measurement.is_some());
        let gone = if delete_output { rig.out } else { rig.input };
        let idx = rig.app.tracks.iter().position(|t| t.id == gone).unwrap();
        rig.app.remove_track(idx);
        assert!(
            rig.app.hardware_buses.measurement.is_none(),
            "deleted output: {delete_output}"
        );
        assert_eq!(rig.app.measured_input_bus(), None);
    }
}

#[test]
fn a_kind_change_or_a_load_ends_the_measurement() {
    let mut rig = Loopback::new(Some(100));
    rig.app
        .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
    rig.app
        .apply_bus_action(rig.input, BusAction::SetKind(Some(HardwareKind::Output)));
    assert!(rig.app.hardware_buses.measurement.is_none(), "kind change");
    let mut rig = Loopback::new(Some(100));
    rig.app
        .apply_bus_action(rig.input, BusAction::MeasureLatency(rig.input));
    rig.app.reset_to_blank_project();
    assert!(
        rig.app.hardware_buses.measurement.is_none(),
        "a project load"
    );
}

#[test]
fn a_measured_result_and_its_pair_are_one_undo_step() {
    let mut rig = Loopback::new(Some(300));
    // The base typed by hand already equals what the measurement finds: only the pair it
    // was measured for changes, and that is a step of its own.
    rig.app
        .apply_bus_action(rig.input, BusAction::SetLatencyBase(rig.input, 300));
    rig.app.undo.undo_stack.clear();
    rig.measure();
    assert_eq!(rig.input_bus().latency_measured_for, Some(rig.out));
    assert_eq!(rig.app.undo.undo_stack.len(), 1, "one undo step");
    rig.app.undo();
    assert_eq!(rig.input_bus().latency_measured_for, None);
    assert_eq!(rig.input_bus().latency_base_frames, 300);
    rig.app.redo();
    assert_eq!(rig.input_bus().latency_measured_for, Some(rig.out));
}

#[test]
fn a_port_that_appears_later_is_linked() {
    let (mut app, driver) = fake_app();
    let idx = app.add_track(InstrumentKind::Bus);
    let id = app.tracks[idx].id;
    // The interface is off when the Bus gets its port.
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    app.apply_bus_action(id, BusAction::SetPort(Some(two_ports())));
    assert!(driver.extra_outputs().iter().all(|o| o.links.is_empty()));
    // It comes on; a couple of seconds later the next frame finds it.
    driver.set_output_devices(vec![OutputDevice {
        name: "Card".to_string(),
        ports: vec!["Card:playback_3".to_string(), "Card:playback_4".to_string()],
    }]);
    app.ui_time += 0.5;
    app.sync_hardware_buses();
    assert!(
        driver.extra_outputs().iter().all(|o| o.links.is_empty()),
        "not looked for before the interval is up"
    );
    app.ui_time += 3.0;
    app.sync_hardware_buses();
    let asked = driver.extra_outputs();
    assert_eq!(asked[0].links, vec!["Card:playback_3"]);
    assert_eq!(asked[1].links, vec!["Card:playback_4"]);
    // And it goes again: unplugged, the links are taken away.
    driver.set_output_devices(Vec::new());
    app.ui_time += 3.0;
    app.sync_hardware_buses();
    assert!(driver.extra_outputs().iter().all(|o| o.links.is_empty()));
}

#[test]
fn the_bus_window_does_not_ask_the_stream_for_its_ports_every_frame() {
    let (mut app, driver) = fake_app();
    let idx = app.add_track(InstrumentKind::Bus);
    let id = app.tracks[idx].id;
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    let _ = app.bus_view(id);
    driver.set_output_devices(vec![OutputDevice {
        name: "Card".to_string(),
        ports: vec!["Card:playback_3".to_string()],
    }]);
    assert!(app.bus_view(id).unwrap().lists.audio.is_empty(), "cached");
    app.ui_time += 3.0;
    assert_eq!(
        app.bus_view(id).unwrap().lists.audio.len(),
        1,
        "listed again"
    );
}

#[test]
fn a_plain_rope_into_a_bus_that_becomes_an_input_bus_is_cut_in_the_same_undo_step() {
    let (mut app, bus) = app_with_bus();
    let source = app.add_track(InstrumentKind::Sample);
    let source = app.tracks[source].id;
    assert!(app.connect_route(source, RouteTarget::Track(bus), 100.0));
    let depth = app.undo.undo_stack.len();
    app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    assert!(
        !app.tracks.iter().any(|t| t
            .route_targets
            .iter()
            .any(|e| e.target == RouteTarget::Track(bus))),
        "the IN takes only the hardware rope"
    );
    let said = app.status.text().unwrap_or_default().to_string();
    assert!(said.starts_with("Cut the cables from "), "{said}");
    app.undo();
    assert_eq!(hardware_of(&app, bus), None);
    assert!(
        app.tracks.iter().any(|t| t
            .route_targets
            .iter()
            .any(|e| e.target == RouteTarget::Track(bus))),
        "undo brings the rope back with the kind"
    );
}

#[test]
fn midi_clock_does_not_answer_a_ping() {
    let midi = crate::midi::MidiManager::new(eframe::egui::Context::default());
    midi.listen_for_note_ons(2);
    // Clock, start, continue and active sensing are system messages, not notes.
    for message in [[0xF8u8], [0xFA], [0xFB], [0xFE]] {
        midi.receive_from_for_test(2, &message);
    }
    midi.receive_from_for_test(3, &[0x90, 60, 100]);
    midi.receive_from_for_test(2, &[0x90, 60, 0]);
    midi.receive_from_for_test(2, &[0x80, 60, 64]);
    assert!(midi.stop_listening_for_note_ons().is_empty());

    midi.listen_for_note_ons(2);
    midi.receive_from_for_test(2, &[0x90, 60, 100]);
    let ons = midi.stop_listening_for_note_ons();
    assert_eq!(ons.len(), 1, "only a note-on from the listened device");
    midi.receive_from_for_test(2, &[0x90, 60, 100]);
    assert!(
        midi.stop_listening_for_note_ons().is_empty(),
        "not listening"
    );
}

#[test]
fn a_bus_that_becomes_an_output_loses_its_master_edge_and_gets_it_back() {
    let (mut app, id) = app_with_bus();
    let has_master = |app: &SlimphonicApp| {
        bus(app, id)
            .route_targets
            .iter()
            .any(|e| e.target == RouteTarget::Master)
    };
    assert!(has_master(&app));
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    assert!(!has_master(&app), "an Output Bus sends to its port only");
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
    assert!(has_master(&app), "an Input Bus feeds Master");
    app.apply_bus_action(id, BusAction::SetKind(None));
    assert_eq!(
        bus(&app, id)
            .route_targets
            .iter()
            .filter(|e| e.target == RouteTarget::Master)
            .count(),
        1
    );
}

/// A send track carries notes only: no input knobs, and its chain refuses effects
/// with the reason, in the pane and on a drop.
#[test]
fn a_midi_child_has_no_input_knobs_and_takes_no_effects() {
    let (mut app, bus) = midi_output_app();
    let idx = app.child_track_idx(bus).unwrap();
    let send = &app.tracks[idx];
    assert_eq!(send.kind, TrackKind::Midi);
    assert!(!send.shows_input_knobs());
    assert_eq!(send.no_effects_reason(), Some(NO_AUDIO_TAKES_NO_EFFECTS));
    let id = send.id;
    assert!(app.refuse_effect_edit(crate::EffectChainId::Track(id)));
    assert_eq!(app.status.text(), Some(NO_AUDIO_TAKES_NO_EFFECTS));
    // The drop rule says where an audio effect does go.
    assert!(app.refuse_wrong_block(
        crate::EffectChainId::Track(id),
        crate::effects::EffectRole::Audio
    ));
    assert_eq!(
        app.status.text(),
        Some("Audio effects go on the audio Input Bus that brings this synth's sound back.")
    );
}

#[test]
fn a_midi_track_has_no_input_knobs_takes_no_effects_and_cannot_freeze() {
    let kind = TrackKind::Midi;
    assert!(!kind.makes_audio());
    assert!(!crate::app_freeze::can_freeze(kind));
    let (app, bus) = midi_output_app();
    let send = send_track_of(&app, bus);
    assert_eq!(send.kind, kind);
    assert!(!send.shows_input_knobs());
    assert_eq!(send.no_effects_reason(), Some(NO_AUDIO_TAKES_NO_EFFECTS));
}

#[test]
fn both_midi_hardware_buses_make_a_midi_track_child() {
    let (app, bus) = midi_output_app();
    let send = send_track_of(&app, bus);
    assert_eq!((send.kind, send.name.as_str()), (TrackKind::Midi, "MIDI"));
    let mut app = SlimphonicApp::for_test();
    app.midi.plug_for_test(&["Pad:Pad MIDI 1 20:0"]);
    let input = app.add_track(InstrumentKind::Bus);
    let input = app.tracks[input].id;
    app.apply_bus_action(input, BusAction::SetKind(Some(HardwareKind::Input)));
    app.apply_bus_action(input, BusAction::SetSignal(Signal::Midi));
    app.apply_bus_action(
        input,
        BusAction::SetPort(Some(PortPick::Midi {
            id: DeviceId::new("Pad:Pad MIDI 1"),
            channel: 1,
        })),
    );
    let take = &app.tracks[app.take_track_idx(input).expect("a take track")];
    assert_eq!((take.kind, take.name.as_str()), (TrackKind::Midi, "MIDI"));
}

#[test]
fn a_new_kind_or_signal_names_the_bus_over_the_users_name_and_a_port_keeps_it() {
    let (mut app, id) = app_with_bus();
    let name = |app: &SlimphonicApp| bus(app, id).name.clone();
    let rename = |app: &mut SlimphonicApp, to: &str| {
        let idx = app.tracks.iter().position(|t| t.id == id).unwrap();
        app.tracks[idx].name = to.to_string();
    };
    rename(&mut app, "Mine");
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    assert_eq!(name(&app), "Audio OUT");
    rename(&mut app, "Mine");
    app.apply_bus_action(id, BusAction::SetSignal(Signal::Midi));
    assert_eq!(name(&app), "MIDI OUT");
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Input)));
    assert_eq!(name(&app), "MIDI IN");
    app.apply_bus_action(id, BusAction::SetSignal(Signal::Audio));
    assert_eq!(name(&app), "Audio IN");
    rename(&mut app, "Mine");
    let port = PortPick::Audio {
        device: "Dev".into(),
        ports: vec!["in_1".into()],
    };
    app.apply_bus_action(id, BusAction::SetPort(Some(port)));
    assert_eq!(name(&app), "Mine", "a port pick keeps the user's name");
    app.apply_bus_action(id, BusAction::SetKind(None));
    assert_eq!(name(&app), "Bus");
    app.undo();
    assert_eq!(
        name(&app),
        "Mine",
        "the rename is part of the pick's undo step"
    );
}

#[test]
fn a_second_bus_of_the_same_kind_gets_its_own_name() {
    let (mut app, first) = app_with_bus();
    let idx = app.add_track(InstrumentKind::Bus);
    let second = app.tracks[idx].id;
    for id in [first, second] {
        app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    }
    assert_eq!(bus(&app, first).name, "Audio OUT");
    assert_ne!(bus(&app, second).name, "Audio OUT");
    assert!(bus(&app, second).name.starts_with("Audio OUT"));
}

#[test]
fn clicking_an_open_bus_again_asks_its_window_back_to_the_front() {
    let (mut app, id) = app_with_bus();
    let editor = crate::editor_window::EditorWindow::Bus(id);
    app.open_editor(editor);
    let idx = app.tracks.iter().position(|t| t.id == id).unwrap();
    app.editor_focus = None;
    app.open_editor(editor);
    assert!(app.tracks[idx].view.show_bus_window);
    assert_eq!(
        app.editor_focus.map(|f| f.window),
        Some(editor),
        "a second click asks for focus again"
    );
}

#[test]
fn an_undone_rename_republishes_the_hardware_buses() {
    let (mut app, _driver) = fake_app();
    let idx = app.add_track(InstrumentKind::Bus);
    let id = app.tracks[idx].id;
    app.apply_bus_action(id, BusAction::SetKind(Some(HardwareKind::Output)));
    app.sync_hardware_buses();
    let before = app.hardware_buses.published.clone();
    app.tracks[idx].name = "Renamed".to_string();
    assert_ne!(
        app.hardware_picture(),
        before,
        "a name is part of the picture"
    );
}

#[test]
fn stop_releases_the_notes_a_midi_output_bus_holds() {
    let mut rig = Loopback::build(Some(700), Signal::Midi, Signal::Audio);
    let queue = Arc::new(NoteOutQueue::new());
    let (sender, sent) = NoteSender::recording_for_test(queue.clone());
    let run = rig.app.hardware_buses.midi_runs.get_mut(&rig.out).unwrap();
    run.sender = sender;
    run.queue = queue.clone();
    queue.push(
        0,
        crate::midi::note_sender::NoteMessage::NoteOn {
            channel: 0,
            key: 60,
            velocity: 100,
        },
    );
    let wait_for = |count: usize| {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
        while sent.lock().unwrap().len() < count && std::time::Instant::now() < deadline {
            std::thread::sleep(std::time::Duration::from_millis(2));
        }
        sent.lock().unwrap().clone()
    };
    assert_eq!(wait_for(1), vec![vec![0x90, 60, 100]], "the note sounds");
    rig.app.stop_all();
    assert_eq!(
        wait_for(2),
        vec![vec![0x90, 60, 100], vec![0x80, 60, 0]],
        "Stop ends the note on the hardware"
    );
}

/// A fresh app with one MIDI Output Bus on port "synth" (channel 1), as ids.
fn midi_output_app() -> (SlimphonicApp, u64) {
    let mut app = SlimphonicApp::for_test();
    let bus = app.add_track(InstrumentKind::Bus);
    let bus = app.tracks[bus].id;
    app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Output)));
    app.apply_bus_action(bus, BusAction::SetSignal(Signal::Midi));
    app.apply_bus_action(
        bus,
        BusAction::SetPort(Some(PortPick::Midi {
            id: DeviceId::new("synth"),
            channel: 1,
        })),
    );
    // The setup's "port not found" error is old news: later notices replace it.
    app.status.tick(10.0);
    (app, bus)
}

fn send_track_of(app: &SlimphonicApp, bus: u64) -> &Track {
    let idx = app.child_track_idx(bus).expect("the Bus has a send track");
    &app.tracks[idx]
}

#[test]
fn a_midi_output_bus_with_a_port_gets_a_send_track() {
    let (app, bus) = midi_output_app();
    let send = send_track_of(&app, bus);
    assert!(send.is_send_track() && !send.is_take_track());
    assert_eq!(send.kind, TrackKind::Midi);
    assert_eq!((send.linked_to, send.parent_id), (Some(bus), Some(bus)));
    assert!(!send.muted);
    assert_eq!(send.name, "MIDI");
    assert_eq!(
        send.route_targets
            .iter()
            .map(|e| e.target)
            .collect::<Vec<_>>(),
        [crate::RouteTarget::Track(bus)],
        "its notes reach the Bus by a route, not Master"
    );
    assert!(send.midi_claims.is_empty(), "a send track claims no device");
    assert_eq!(
        send.bus_child,
        Some(BusChild::Send {
            port: DeviceId::new("synth").short_label().to_string()
        })
    );
}

#[test]
fn a_send_track_accepts_a_midi_clip_without_an_instrument() {
    let (mut app, bus) = midi_output_app();
    let idx = app.child_track_idx(bus).unwrap();
    assert!(matches!(app.tracks[idx].slot, crate::InstrumentSlot::Empty));
    assert!(app.tracks[idx].kind.takes_midi_clips_without_instrument());
    let plain = app.add_track(InstrumentKind::Bus);
    assert!(!app.tracks[plain].kind.takes_midi_clips_without_instrument());
    let clip = app.add_midi_clip_at(idx, 0.0);
    assert!(app.tracks[idx]
        .midi_instances
        .iter()
        .any(|inst| inst.midi_id == clip));
}

#[test]
fn a_send_tracks_notes_reach_the_bus_queue() {
    let mut rig = Loopback::build(Some(700), Signal::Midi, Signal::Audio);
    // The run's sender is a recording one, so the test reads what the port is sent.
    let queue = Arc::new(NoteOutQueue::new());
    let (sender, sent) = NoteSender::recording_for_test(queue.clone());
    let run = rig.app.hardware_buses.midi_runs.get_mut(&rig.out).unwrap();
    run.sender = sender;
    run.queue = queue;
    rig.app.publish_hardware();
    let idx = rig.app.child_track_idx(rig.out).expect("a send track");
    let clip = rig.app.add_midi_clip_at(idx, 0.0);
    let clip = rig
        .app
        .midi_library
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap();
    clip.discard_if_closed_empty = false;
    clip.notes.push(crate::midi_clip::MidiNote {
        id: 1,
        note: 62,
        start_beat: 0.0,
        length_beats: 1.0,
        velocity: 99,
        release_velocity: crate::midi_clip::DEFAULT_RELEASE_VELOCITY,
        expressions: Vec::new(),
    });
    // The per-frame pass: routes, the Bus's note listeners, the clip's notes.
    rig.app.sync_routes_to_engine();
    rig.app.publish_midi_notes(4.0);
    rig.app.toggle_playback();
    for _ in 0..16 {
        rig.block();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while sent.lock().unwrap().is_empty() && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    assert_eq!(
        sent.lock().unwrap().first(),
        Some(&vec![0x90, 62, 99]),
        "the clip's note-on reached the port"
    );
}

#[test]
fn removing_the_port_keeps_the_send_track_and_a_new_port_reuses_it() {
    let (mut app, bus) = midi_output_app();
    let idx = app.child_track_idx(bus).unwrap();
    let id = app.tracks[idx].id;
    let clip = app.add_midi_clip_at(idx, 0.0);
    app.apply_bus_action(bus, BusAction::SetPort(None));
    let track = send_track_of(&app, bus);
    assert_eq!(track.id, id, "still linked");
    assert_eq!(
        track.bus_child,
        Some(BusChild::Send {
            port: String::new()
        }),
        "the pill reads no port"
    );
    app.apply_bus_action(
        bus,
        BusAction::SetPort(Some(PortPick::Midi {
            id: DeviceId::new("synth"),
            channel: 2,
        })),
    );
    let sends = app.tracks.iter().filter(|t| t.is_send_track()).count();
    assert_eq!(sends, 1);
    let track = send_track_of(&app, bus);
    assert_eq!(track.id, id);
    assert!(track.midi_instances.iter().any(|i| i.midi_id == clip));
}

#[test]
fn undo_restores_a_send_tracks_role_in_the_same_frame() {
    let (mut app, bus) = midi_output_app();
    app.apply_bus_action(bus, BusAction::SetKind(None));
    assert!(app.tracks.iter().all(|t| !t.is_send_track()));
    app.undo();
    assert!(app.tracks.iter().any(|t| t.is_send_track()));
}

/// A clip kept in the library so deleting the send track cannot take it along.
fn keep_clip(app: &mut SlimphonicApp, track: usize) -> u64 {
    let clip = app.add_midi_clip_at(track, 0.0);
    app.midi_library
        .iter_mut()
        .find(|c| c.id == clip)
        .unwrap()
        .discard_if_closed_empty = false;
    clip
}

#[test]
fn a_signal_change_deletes_the_send_track_and_keeps_its_clips_in_the_browser() {
    let (mut app, bus) = midi_output_app();
    let idx = app.child_track_idx(bus).unwrap();
    let send = app.tracks[idx].id;
    let clip = keep_clip(&mut app, idx);
    app.apply_bus_action(bus, BusAction::SetSignal(Signal::Audio));
    assert!(
        app.tracks.iter().all(|t| t.id != send),
        "the send track is gone"
    );
    assert!(app.tracks.iter().all(|t| !t.is_send_track()));
    assert!(
        app.midi_library.iter().any(|c| c.id == clip),
        "the clip stays"
    );
    let said = app.status.text().unwrap_or_default().to_string();
    assert!(said.starts_with("Deleted "), "{said}");
    assert!(
        said.contains("1 clip, 0 takes stay in the Browser"),
        "{said}"
    );
}

#[test]
fn undo_brings_bus_and_child_back() {
    let (mut app, bus) = midi_output_app();
    let idx = app.child_track_idx(bus).unwrap();
    let (send, clip) = (app.tracks[idx].id, keep_clip(&mut app, idx));
    let before = hardware_of(&app, bus);
    let depth = app.undo.undo_stack.len();
    app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
    assert_eq!(app.undo.undo_stack.len(), depth + 1, "one undo step");
    app.undo();
    assert_eq!(hardware_of(&app, bus), before);
    let back = send_track_of(&app, bus);
    assert_eq!(back.id, send);
    assert!(back.is_send_track());
    assert!(back.midi_instances.iter().any(|i| i.midi_id == clip));
    assert!(back
        .route_targets
        .iter()
        .any(|e| e.target == RouteTarget::Track(bus)));
}

#[test]
fn output_to_input_midi_makes_a_fresh_take_track() {
    let (mut app, bus) = midi_output_app();
    let send = send_track_of(&app, bus).id;
    app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
    assert!(app.child_track_idx(bus).is_none(), "no port yet, no child");
    app.apply_bus_action(
        bus,
        BusAction::SetPort(Some(PortPick::Midi {
            id: DeviceId::new("synth"),
            channel: 1,
        })),
    );
    let take = &app.tracks[app.child_track_idx(bus).expect("a take track")];
    assert!(take.is_take_track() && !take.is_send_track());
    assert_ne!(take.id, send, "a fresh track, not the old send track");
    assert!(app.tracks.iter().all(|t| t.id != send));
    assert!(take
        .route_targets
        .iter()
        .all(|e| e.target != RouteTarget::Track(bus)));
}

#[test]
fn a_port_change_keeps_the_users_mute() {
    let (mut app, bus) = midi_output_app();
    let idx = app.child_track_idx(bus).unwrap();
    let id = app.tracks[idx].id;
    app.tracks[idx].muted = true;
    app.apply_bus_action(
        bus,
        BusAction::SetPort(Some(PortPick::Midi {
            id: DeviceId::new("other"),
            channel: 3,
        })),
    );
    let send = send_track_of(&app, bus);
    assert_eq!(send.id, id, "same role: kept");
    assert!(send.muted, "the user's Mute is never touched");
    assert!(send
        .route_targets
        .iter()
        .any(|e| e.target == RouteTarget::Track(bus)));
}

#[test]
fn a_pending_removal_leaves_the_bus_consistent_while_it_waits() {
    let (mut app, bus) = midi_output_app();
    let idx = app.child_track_idx(bus).unwrap();
    let send = app.tracks[idx].id;
    app.tracks[idx].view.show_editor = true;
    app.apply_bus_action(bus, BusAction::SetKind(None));
    let waiting = app.tracks.iter().find(|t| t.id == send).expect("waits");
    assert_eq!((waiting.linked_to, waiting.parent_id), (None, None));
    assert!(waiting.bus_child.is_none());
    assert!(waiting.route_targets.is_empty(), "no route into the Bus");
    assert!(app.child_track_idx(bus).is_none(), "the Bus has no child");
    assert_eq!(app.pending_track_removal, [send]);
    let waiting = app.tracks.iter().position(|t| t.id == send).unwrap();
    app.pending_track_removal.clear();
    app.finish_remove_track(waiting);
    assert!(app.tracks.iter().all(|t| t.id != send), "lands next frame");
}

#[test]
fn one_status_line_names_everything_that_changed() {
    let (mut app, bus) = midi_output_app();
    let source = app.add_track(InstrumentKind::Sample);
    let source = app.tracks[source].id;
    let name = app
        .tracks
        .iter()
        .find(|t| t.id == source)
        .unwrap()
        .name
        .clone();
    assert!(app.connect_route(source, RouteTarget::Track(bus), 100.0));
    app.apply_bus_action(bus, BusAction::SetSignal(Signal::Audio));
    let said = app.status.text().unwrap_or_default().to_string();
    assert!(said.starts_with("Deleted "), "{said}");
    assert!(
        said.contains(&format!(
            "; Audio OUT now sends the audio of {name} to its port"
        )),
        "{said}"
    );
    let (mut app, bus) = midi_output_app();
    let source = app.add_track(InstrumentKind::Sample);
    let source = app.tracks[source].id;
    let name = app
        .tracks
        .iter()
        .find(|t| t.id == source)
        .unwrap()
        .name
        .clone();
    assert!(app.connect_route(source, RouteTarget::Track(bus), 100.0));
    app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
    let said = app.status.text().unwrap_or_default().to_string();
    assert!(said.starts_with("Deleted "), "{said}");
    assert!(
        said.ends_with(&format!("; cut the cables from {name}")),
        "{said}"
    );
    assert!(!said.contains("Removing"), "{said}");
}

/// A Recording track with the tracks `from` cabled straight into it (no cable rules).
fn recording_fed_by(app: &mut SlimphonicApp, from: &[usize]) -> usize {
    let rec = app.add_track(InstrumentKind::Recording);
    let rec_id = app.tracks[rec].id;
    for &idx in from {
        app.tracks[idx].route_targets.push(crate::RouteEdge {
            target: RouteTarget::Track(rec_id),
            gain: 100.0,
        });
    }
    rec
}

fn offered_ids(app: &SlimphonicApp, rec: usize) -> Vec<u64> {
    app.track_input_offers(rec)
        .roped
        .iter()
        .map(|(id, _)| *id)
        .collect()
}

#[test]
fn a_send_track_is_not_offered_as_an_audio_input() {
    let (mut app, bus) = midi_output_app();
    let send = app.child_track_idx(bus).unwrap();
    let out = app.add_track(InstrumentKind::Bus);
    let out_id = app.tracks[out].id;
    app.apply_bus_action(out_id, BusAction::SetKind(Some(HardwareKind::Output)));
    let plain = app.add_track(InstrumentKind::Sample);
    let rec = recording_fed_by(&mut app, &[send, out, plain]);
    assert!(!app.tracks[send].carries_audio_for_routing());
    assert!(!app.tracks[out].carries_audio_for_routing());
    assert!(app.tracks[plain].carries_audio_for_routing());
    assert_eq!(offered_ids(&app, rec), vec![app.tracks[plain].id]);
}

#[test]
fn an_input_bus_and_a_recording_track_carry_audio_for_routing() {
    let (mut app, bus) = app_with_bus();
    app.apply_bus_action(bus, BusAction::SetKind(Some(HardwareKind::Input)));
    let idx = app.tracks.iter().position(|t| t.id == bus).unwrap();
    assert!(app.tracks[idx].carries_audio_for_routing());
    let rec = app.add_track(InstrumentKind::Recording);
    assert!(app.tracks[rec].carries_audio_for_routing());
}

#[test]
fn a_source_the_track_already_records_stays_offered_even_from_an_output_bus() {
    let (mut app, _) = app_with_bus();
    let out = app.add_track(InstrumentKind::Bus);
    let out_id = app.tracks[out].id;
    app.apply_bus_action(out_id, BusAction::SetKind(Some(HardwareKind::Output)));
    let rec = recording_fed_by(&mut app, &[out]);
    assert!(offered_ids(&app, rec).is_empty());
    app.tracks[rec].audio_input = Some(AudioInputBinding {
        origin: InputOrigin::Track {
            source_track_id: out_id,
        },
        channels: InputChannels::Stereo(0, 1),
        display_name: String::new(),
        arm: ArmState::Off,
    });
    assert_eq!(offered_ids(&app, rec), vec![out_id]);
}

/// A loopback pair that was measured (set by hand: the measurement itself is tested above).
fn measured_pair() -> Loopback {
    let mut rig = Loopback::new(None);
    let idx = rig
        .app
        .tracks
        .iter()
        .position(|t| t.id == rig.input)
        .unwrap();
    let out = rig.out;
    let input = &mut rig.app.tracks[idx];
    input.latency_base_frames = 480;
    input.latency_trim = 0.1;
    input.latency_measured_for = Some(out);
    rig
}

fn assert_measured(rig: &Loopback, measured: bool) {
    let input = rig.input_bus();
    assert_eq!(input.latency_measured_for.is_some(), measured);
    assert_eq!(input.latency_base_frames, if measured { 480 } else { 0 });
    assert_eq!(input.latency_trim, if measured { 0.1 } else { 0.0 });
    if let Some(row) = rig.app.bus_view(rig.out).unwrap().latency_rows.first() {
        assert_eq!(row.measured, measured);
    }
}

#[test]
fn a_port_change_forgets_the_pairs_measurement() {
    for output_end in [true, false] {
        let mut rig = measured_pair();
        assert_measured(&rig, true);
        let (bus, port) = if output_end {
            (
                rig.out,
                PortPick::Audio {
                    device: "Card".into(),
                    ports: vec!["Card:playback_4".into()],
                },
            )
        } else {
            (
                rig.input,
                PortPick::Audio {
                    device: "loop".into(),
                    ports: vec!["Input 2".into()],
                },
            )
        };
        rig.app
            .apply_bus_action(bus, BusAction::SetPort(Some(port)));
        assert_measured(&rig, false);
    }
}

#[test]
fn a_signal_change_forgets_it() {
    for output_end in [true, false] {
        let mut rig = measured_pair();
        let bus = if output_end { rig.out } else { rig.input };
        rig.app
            .apply_bus_action(bus, BusAction::SetSignal(Signal::Midi));
        assert_measured(&rig, false);
    }
}

#[test]
fn a_rename_keeps_it() {
    let mut rig = measured_pair();
    let out_idx = rig.app.tracks.iter().position(|t| t.id == rig.out).unwrap();
    rig.app.rename_tracks(&[out_idx], "Renamed");
    rig.app.set_track_color(out_idx, Some(egui::Color32::RED));
    assert_measured(&rig, true);
}

#[test]
fn undo_brings_the_measurement_back() {
    let mut rig = measured_pair();
    rig.app.apply_bus_action(
        rig.out,
        BusAction::SetPort(Some(PortPick::Audio {
            device: "Card".into(),
            ports: vec!["Card:playback_4".into()],
        })),
    );
    assert_measured(&rig, false);
    rig.app.undo();
    assert_measured(&rig, true);
}

#[test]
fn roping_the_same_pair_again_after_a_change_reads_not_measured() {
    let mut rig = measured_pair();
    rig.app.apply_bus_action(
        rig.out,
        BusAction::SetPort(Some(PortPick::Audio {
            device: "Card".into(),
            ports: vec!["Card:playback_4".into()],
        })),
    );
    rig.app.disconnect_hardware_rope(rig.input);
    assert_eq!(rig.app.connect_hardware_rope(rig.out, rig.input), Ok(()));
    assert_measured(&rig, false);
    let row = &rig.app.bus_view(rig.out).unwrap().latency_rows[0];
    assert!(!row.measured);
}
