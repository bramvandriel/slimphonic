use super::*;
use crate::{RouteEdge, RouteTarget, SlimphonicApp, TrackKind};

fn pick(id: u64, kind: TrackKind, routes_to: &[u64]) -> SidechainPick {
    SidechainPick {
        id,
        name: format!("t{id}"),
        color: None,
        kind,
        carries_audio: kind.makes_audio(),
        routes_to: routes_to.iter().map(|&id| RouteTarget::Track(id)).collect(),
    }
}

fn ids(picks: &[SidechainPick], owner: u64) -> Vec<u64> {
    slot_source_options(picks, RouteTarget::Track(owner), SlotInput::Sidechain, None)
        .iter()
        .map(|t| t.id)
        .collect()
}

fn route(app: &mut SlimphonicApp, from: usize, to: usize, gain: f32) {
    let target = RouteTarget::Track(app.tracks[to].id);
    app.tracks[from]
        .route_targets
        .push(RouteEdge { target, gain });
}

/// Bram's example: Kick feeds Bass through a Mixer "Sidechain to this
/// track" (a gain-0 route), Pad through an ordinary route; Hats only
/// goes to Master. Bass's dropdown offers Kick and Pad, never Hats.
#[test]
fn only_tracks_routed_in_are_offered_at_any_gain() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let kick = app.add_track_with_name("Kick".into());
    let bass = app.add_track_with_name("Bass".into());
    let hats = app.add_track_with_name("Hats".into());
    let pad = app.add_track_with_name("Pad".into());
    route(&mut app, kick, bass, 0.0);
    route(&mut app, pad, bass, 100.0);
    let picks = sidechain_picks(&app);
    let bass_id = app.tracks[bass].id;
    assert_eq!(
        ids(&picks.tracks, bass_id),
        vec![app.tracks[kick].id, app.tracks[pad].id]
    );
    assert!(!ids(&picks.tracks, bass_id).contains(&app.tracks[hats].id));
    // Nothing is routed into Kick, so its dropdown has only None.
    assert!(ids(&picks.tracks, app.tracks[kick].id).is_empty());
}

/// A track the owner also feeds (a routing cycle) would loop the
/// owner's own output into its detector; an Automation track is never
/// audio.
#[test]
fn a_cycle_and_an_automation_track_are_not_offered() {
    let picks = [
        pick(1, TrackKind::Instrument, &[2]),
        pick(2, TrackKind::Bus, &[1]),
        pick(3, TrackKind::Automation, &[1]),
        pick(4, TrackKind::Sample, &[1]),
    ];
    assert_eq!(ids(&picks, 1), vec![4]);
}

/// A MIDI track makes no audio, so no effect listens to it; a MIDI source is any track that
/// plays notes.
#[test]
fn a_midi_track_is_no_sidechain_source_but_is_a_midi_source() {
    assert!(!offers(SlotInput::Sidechain, TrackKind::Midi));
    assert!(offers(SlotInput::Midi, TrackKind::Midi));
    assert!(offers(SlotInput::Midi, TrackKind::Instrument));
    assert!(!offers(SlotInput::Midi, TrackKind::Sample));
}

/// Removing the cable keeps the source selected (and feeding), shown
/// as "not routed" rather than silently swapped or dropped.
#[test]
fn a_source_no_longer_routed_in_stays_selected_and_is_marked() {
    let routed = [
        pick(1, TrackKind::Instrument, &[2]),
        pick(2, TrackKind::Instrument, &[]),
    ];
    let options = slot_source_options(&routed, RouteTarget::Track(2), SlotInput::Sidechain, None);
    assert_eq!(
        sidechain_selection(&routed, &options, Some(1)),
        SidechainSelection::Routed(&routed[0])
    );
    let unrouted = [
        pick(1, TrackKind::Instrument, &[]),
        pick(2, TrackKind::Instrument, &[]),
    ];
    let options = slot_source_options(&unrouted, RouteTarget::Track(2), SlotInput::Sidechain, None);
    assert!(options.is_empty());
    assert_eq!(
        sidechain_selection(&unrouted, &options, Some(1)),
        SidechainSelection::NotRouted(&unrouted[0])
    );
    assert_eq!(
        sidechain_selection(&unrouted, &options, None),
        SidechainSelection::None
    );
    // A source id with no track left reads as None, never a stray name.
    assert_eq!(
        sidechain_selection(&unrouted, &options, Some(99)),
        SidechainSelection::None
    );
}

/// The dropdown's rows: None, the sources routed in, a separator and the
/// "New sidechain input:" label, then every other audio track. The owner,
/// a track it feeds and an Automation track are never offered.
#[test]
fn the_rows_list_routed_sources_then_the_new_input_candidates() {
    let picks = [
        pick(1, TrackKind::Instrument, &[5]),
        pick(2, TrackKind::Instrument, &[]),
        pick(3, TrackKind::Automation, &[]),
        pick(4, TrackKind::Bus, &[]),
        pick(5, TrackKind::Instrument, &[4]),
        pick(6, TrackKind::Sample, &[]),
    ];
    let owner = RouteTarget::Track(5);
    let options = slot_source_options(&picks, owner, SlotInput::Sidechain, None);
    let selection = sidechain_selection(&picks, &options, None);
    assert_eq!(
        slot_source_rows(&picks, owner, SlotInput::Sidechain, &selection),
        vec![
            SidechainRow::None,
            SidechainRow::Routed(&picks[0]),
            SidechainRow::Separator,
            SidechainRow::NewLabel,
            SidechainRow::New(&picks[1]),
            SidechainRow::New(&picks[5]),
        ],
        "no Automation (3), no Bus 4 (the owner feeds it), not the owner"
    );
    let owner = RouteTarget::Track(2);
    let selection = SidechainSelection::None;
    let rows = slot_source_rows(&picks, owner, SlotInput::Sidechain, &selection);
    assert_eq!(rows[..2], [SidechainRow::None, SidechainRow::NoneYet]);
}

/// A new input is one undo step: the gain-0 route goes on undo and comes
/// back on redo (the slot's source is not part of undo: it stays selected,
/// shown "not routed", like any source whose cable is removed); a loop
/// changes nothing.
/// The MIDI list is the same rows over Instrument tracks only.
#[test]
fn the_midi_rows_hold_only_instrument_tracks() {
    let owner = RouteTarget::Track(9);
    let picks = vec![
        pick(1, TrackKind::Instrument, &[9]),
        pick(2, TrackKind::Bus, &[9]),
        pick(3, TrackKind::Sample, &[]),
        pick(4, TrackKind::Instrument, &[]),
        pick(5, TrackKind::Group, &[]),
        pick(9, TrackKind::Bus, &[]),
    ];
    let selection = SidechainSelection::None;
    assert_eq!(
        slot_source_rows(&picks, owner, SlotInput::Midi, &selection),
        [
            SidechainRow::None,
            SidechainRow::Routed(&picks[0]),
            SidechainRow::Separator,
            SidechainRow::NewLabel,
            SidechainRow::New(&picks[3]),
        ]
    );
}

/// "This track" is the first row after None on an Instrument or a Midi track's MIDI list, never
/// on a Recording, Sample, Bus or Master one, and never in the sidechain list.
#[test]
fn the_midi_rows_start_with_this_track_only_for_a_track_that_plays_notes() {
    let rows = |kind: TrackKind, owner: RouteTarget, input| {
        let picks = vec![pick(9, kind, &[]), pick(1, TrackKind::Instrument, &[9])];
        let selection = SidechainSelection::None;
        let rows = slot_source_rows(&picks, owner, input, &selection);
        rows.contains(&SidechainRow::OwnTrack)
            .then(|| rows.iter().position(|r| *r == SidechainRow::OwnTrack))
    };
    let own = RouteTarget::Track(9);
    for kind in [TrackKind::Instrument, TrackKind::Midi] {
        assert_eq!(rows(kind, own, SlotInput::Midi), Some(Some(1)), "{kind:?}");
    }
    for kind in [TrackKind::Recording, TrackKind::Sample, TrackKind::Bus] {
        assert_eq!(rows(kind, own, SlotInput::Midi), None, "{kind:?}");
    }
    assert_eq!(
        rows(TrackKind::Instrument, RouteTarget::Master, SlotInput::Midi),
        None
    );
    assert_eq!(rows(TrackKind::Instrument, own, SlotInput::Sidechain), None);
}

#[test]
fn a_new_sidechain_input_adds_a_silent_route_and_the_source_in_one_undo_step() {
    let path = crate::plugin_library::bundled_clap("slimphonic_wummsgeber", "wummsgeber.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Wummsgeber");
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let kick = app.add_track_with_name("Kick".into());
    let bass = app.add_track_with_name("Bass".into());
    let handle = app.tracks[bass].track.clone();
    app.add_effect_to_chain(
        &handle.effects,
        &crate::AnyPluginInfo::from_arc(Arc::new(info)),
    );
    let slot = handle.effects.snapshot()[0].clone();
    let (kick_id, bass_id) = (app.tracks[kick].id, app.tracks[bass].id);
    let target = RouteTarget::Track(bass_id);

    app.add_slot_route(crate::effects::SlotInput::Sidechain, &slot, target, kick_id);
    assert_eq!(
        slot.chosen(crate::effects::SlotInput::Sidechain),
        Some(kick_id)
    );
    let edge = app.tracks[kick]
        .route_targets
        .iter()
        .find(|e| e.target == target)
        .expect("the route");
    assert_eq!(edge.gain, 0.0);
    assert_eq!(
        app.new_rope.map(|r| (r.source_id, r.target)),
        Some((kick_id, target))
    );

    app.undo();
    assert!(app.tracks[kick]
        .route_targets
        .iter()
        .all(|e| e.target != target));
    app.redo();
    assert_eq!(
        slot.chosen(crate::effects::SlotInput::Sidechain),
        Some(kick_id)
    );
    assert!(app.tracks[kick]
        .route_targets
        .iter()
        .any(|e| e.target == target));

    // Bass already feeds nothing; make Kick downstream of Bass and a pick refused.
    app.tracks[bass].route_targets.push(RouteEdge {
        target: RouteTarget::Track(kick_id),
        gain: 100.0,
    });
    app.tracks[kick].route_targets.clear();
    slot.set_live(crate::effects::SlotInput::Sidechain, None);
    app.add_slot_route(crate::effects::SlotInput::Sidechain, &slot, target, kick_id);
    assert_eq!(
        slot.chosen(crate::effects::SlotInput::Sidechain),
        None,
        "a loop is refused"
    );
}

fn click_frames(ctx: &egui::Context, pos: egui::Pos2, mut frame: impl FnMut(&egui::Context)) {
    // A hover frame first: egui hit-tests a press against the previous frame's widgets.
    for pressed in [None, Some(true), Some(false)] {
        let mut events = vec![egui::Event::PointerMoved(pos)];
        events.extend(pressed.map(|pressed| egui::Event::PointerButton {
            pos,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        }));
        let input = egui::RawInput {
            events,
            ..Default::default()
        };
        let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            frame(ctx)
        });
    }
}

/// The whole editor window: a track's Wummsgeber shows the dropdown in
/// its bar and picking Kick sets the slot's `sidechain_source`; the
/// same plugin on Master lists the tracks routed to Master
/// (a 0 % edge included), never one that is not.
#[test]
fn picking_a_source_in_the_editor_bar_sets_it_and_master_lists_tracks_routed_to_it() {
    let path = crate::plugin_library::bundled_clap("slimphonic_wummsgeber", "wummsgeber.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Wummsgeber");
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let kick = app.add_track_with_name("Kick".into());
    let bass = app.add_track_with_name("Bass".into());
    let hats = app.add_track_with_name("Hats".into());
    route(&mut app, kick, bass, 0.0);
    let handle = app.tracks[bass].track.clone();
    app.add_effect_to_chain(
        &handle.effects,
        &crate::AnyPluginInfo::from_arc(Arc::new(info)),
    );
    let slot = handle.effects.snapshot()[0].clone();
    assert!(slot.has_sidechain_port());
    slot.show_editor.store(true, Ordering::Relaxed);
    let picks = sidechain_picks(&app);
    let bass_id = app.tracks[bass].id;
    let kick_id = app.tracks[kick].id;
    let hats_id = app.tracks[hats].id;
    let mut placements = WindowPlacements::default();

    let ctx = crate::fonts::context();
    let mut draw = |ctx: &egui::Context, owner: RouteTarget| {
        ctx.data_mut(|d| {
            d.remove::<egui::Rect>(egui::Id::new(SIDECHAIN_COMBO_PROBE_ID));
            d.remove::<Vec<(Option<u64>, egui::Rect)>>(egui::Id::new(SIDECHAIN_ENTRY_PROBE_ID));
        });
        let _ = draw_effect_editor_window(
            ctx,
            &slot,
            48_000,
            120.0,
            0,
            crate::span_edit::SnapGrid::new(4, crate::time_signature::TimeSignature::COMMON),
            None,
            Some(owner),
            effect_owner_accent(None, &ctx.global_style().visuals),
            &picks,
            &mut placements,
            &PluginFacts::default(),
            None,
            EffectWindowKeys::default(),
            false,
        );
    };
    let combo_rect = |ctx: &egui::Context| {
        ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(SIDECHAIN_COMBO_PROBE_ID)))
    };
    let entries = |ctx: &egui::Context| {
        ctx.data(|d| {
            d.get_temp::<Vec<(Option<u64>, egui::Rect)>>(egui::Id::new(SIDECHAIN_ENTRY_PROBE_ID))
        })
        .unwrap_or_default()
    };

    let bass_t = RouteTarget::Track(bass_id);
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        let ctx = &ui.ctx().clone();
        draw(ctx, bass_t)
    });
    let combo = combo_rect(&ctx).expect("the picker in the wrapper bar");
    click_frames(&ctx, combo.center(), |ctx| draw(ctx, bass_t));
    // A popup's first frame is an invisible sizing pass; read the
    // entries where the next one draws them.
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        let ctx = &ui.ctx().clone();
        draw(ctx, bass_t)
    });
    let listed = entries(&ctx);
    let listed_ids: Vec<Option<u64>> = listed.iter().map(|(id, _)| *id).collect();
    assert_eq!(
        listed_ids,
        vec![None, Some(kick_id), Some(hats_id)],
        "None, the routed Kick, then Hats under the new inputs"
    );
    let kick_entry = listed[1].1;
    click_frames(&ctx, kick_entry.center(), |ctx| draw(ctx, bass_t));
    assert_eq!(
        slot.chosen(crate::effects::SlotInput::Sidechain),
        Some(kick_id)
    );
}

/// Master's own slots get the dropdown, listing exactly the tracks
/// routed to Master (a 0 % sidechain edge included).
#[test]
fn master_slots_list_the_tracks_routed_to_master() {
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let kick = app.add_track_with_name("Kick".into());
    let pad = app.add_track_with_name("Pad".into());
    let hats = app.add_track_with_name("Hats".into());
    // New tracks route to Master by default; set each edge by hand.
    for track in &mut app.tracks {
        track.route_targets.clear();
    }
    for (idx, gain) in [(kick, 0.0), (pad, 100.0)] {
        app.tracks[idx].route_targets.push(RouteEdge {
            target: RouteTarget::Master,
            gain,
        });
    }
    route(&mut app, hats, pad, 100.0);
    let picks = sidechain_picks(&app);
    let listed: Vec<u64> = slot_source_options(
        &picks.tracks,
        RouteTarget::Master,
        SlotInput::Sidechain,
        None,
    )
    .iter()
    .map(|t| t.id)
    .collect();
    assert_eq!(listed, vec![app.tracks[kick].id, app.tracks[pad].id]);
}

fn output_bus_pick(id: u64, routes_to: &[u64]) -> SidechainPick {
    SidechainPick {
        carries_audio: false,
        ..pick(id, TrackKind::Bus, routes_to)
    }
}

/// An Output Bus's sum goes to its port, so no audio sidechain is offered it anew, whether
/// or not it is cabled in.
#[test]
fn an_output_bus_is_no_sidechain_source() {
    let picks = [
        pick(1, TrackKind::Instrument, &[]),
        output_bus_pick(2, &[1]),
        output_bus_pick(3, &[]),
    ];
    let owner = RouteTarget::Track(1);
    assert!(ids(&picks, 1).is_empty());
    let selection = sidechain_selection(&picks, &[], None);
    let rows = slot_source_rows(&picks, owner, SlotInput::Sidechain, &selection);
    assert_eq!(rows, vec![SidechainRow::None, SidechainRow::NoneYet]);
}

/// A send track is a Midi track: no audio, but its note log is a note source.
#[test]
fn a_send_track_is_still_a_midi_source() {
    let picks = [
        pick(1, TrackKind::Instrument, &[]),
        pick(2, TrackKind::Midi, &[1]),
    ];
    let owner = RouteTarget::Track(1);
    assert!(ids(&picks, 1).is_empty(), "no audio sidechain");
    let midi = slot_source_options(&picks, owner, SlotInput::Midi, None);
    assert_eq!(midi.iter().map(|t| t.id).collect::<Vec<_>>(), vec![2]);
}

/// A tap already on an Output Bus keeps its row, unmarked; a bus that is not the pick is
/// still left out.
#[test]
fn an_existing_tap_on_an_output_bus_stays_listed() {
    let picks = [
        pick(1, TrackKind::Instrument, &[]),
        output_bus_pick(2, &[1]),
        output_bus_pick(3, &[1]),
    ];
    let owner = RouteTarget::Track(1);
    let options = slot_source_options(&picks, owner, SlotInput::Sidechain, Some(2));
    assert_eq!(options.iter().map(|t| t.id).collect::<Vec<_>>(), vec![2]);
    let selection = sidechain_selection(&picks, &options, Some(2));
    assert_eq!(selection, SidechainSelection::Routed(&picks[1]));
    let rows = slot_source_rows(&picks, owner, SlotInput::Sidechain, &selection);
    assert_eq!(
        rows,
        vec![SidechainRow::None, SidechainRow::Routed(&picks[1])]
    );
}

/// The picker's reason comes from the routing view, found by the slot's place in its chain.
#[test]
fn a_sidechain_pick_whose_track_has_not_arrived_reaches_the_picker_as_waiting() {
    let path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
    let info = crate::clap_host::plugins_in_file(&path)
        .expect("the bundled plugin scans")
        .remove(0);
    let mut app = SlimphonicApp::new(crate::fonts::context(), None, None);
    let bass = app.add_track_with_name("Bass".into());
    let handle = app.tracks[bass].track.clone();
    app.add_effect_to_chain(
        &handle.effects,
        &crate::AnyPluginInfo::from_arc(Arc::new(info)),
    );
    let slot = handle.effects.snapshot()[0].clone();
    let reason = |p: &SourcePicks, kind| {
        (p.unresolved.iter())
            .find(|(id, k, _)| *id == slot.id && *k == kind)
            .map(|(_, _, why)| why.clone())
    };
    assert_eq!(reason(&sidechain_picks(&app), SlotInput::Sidechain), None);
    slot.set_live(crate::effects::SlotInput::Sidechain, Some(987_654_321));
    let picks = sidechain_picks(&app);
    assert_eq!(
        reason(&picks, SlotInput::Sidechain),
        Some("waiting for track 987654321".to_string())
    );
    assert_eq!(reason(&picks, SlotInput::Midi), None);
}

/// A real song with one Reference track and Master's Bridge on it, and what the picker reads.
struct BridgeRig {
    app: SlimphonicApp,
    _driver: crate::audio_backend::fake::FakeDriver,
    slot: Arc<effects::EffectSlot>,
    picks: SourcePicks,
    reference: u64,
}

fn bridge_rig() -> BridgeRig {
    let (mut app, driver) = crate::app_ab_tests::app_with_engine();
    let idx = app.add_reference_track();
    let reference = app.tracks[idx].id;
    let slot = crate::app_meter_bridge_tests::bridges(&app).remove(0);
    let picks = sidechain_picks(&app);
    BridgeRig {
        app,
        _driver: driver,
        slot,
        picks,
        reference,
    }
}

fn bridge_frame(
    ctx: &egui::Context,
    slot: &Arc<effects::EffectSlot>,
    picks: &SourcePicks,
    events: Vec<egui::Event>,
    steps: &mut Vec<crate::app_undo::EffectStep>,
) -> egui::Rect {
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    let _ = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_slot_source_picker(
                ui,
                slot,
                RouteTarget::Master,
                picks,
                BarLayer::Plain,
                SlotInput::Sidechain,
                steps,
            );
        });
    });
    ctx.data(|d| d.get_temp::<egui::Rect>(egui::Id::new(SIDECHAIN_COMBO_PROBE_ID)))
        .expect("the dropdown")
}

/// A press and a release of `button` at `pos`, a frame each.
fn click_at(
    ctx: &egui::Context,
    slot: &Arc<effects::EffectSlot>,
    picks: &SourcePicks,
    pos: egui::Pos2,
    button: egui::PointerButton,
    steps: &mut Vec<crate::app_undo::EffectStep>,
) {
    for pressed in [true, false] {
        let events = vec![
            egui::Event::PointerMoved(pos),
            egui::Event::PointerButton {
                pos,
                button,
                pressed,
                modifiers: Default::default(),
            },
        ];
        bridge_frame(ctx, slot, picks, events, steps);
    }
}

#[test]
fn a_picked_reference_stays_and_a_right_click_returns_to_follow() {
    use crate::app_undo::EffectStep;
    let BridgeRig {
        slot,
        picks,
        reference,
        ..
    } = bridge_rig();
    let bridge = slot.bridge.as_ref().expect("a Bridge");
    bridge.set_followed(Some(reference));
    let ctx = crate::fonts::context();
    let mut steps = Vec::new();
    let combo = bridge_frame(&ctx, &slot, &picks, vec![], &mut steps);
    assert!(bridge.follows(), "a new Bridge follows");

    // Open the list and pick the Reference row.
    click_at(
        &ctx,
        &slot,
        &picks,
        combo.center(),
        egui::PointerButton::Primary,
        &mut steps,
    );
    bridge_frame(&ctx, &slot, &picks, vec![], &mut steps);
    let entries = ctx
        .data(|d| {
            d.get_temp::<Vec<(Option<u64>, egui::Rect)>>(egui::Id::new(SIDECHAIN_ENTRY_PROBE_ID))
        })
        .expect("the open list");
    let row = entries
        .iter()
        .find(|(id, _)| *id == Some(reference))
        .expect("the reference")
        .1;
    click_at(
        &ctx,
        &slot,
        &picks,
        row.center(),
        egui::PointerButton::Primary,
        &mut steps,
    );
    assert!(!bridge.follows(), "a pick fixes it");
    assert_eq!(slot.chosen(SlotInput::Sidechain), Some(reference));
    assert_eq!(steps, vec![EffectStep::BridgePick(slot.id, None, true)]);

    // The chosen row again changes nothing: no second step.
    for pos in [combo.center(), row.center()] {
        let button = egui::PointerButton::Primary;
        click_at(&ctx, &slot, &picks, pos, button, &mut steps);
        bridge_frame(&ctx, &slot, &picks, vec![], &mut steps);
    }
    assert_eq!(steps.len(), 1);

    // The followed track moves on; a fixed Bridge does not.
    bridge.set_followed(Some(9));
    assert_eq!(slot.sidechain_pick(), Some(reference));

    steps.clear();
    let ctx = crate::fonts::context();
    let combo = bridge_frame(&ctx, &slot, &picks, vec![], &mut steps);
    click_at(
        &ctx,
        &slot,
        &picks,
        combo.center(),
        egui::PointerButton::Secondary,
        &mut steps,
    );
    assert!(bridge.follows(), "a right-click follows again");
    assert_eq!(slot.chosen(SlotInput::Sidechain), None);
    assert_eq!(slot.sidechain_pick(), Some(9));
    assert_eq!(
        steps,
        vec![EffectStep::BridgePick(slot.id, Some(reference), false)]
    );
}

#[test]
fn undoing_a_pick_on_a_bridge_brings_back_follow() {
    let BridgeRig {
        mut app,
        slot,
        reference,
        ..
    } = bridge_rig();
    // A pick that fixes it, already made: the step holds the flag and source it had.
    slot.bridge.as_ref().unwrap().set_follows(false);
    slot.set_source(SlotInput::Sidechain, Some(reference));
    app.push_effect_step(crate::app_undo::EffectStep::BridgePick(slot.id, None, true));
    app.undo();
    let back = crate::app_meter_bridge_tests::bridges(&app).remove(0);
    assert_eq!(back.follows_reference(), Some(true));
    assert_eq!(back.chosen(SlotInput::Sidechain), None);
}

/// Opens `slot`'s picker on Master and clicks the row of `id`, returning the steps and the
/// "new input" the picker handed back.
fn click_row(
    ctx: &egui::Context,
    slot: &Arc<effects::EffectSlot>,
    picks: &SourcePicks,
    id: u64,
    steps: &mut Vec<crate::app_undo::EffectStep>,
) {
    let combo = bridge_frame(ctx, slot, picks, vec![], steps);
    click_at(
        ctx,
        slot,
        picks,
        combo.center(),
        egui::PointerButton::Primary,
        steps,
    );
    bridge_frame(ctx, slot, picks, vec![], steps);
    let entries = ctx
        .data(|d| {
            d.get_temp::<Vec<(Option<u64>, egui::Rect)>>(egui::Id::new(SIDECHAIN_ENTRY_PROBE_ID))
        })
        .expect("the open list");
    let row = entries
        .iter()
        .find(|(i, _)| *i == Some(id))
        .expect("the row")
        .1;
    click_at(
        ctx,
        slot,
        picks,
        row.center(),
        egui::PointerButton::Primary,
        steps,
    );
}

#[test]
fn picking_a_reference_on_masters_bridge_is_one_undo_step_and_marks_the_song_changed() {
    let BridgeRig {
        mut app,
        slot,
        picks,
        reference,
        ..
    } = bridge_rig();
    let ctx = crate::fonts::context();
    let (mut steps, revision) = (Vec::new(), crate::edit_history::edit_revision());
    click_row(&ctx, &slot, &picks, reference, &mut steps);
    for step in steps {
        app.push_effect_step(step);
    }
    let bridge = slot.bridge.as_ref().unwrap();
    assert!(!bridge.follows());
    assert_eq!(slot.chosen(SlotInput::Sidechain), Some(reference));
    assert_ne!(
        crate::edit_history::edit_revision(),
        revision,
        "marked changed"
    );
    let depth = app.undo.undo_stack.len();
    app.undo();
    assert_eq!(app.undo.undo_stack.len(), depth - 1, "one step");
    let back = crate::app_meter_bridge_tests::bridges(&app).remove(0);
    assert_eq!(back.follows_reference(), Some(true));
    assert_eq!(back.chosen(SlotInput::Sidechain), None);
    app.redo();
    let again = crate::app_meter_bridge_tests::bridges(&app).remove(0);
    assert_eq!(again.follows_reference(), Some(false));
    assert_eq!(again.chosen(SlotInput::Sidechain), Some(reference));
}

#[test]
fn a_fixed_reference_pick_reads_as_routed_not_as_not_routed() {
    let BridgeRig {
        slot,
        picks,
        reference,
        ..
    } = bridge_rig();
    slot.set_source(SlotInput::Sidechain, Some(reference));
    let options = slot_source_options(
        &picks.tracks,
        RouteTarget::Master,
        SlotInput::Sidechain,
        Some(reference),
    );
    assert!(matches!(
        sidechain_selection(&picks.tracks, &options, Some(reference)),
        SidechainSelection::Routed(_)
    ));
}

#[test]
fn a_reference_is_not_offered_to_a_track_slots_picker() {
    let BridgeRig {
        mut app, reference, ..
    } = bridge_rig();
    let idx = app.add_track_with_name("Bass".into());
    let owner = RouteTarget::Track(app.tracks[idx].id);
    let picks = sidechain_picks(&app);
    let offered = |o| {
        let mut ids: Vec<u64> = slot_source_new(&picks.tracks, o, SlotInput::Sidechain)
            .iter()
            .map(|t| t.id)
            .collect();
        ids.extend(
            slot_source_options(&picks.tracks, o, SlotInput::Sidechain, None)
                .iter()
                .map(|t| t.id),
        );
        ids.contains(&reference)
    };
    assert!(!offered(owner));
    assert!(offered(RouteTarget::Master));
}

#[test]
fn a_refused_new_pick_leaves_follow_as_it_was() {
    let BridgeRig {
        mut app, reference, ..
    } = bridge_rig();
    let idx = app.add_track_with_name("Bass".into());
    let owner = RouteTarget::Track(app.tracks[idx].id);
    let slot = crate::app_meter_bridge_tests::bridges(&app).remove(0);
    let depth = app.undo.undo_stack.len();
    // Forced past the picker: no route can reach a track from a Reference.
    app.add_slot_route(SlotInput::Sidechain, &slot, owner, reference);
    assert_eq!(slot.follows_reference(), Some(true));
    assert_eq!(slot.chosen(SlotInput::Sidechain), None);
    assert_eq!(app.undo.undo_stack.len(), depth);
}

#[test]
fn a_take_track_reads_as_routed_to_its_input_bus_and_is_not_offered_anew() {
    let mut app = SlimphonicApp::for_test();
    app.add_track(crate::InstrumentKind::Bus);
    app.add_track(crate::InstrumentKind::Bus);
    let (bus, take) = (app.tracks[0].id, app.tracks[1].id);
    app.tracks[1].bus_child = Some(crate::app_bus_hardware::BusChild::Take);
    app.tracks[1].linked_to = Some(bus);
    let owner = RouteTarget::Track(bus);

    assert!(
        app.routes_between(take, owner),
        "the computed take feed counts"
    );
    let picks = sidechain_picks(&app);
    let offered = slot_source_new(&picks.tracks, owner, SlotInput::Sidechain);
    assert!(
        offered.iter().all(|t| t.id != take),
        "listed as routed, not as new"
    );
}
