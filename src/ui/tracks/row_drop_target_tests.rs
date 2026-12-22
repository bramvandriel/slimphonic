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

/// The dragged plugin's kind with no catalogue row: the scan's.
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

/// The catalogue's kind beats the scan's for a dragged plugin: a scanned instrument the
/// catalogue files as a MIDI effect is dragged as one (it does not light a Group that takes
/// no MIDI, as an instrument would).
#[test]
#[cfg(target_os = "linux")]
fn a_dragged_plugin_the_catalogue_calls_a_midi_effect_is_one() {
    let prefs = crate::plugin_prefs::tests::prefs_with_surge_a_midi_effect();
    let surge = DragPayload::Plugin(crate::AnyPluginInfo::from_arc(std::sync::Arc::new(
        crate::clap_host::ClapPluginInfo {
            plugin_id: "org.surge-synth-team.surge-xt".into(),
            features: vec!["instrument".into()],
            ..Default::default()
        },
    )));
    assert_eq!(kind_of_drag(&surge), Some(crate::HostedKind::Instrument));
    let kind = dragged_plugin_kind(&prefs, Some(&surge));
    assert_eq!(kind, Some(crate::HostedKind::MidiEffect));
}

/// The one rule `TrackKind::chain_takes` for every kind and role, and a row lights for a
/// carried slot or a dragged effect of that role exactly when it holds: an audio chain needs
/// audio (a Midi track, the note row of a hardware Bus, has none), a MIDI chain a track that
/// plays notes into an instrument or a Group with `accepts_midi`.
#[test]
fn a_row_lights_for_an_effect_exactly_when_its_chain_takes_it() {
    use crate::effects::EffectRole::{Audio, Midi};
    let every_kind = [
        TrackKind::Instrument,
        TrackKind::Bus,
        TrackKind::Sample,
        TrackKind::Recording,
        TrackKind::Automation,
        TrackKind::Group,
        TrackKind::Midi,
        TrackKind::Reference,
    ];
    let plugins = [(Audio, effect()), (Midi, clap_plugin(&["note-effect"]))];
    for kind in every_kind {
        for accepts_midi in [false, true] {
            for (role, plugin) in &plugins {
                let takes = match role {
                    Audio => !matches!(kind, TrackKind::Automation | TrackKind::Midi),
                    Midi => {
                        kind == TrackKind::Instrument || (kind == TrackKind::Group && accepts_midi)
                    }
                };
                let slot = DragPayload::EffectSlot {
                    from: crate::EffectChainId::track(9, *role),
                    slot_id: 1,
                    name: "X".into(),
                };
                let lit = takes.then_some(RowDropTarget::WholeRow);
                let msg = format!("{kind:?}, accepts MIDI {accepts_midi}, {role:?}");
                assert_eq!(kind.chain_takes(accepts_midi, *role), takes, "{msg}");
                assert_eq!(
                    row_drop_target(kind, accepts_midi, &slot, None, false),
                    lit,
                    "slot, {msg}"
                );
                for on_lane in [false, true] {
                    let target =
                        row_drop_target(kind, accepts_midi, plugin, kind_of_drag(plugin), on_lane);
                    assert_eq!(target, lit, "plugin, lane side {on_lane}, {msg}");
                }
            }
        }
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
