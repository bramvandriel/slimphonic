use super::*;
use crate::lane_owner::LaneOwner;
use crate::TrackKind;

const EVERY_KIND: [TrackKind; 5] = [
    TrackKind::Instrument,
    TrackKind::Bus,
    TrackKind::Sample,
    TrackKind::Recording,
    TrackKind::Automation,
];

fn clap_plugin(features: &[&str]) -> DragPayload {
    DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(
        crate::clap_host::ClapPluginInfo {
            path: "x.clap".into(),
            plugin_id: "x".into(),
            name: "X".into(),
            vendor: String::new(),
            features: features.iter().map(|f| f.to_string()).collect(),
            ..Default::default()
        },
    )))
}

/// The dragged plugin's kind with no catalogue or user choice: the scan's.
pub(super) fn kind_of_drag(payload: &DragPayload) -> Option<crate::HostedKind> {
    dragged_plugin_kind(&Default::default(), Some(payload))
}

fn effect() -> DragPayload {
    clap_plugin(&["audio-effect"])
}

/// A MIDI effect lights the whole row of a track that plays notes into an instrument, on
/// either side, and no other row; it is never a track's instrument, even when it also lists
/// "instrument".
#[test]
fn a_midi_effect_lights_only_an_instrument_row() {
    for features in [&["note-effect"][..], &["instrument", "note-effect"]] {
        let midi_effect = clap_plugin(features);
        for kind in EVERY_KIND
            .into_iter()
            .chain([TrackKind::Group, TrackKind::Midi])
        {
            for on_lane in [false, true] {
                let expected = (kind == TrackKind::Instrument).then_some(RowDropTarget::WholeRow);
                assert_eq!(
                    row_drop_target(
                        kind,
                        false,
                        &midi_effect,
                        kind_of_drag(&midi_effect),
                        on_lane
                    ),
                    expected,
                    "{features:?} on {kind:?}, lane side {on_lane}"
                );
            }
        }
    }
}

/// A slot carried out of the MIDI block lights only a row whose track has a MIDI block; one
/// carried out of an audio chain lights every row but an Automation one.
#[test]
fn a_carried_midi_slot_lights_only_an_instrument_row() {
    let carried = |from| DragPayload::EffectSlot {
        from,
        slot_id: 1,
        name: "X".into(),
    };
    for kind in EVERY_KIND.into_iter().chain([TrackKind::Group]) {
        let midi = row_drop_target(
            kind,
            false,
            &carried(crate::EffectChainId::TrackMidi(9)),
            None,
            false,
        );
        let audio = row_drop_target(
            kind,
            false,
            &carried(crate::EffectChainId::Track(9)),
            None,
            false,
        );
        assert_eq!(
            midi,
            (kind == TrackKind::Instrument).then_some(RowDropTarget::WholeRow),
            "{kind:?}"
        );
        assert_eq!(
            audio,
            (kind != TrackKind::Automation).then_some(RowDropTarget::WholeRow),
            "{kind:?}"
        );
    }
}

/// A Group with an instrument below it (`accepts_midi`) takes MIDI effects: a dragged MIDI
/// effect and a carried MIDI slot light its row on either side; a Group of only audio tracks
/// lights for neither.
#[test]
fn a_midi_effect_and_a_carried_midi_slot_light_a_group_with_instruments_and_not_one_without() {
    let midi_effect = clap_plugin(&["note-effect"]);
    let carried = DragPayload::EffectSlot {
        from: crate::EffectChainId::TrackMidi(9),
        slot_id: 1,
        name: "X".into(),
    };
    for has_instruments in [true, false] {
        let expected = has_instruments.then_some(RowDropTarget::WholeRow);
        for on_lane in [false, true] {
            assert_eq!(
                row_drop_target(
                    TrackKind::Group,
                    has_instruments,
                    &midi_effect,
                    kind_of_drag(&midi_effect),
                    on_lane
                ),
                expected,
                "a MIDI effect, instruments {has_instruments}, lane side {on_lane}"
            );
        }
        assert_eq!(
            row_drop_target(TrackKind::Group, has_instruments, &carried, None, false),
            expected,
            "a carried MIDI slot, instruments {has_instruments}"
        );
    }
}

/// A dragged instrument lights an Instrument row and a Group (which gets a new track
/// inside it), no other: a track's kind never changes.
#[test]
fn a_dragged_instrument_lights_only_an_instrument_row_and_a_group() {
    let synth = clap_plugin(&["instrument"]);
    for kind in EVERY_KIND
        .into_iter()
        .chain([TrackKind::Group, TrackKind::Midi])
    {
        let expected = matches!(kind, TrackKind::Instrument | TrackKind::Group)
            .then_some(RowDropTarget::WholeRow);
        assert_eq!(
            row_drop_target(kind, false, &synth, kind_of_drag(&synth), false),
            expected,
            "{kind:?}"
        );
    }
}

/// The row asks the user's kind, not the scan's: an instrument filed as an Effect lights
/// every row an effect does, filed as a MIDI effect only an Instrument row.
#[test]
fn a_plugin_overridden_to_effect_lights_a_track_row_and_to_midi_effect_an_instrument_row() {
    crate::settings::with_temp_config_home(|| {
        let mut prefs = crate::plugin_prefs::PluginPrefs::default();
        let synth = clap_plugin(&["instrument"]);
        let DragPayload::Plugin(plugin) = &synth else {
            unreachable!()
        };
        let target = |prefs: &crate::plugin_prefs::PluginPrefs, kind| {
            let resolved = dragged_plugin_kind(prefs, Some(&synth));
            row_drop_target(kind, false, &synth, resolved, false)
        };
        assert_eq!(target(&prefs, TrackKind::Bus), None, "an instrument");

        prefs
            .set_kind(&plugin.key(), Some(crate::HostedKind::Effect))
            .unwrap();
        for kind in [TrackKind::Bus, TrackKind::Instrument, TrackKind::Sample] {
            assert_eq!(
                target(&prefs, kind),
                Some(RowDropTarget::WholeRow),
                "{kind:?}"
            );
        }

        prefs
            .set_kind(&plugin.key(), Some(crate::HostedKind::MidiEffect))
            .unwrap();
        for kind in EVERY_KIND.into_iter().chain([TrackKind::Group]) {
            let expected = (kind == TrackKind::Instrument).then_some(RowDropTarget::WholeRow);
            assert_eq!(target(&prefs, kind), expected, "{kind:?}");
        }
    });
}

#[test]
fn the_instrument_picker_lists_only_the_instrument_plugins() {
    let plugin = |name: &str, feature: &str| {
        crate::AnyPluginInfo::from_arc(std::sync::Arc::new(crate::clap_host::ClapPluginInfo {
            path: format!("{name}.clap").into(),
            plugin_id: name.into(),
            name: name.into(),
            vendor: String::new(),
            features: vec![feature.into()],
            ..Default::default()
        }))
    };
    let plugins = vec![
        plugin("Synth A", "instrument"),
        plugin("Reverb", "audio-effect"),
        plugin("Arp", "note-effect"),
    ];
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let prefs = crate::plugin_prefs::PluginPrefs::default();
            instrument_picker_ui(ui, &instrument_plugins(&prefs, &plugins), |_| {});
        });
    });
    let mut texts = Vec::new();
    for clipped in &out.shapes {
        if let egui::epaint::Shape::Text(t) = &clipped.shape {
            texts.push(t.galley.text().to_string());
        }
    }
    assert_eq!(texts, vec!["Synth A".to_string()]);
}

/// An instrument plugin loads onto a track's instrument slot, which a
/// Bus doesn't have; a Group takes it as a new member playing it.
#[test]
fn an_instrument_lights_a_group_but_never_a_bus() {
    let instrument = DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(
        crate::clap_host::ClapPluginInfo {
            path: "x.clap".into(),
            plugin_id: "x".into(),
            name: "X".into(),
            vendor: String::new(),
            features: vec!["instrument".into()],
            ..Default::default()
        },
    )));
    for on_lane in [false, true] {
        for kind in [TrackKind::Bus, TrackKind::Automation] {
            assert_eq!(
                row_drop_target(kind, false, &instrument, kind_of_drag(&instrument), on_lane),
                None,
                "{kind:?}"
            );
        }
        for kind in [TrackKind::Instrument, TrackKind::Group] {
            assert_eq!(
                row_drop_target(kind, false, &instrument, kind_of_drag(&instrument), on_lane),
                Some(RowDropTarget::WholeRow),
                "{kind:?}"
            );
        }
        assert_eq!(
            row_drop_target(
                TrackKind::Group,
                false,
                &effect(),
                kind_of_drag(&effect()),
                on_lane
            ),
            Some(RowDropTarget::WholeRow),
            "an effect still lands on a Group"
        );
    }
}

#[test]
fn an_effect_lights_every_track_but_automation_on_both_sides() {
    for kind in EVERY_KIND {
        for on_lane in [false, true] {
            let expected = (kind != TrackKind::Automation).then_some(RowDropTarget::WholeRow);
            assert_eq!(
                row_drop_target(kind, false, &effect(), kind_of_drag(&effect()), on_lane),
                expected,
                "{kind:?}, lane side {on_lane}"
            );
        }
    }
}

#[test]
fn a_new_generator_is_accepted_exactly_where_a_library_midi_clip_is() {
    let template = DragPayload::NewGenerator(crate::midi_generator::GeneratorKind::Schrittmacher);
    let midi = DragPayload::MidiFromLibrary(1);
    let kinds = EVERY_KIND.into_iter().chain([TrackKind::Group]);
    for kind in kinds {
        for accepts_midi in [false, true] {
            for on_lane in [false, true] {
                assert_eq!(
                    row_drop_target(kind, accepts_midi, &template, None, on_lane),
                    row_drop_target(kind, accepts_midi, &midi, None, on_lane),
                    "{kind:?}, midi {accepts_midi}, lane side {on_lane}"
                );
            }
        }
    }
    for zone in [
        TracksDropZone::EmptyHeaders,
        TracksDropZone::EmptyLanes { beat: 0.0 },
    ] {
        assert_eq!(
            below_tracks_drop(zone, &template, None),
            below_tracks_drop(zone, &midi, None)
        );
    }
}

#[test]
fn an_automation_track_takes_only_automation_clips() {
    let a = TrackKind::Automation;
    assert_eq!(
        row_drop_target(a, false, &DragPayload::AutomationFromLibrary(1), None, true),
        Some(RowDropTarget::Lane)
    );
    assert_eq!(
        row_drop_target(
            a,
            false,
            &DragPayload::AutomationFromLibrary(1),
            None,
            false
        ),
        None
    );
    for on_lane in [false, true] {
        assert_eq!(
            row_drop_target(a, false, &DragPayload::Wav("a.wav".into()), None, on_lane),
            None
        );
        assert_eq!(
            row_drop_target(a, false, &DragPayload::MidiFromLibrary(1), None, on_lane),
            None
        );
    }
}

#[test]
fn clips_land_on_their_own_kind_of_lane_only() {
    let midi = DragPayload::MidiFromLibrary(1);
    assert_eq!(
        row_drop_target(TrackKind::Instrument, true, &midi, None, true),
        Some(RowDropTarget::Lane)
    );
    assert_eq!(
        row_drop_target(TrackKind::Instrument, true, &midi, None, false),
        None
    );
    assert_eq!(
        row_drop_target(TrackKind::Sample, false, &midi, None, true),
        None
    );
    let sample = DragPayload::Instance {
        kind: ClipKind::Sample,
        source: LaneOwner::Track(0),
        instance_id: 1,
        grab_offset_beats: 0.0,
    };
    assert_eq!(
        row_drop_target(TrackKind::Recording, false, &sample, None, true),
        Some(RowDropTarget::Lane)
    );
    assert_eq!(
        row_drop_target(TrackKind::Bus, false, &sample, None, true),
        None
    );
}

#[test]
fn a_group_takes_a_midi_clip_only_while_it_holds_an_instrument() {
    let midi = DragPayload::MidiFromLibrary(1);
    assert_eq!(
        row_drop_target(TrackKind::Group, true, &midi, None, true),
        Some(RowDropTarget::Lane)
    );
    assert_eq!(
        row_drop_target(TrackKind::Group, true, &midi, None, false),
        None
    );
    assert_eq!(
        row_drop_target(TrackKind::Group, false, &midi, None, true),
        None
    );
    assert_eq!(
        row_drop_target(TrackKind::Bus, false, &midi, None, true),
        None
    );
}

#[test]
fn a_browser_sample_lands_only_on_a_samples_or_recording_lane() {
    let wav = DragPayload::Wav("a.wav".into());
    for kind in [TrackKind::Sample, TrackKind::Recording] {
        assert_eq!(
            row_drop_target(kind, false, &wav, None, true),
            Some(RowDropTarget::Lane)
        );
        assert_eq!(row_drop_target(kind, false, &wav, None, false), None);
    }
    for kind in [
        TrackKind::Instrument,
        TrackKind::Automation,
        TrackKind::Bus,
        TrackKind::Group,
    ] {
        for on_lane in [false, true] {
            assert_eq!(
                row_drop_target(kind, true, &wav, None, on_lane),
                None,
                "{kind:?}"
            );
        }
    }
}
