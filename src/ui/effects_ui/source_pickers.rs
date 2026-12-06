//! The wrapper bar's source pickers: a slot's sidechain or MIDI-in source, and the MIDI input claim picker.

use super::*;
use crate::collab::resolve::Reference;

/// The wrapper bar's "Sidechain: [source]" or "MIDI in: [source]" dropdown
/// (`kind`): which track feeds this slot's sidechain, or sends it notes.
/// The MIDI one starts with "This track" when the effect's own track plays notes, then lists
/// the Instrument tracks routed in (a Schrittmacher on one
/// qualifies), has no "(not routed)" row (a pick without its rope stays,
/// shown with the resolver's reason, and plays again with the rope), and says "New MIDI input:". The sidechain
/// one lists the tracks routed into `owner`, then
/// under "New sidechain input:" every other track that could be routed in;
/// picking one of those asks the caller (the return value) for a gain-0 route
/// plus the source, since the picker cannot reach the app. A source that
/// is no longer routed in stays selected (it still feeds the detector, so a
/// removed cable never silently changes the sound, and undoing the removal
/// restores it), marked "(not routed)"; picking None or a routed track
/// replaces it. The list is a bar picker on `layer`, so it shows above a
/// docked plugin GUI.
pub(super) fn draw_slot_source_picker(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    owner: crate::RouteTarget,
    source_picks: &SourcePicks,
    layer: BarLayer,
    kind: SlotInput,
    steps: &mut Vec<EffectStep>,
) -> Option<u64> {
    let picks = &source_picks.tracks;
    let unresolved = (source_picks.unresolved.iter())
        .find(|(id, k, _)| *id == slot.id && *k == kind)
        .map(|(_, _, why)| why.as_str());
    let current = slot.chosen(kind);
    // A Meter Bridge's sidechain follows the A/B reference unless the user fixed one.
    let bridge = slot
        .bridge
        .as_ref()
        .filter(|_| kind == SlotInput::Sidechain);
    let following = bridge.is_some_and(|b| b.follows());
    let shown = if following {
        bridge.and_then(|b| b.followed())
    } else {
        current
    };
    let options = slot_source_options(picks, owner, kind, shown);
    let mut selection = sidechain_selection(picks, &options, shown);
    if let (SlotInput::Midi, SidechainSelection::NotRouted(_)) = (kind, &selection) {
        selection = SidechainSelection::None;
    }
    let own = own_note_source(picks, owner, kind);
    let rows = slot_source_rows(picks, owner, kind, &selection);
    let warn = ui.visuals().warn_fg_color;
    let weak = ui.visuals().weak_text_color();
    let pick_text = |t: &SidechainPick| {
        let text = egui::RichText::new(&t.name);
        match t.color {
            Some(color) => text.color(color),
            None => text,
        }
    };
    let not_routed_text =
        |t: &SidechainPick| egui::RichText::new(format!("{} (not routed)", t.name)).color(warn);
    let (selected_text, selected_color) = match selection {
        _ if following => match &selection {
            SidechainSelection::Routed(t) | SidechainSelection::NotRouted(t) => {
                (format!("Follow: {}", t.name), t.color)
            }
            SidechainSelection::None => ("Follow".to_string(), None),
        },
        _ if unresolved.is_some() => {
            let why = unresolved.unwrap_or_default();
            let name = current.and_then(|id| picks.iter().find(|t| t.id == id));
            (
                name.map_or(why.to_string(), |t| format!("{} ({why})", t.name)),
                Some(warn),
            )
        }
        SidechainSelection::None if own.is_some() && current == own => {
            (THIS_TRACK.to_string(), None)
        }
        SidechainSelection::None => ("None".to_string(), None),
        SidechainSelection::Routed(t) => (t.name.clone(), t.color),
        SidechainSelection::NotRouted(t) => (format!("{} (not routed)", t.name), Some(warn)),
    };
    let (label, popup_name, new_label) = match kind {
        // The Meter Bridge's second input is what it compares the song with.
        SlotInput::Sidechain if bridge.is_some() => (
            "Compare with:",
            "sidechain_source",
            "New input to compare with:",
        ),
        SlotInput::Sidechain => ("Sidechain:", "sidechain_source", "New sidechain input:"),
        SlotInput::Midi => ("MIDI in:", "midi_source", "New MIDI input:"),
    };
    ui.label(bar_text(label));
    let popup_id = ui.make_persistent_id((popup_name, slot.id));
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let face = crate::ui::widgets::DropdownOpts::new(selected_text)
        .width(SIDECHAIN_COMBO_WIDTH)
        .truncate()
        .color(selected_color);
    let combo = crate::ui::widgets::dropdown_face(ui, face, open);
    if combo.clicked() {
        egui::Popup::toggle_id(ui.ctx(), popup_id);
    }
    let items: Vec<PickerItem> = rows
        .iter()
        .map(|row| match row {
            SidechainRow::None => PickerItem::new("None", !following && current.is_none()),
            SidechainRow::OwnTrack => PickerItem::new(THIS_TRACK, current == own),
            SidechainRow::Routed(t) | SidechainRow::New(t) => {
                PickerItem::new(pick_text(t), !following && current == Some(t.id))
            }
            SidechainRow::NotRouted(t) => PickerItem::new(not_routed_text(t), true).inert(),
            SidechainRow::NoneYet => PickerItem::new(
                egui::RichText::new("(none connected yet)").color(weak),
                false,
            )
            .inert(),
            SidechainRow::Separator => PickerItem::separator(),
            SidechainRow::NewLabel => {
                PickerItem::new(egui::RichText::new(new_label).color(weak), false).inert()
            }
        })
        .collect();
    let picked = super::super::wrapper_overlay::bar_picker(
        ui,
        layer,
        popup_id,
        &combo,
        SIDECHAIN_COMBO_WIDTH,
        &items,
    );
    let mut new_source = None;
    // One step for the pick and the flag together, so an undo brings back both.
    let step = |steps: &mut Vec<EffectStep>| {
        steps.push(match bridge {
            Some(_) => EffectStep::BridgePick(slot.id, current, following),
            None => EffectStep::Source(slot.id, kind, current),
        });
        if let Some(bridge) = bridge {
            bridge.set_follows(false);
        }
    };
    match picked.and_then(|i| rows.get(i)) {
        Some(SidechainRow::None) => {
            step(steps);
            slot.set_source(kind, None)
        }
        Some(SidechainRow::Routed(t)) => {
            step(steps);
            slot.set_source(kind, Some(t.id))
        }
        Some(SidechainRow::OwnTrack) => {
            step(steps);
            slot.set_source(kind, own)
        }
        Some(SidechainRow::New(t)) => new_source = Some(t.id),
        _ => {}
    }
    if let Some(bridge) = bridge.filter(|_| !following && combo.secondary_clicked()) {
        steps.push(EffectStep::BridgePick(slot.id, current, false));
        bridge.set_follows(true);
        slot.set_source(kind, None);
    }
    #[cfg(test)]
    {
        let probed = ui.ctx().data(|d| {
            d.get_temp::<Vec<egui::Rect>>(super::super::wrapper_overlay::row_probe_id(popup_id))
        });
        if egui::Popup::is_id_open(ui.ctx(), popup_id) {
            for (row, rect) in rows.iter().zip(probed.unwrap_or_default()) {
                match row {
                    SidechainRow::None => record_sidechain_probe(ui.ctx(), None, rect),
                    SidechainRow::OwnTrack => record_sidechain_probe(ui.ctx(), own, rect),
                    SidechainRow::Routed(t) | SidechainRow::New(t) => {
                        record_sidechain_probe(ui.ctx(), Some(t.id), rect)
                    }
                    _ => {}
                }
            }
        }
    }
    let hover = match (kind, selection) {
        _ if unresolved.is_some() => format!(
            "{} This pick is stored but not in effect: {}.",
            icons::WARNING,
            unresolved.unwrap_or_default()
        ),
        (SlotInput::Midi, _) => "\"This track\" sends this effect the notes its own track plays, \
              live keys and clips, after the track's MIDI effects. Instrument tracks routed \
              into this one send theirs, in step with its audio. A track under \"New MIDI \
              input\" gets a silent (0 %) route into this one when picked; erasing the \
              cable keeps the choice, not in effect until the cable is back."
            .to_string(),
        _ if bridge.is_some() => "Follow compares with the reference last selected or \
              listened to. Pick a reference to fix it; right-click here to follow again."
            .to_string(),
        (_, SidechainSelection::NotRouted(t)) => format!(
            "{} still feeds this sidechain but is no longer routed into this \
             track. Route it in again in the Mixer, or pick another source.",
            t.name
        ),
        _ => "Tracks routed into this one, at any level. A track under \"New \
              sidechain input\" gets a silent (0 %) route into this one when \
              picked: it feeds the sidechain without being heard."
            .to_string(),
    };
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(SIDECHAIN_COMBO_PROBE_ID), combo.rect));
    super::super::wrapper_overlay::hover_text(combo, layer, hover);
    new_source
}

/// Tests only: where the dropdown and each of its entries (`None` = the
/// "None" entry) were drawn last frame, so a test can click them.
#[cfg(test)]
pub(super) const SIDECHAIN_COMBO_PROBE_ID: &str = "sidechain_combo_probe";
#[cfg(test)]
pub(super) const SIDECHAIN_ENTRY_PROBE_ID: &str = "sidechain_entry_probe";

#[cfg(test)]
fn record_sidechain_probe(ctx: &egui::Context, entry: Option<u64>, rect: egui::Rect) {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<Vec<(Option<u64>, egui::Rect)>>(egui::Id::new(
            SIDECHAIN_ENTRY_PROBE_ID,
        ))
        .push((entry, rect))
    });
}

/// One device the "Claim MIDI" list offers.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ClaimDevice {
    pub id: crate::midi::DeviceId,
    pub label: String,
    pub present: bool,
}

/// The list's devices: connected ones, then remembered absent ones, the
/// computer keyboard last.
pub(crate) fn claim_devices(registry: &crate::midi::DeviceRegistry) -> Vec<ClaimDevice> {
    let row = |e: &crate::midi::DeviceEntry, keyboard: bool| ClaimDevice {
        id: e.id.clone(),
        label: if keyboard {
            e.id.as_str().to_string()
        } else {
            e.id.short_label().to_string()
        },
        present: e.present,
    };
    let mut rows: Vec<ClaimDevice> = registry
        .listed()
        .into_iter()
        .map(|e| row(e, false))
        .collect();
    rows.extend(registry.keyboard().map(|e| row(e, true)));
    rows
}

/// The list's rows: one per device, the device a track claims but the
/// registry does not know appended as absent.
pub(super) fn claim_entries(
    devices: &[ClaimDevice],
    claims: &[crate::midi::routing::MidiClaim],
) -> Vec<ClaimDevice> {
    let mut all = devices.to_vec();
    for claim in claims {
        if !all.iter().any(|d| d.id == claim.device) {
            all.push(ClaimDevice {
                id: claim.device.clone(),
                label: claim.device.short_label().to_string(),
                present: false,
            });
        }
    }
    all
}

/// The instrument wrapper bar's "Claim MIDI: [summary]" dropdown: the devices
/// this track always hears, as a check list. Checking one takes that
/// device out of the pool that follows the focus track. Returns the check
/// toggled this frame, applied after the frame as one undo step.
pub(super) fn draw_claim_picker(
    ui: &mut egui::Ui,
    track_id: u64,
    claims: &[crate::midi::routing::MidiClaim],
    devices: &[ClaimDevice],
    layer: BarLayer,
) -> Option<crate::midi::routing::ClaimAction> {
    ui.label(bar_text("Claim MIDI:"));
    let popup_id = ui.make_persistent_id(("midi_claims", track_id));
    let open = egui::Popup::is_id_open(ui.ctx(), popup_id);
    let summary = crate::midi::routing::claim_summary(claims);
    let face = crate::ui::widgets::DropdownOpts::new(summary)
        .width(SIDECHAIN_COMBO_WIDTH)
        .truncate();
    let combo = crate::ui::widgets::dropdown_face(ui, face, open);
    let combo = super::super::wrapper_overlay::hover_text(
        combo,
        layer,
        "Devices this track always hears. A claimed device no longer follows the focus track.",
    );
    if combo.clicked() {
        egui::Popup::toggle_id(ui.ctx(), popup_id);
    }
    let weak = ui.visuals().weak_text_color();
    let entries = claim_entries(devices, claims);
    let items: Vec<PickerItem> = entries
        .iter()
        .map(|device| {
            let name = if device.present {
                device.label.clone()
            } else {
                format!("{} (not connected)", device.label)
            };
            let text = egui::RichText::new(name);
            let text = if device.present {
                text
            } else {
                text.color(weak)
            };
            let on = claims.iter().any(|c| c.device == device.id);
            PickerItem::new(text, on)
        })
        .collect();
    let picked = super::super::wrapper_overlay::bar_picker(
        ui,
        layer,
        popup_id,
        &combo,
        SIDECHAIN_COMBO_WIDTH,
        &items,
    )?;
    let device = entries.get(picked)?;
    let on = !claims.iter().any(|c| c.device == device.id);
    Some(crate::midi::routing::ClaimAction {
        track_id,
        device: device.id.clone(),
        on,
    })
}

/// The sidechain dropdown's fixed width, so a long track name can't widen
/// the wrapper bar past a narrow panel.
const SIDECHAIN_COMBO_WIDTH: f32 = 110.0;

/// One track as the sidechain dropdown sees it.
pub(crate) struct SidechainPick {
    pub id: u64,
    pub name: String,
    /// `Track::color`, what the Tracks pane draws.
    pub color: Option<egui::Color32>,
    pub kind: crate::TrackKind,
    /// `Track::carries_audio_for_routing`: false for an Output Bus, which no audio sidechain
    /// is offered anew.
    pub carries_audio: bool,
    /// Where this one's output is routed, at any gain: the Mixer's
    /// "Sidechain to ..." is a gain-0 route.
    pub routes_to: Vec<crate::RouteTarget>,
}

/// What the source dropdowns read: every track, and the picks stored but not in effect.
#[derive(Default)]
pub(crate) struct SourcePicks {
    pub(crate) tracks: Vec<SidechainPick>,
    /// Each of `tracks`' post-fader peaks, left and right, dBFS, as of this frame.
    pub(crate) levels: Vec<[f32; 2]>,
    pub(crate) master_levels: [f32; 2],
    /// (slot id, which input, why) of every pick the routing view does not put in effect.
    pub(crate) unresolved: Vec<(u64, SlotInput, String)>,
}

/// Every track as the sidechain dropdowns see it, in track order, with the cables in effect
/// (`routing_view`) as what each one routes to.
pub(crate) fn sidechain_picks(app: &crate::SlimphonicApp) -> SourcePicks {
    let view = app.routing_view();
    let mut unresolved = Vec::new();
    let mut note = |owner, slots: Vec<Arc<effects::EffectSlot>>| {
        for (u, why) in view.unresolved_for(owner) {
            let (slot, kind) = match u.what {
                Reference::Sidechain { slot } => (slot, SlotInput::Sidechain),
                Reference::MidiSource { slot } => (slot, SlotInput::Midi),
                _ => continue,
            };
            if let Some(s) = slots.get(slot) {
                unresolved.push((s.id, kind, why));
            }
        }
    };
    for t in &app.tracks {
        note(crate::RouteTarget::Track(t.id), t.track.effects.snapshot());
    }
    if let Some(audio) = &app.audio {
        note(crate::RouteTarget::Master, audio.master_effects.snapshot());
    }
    let tracks = app
        .tracks
        .iter()
        .map(|t| SidechainPick {
            id: t.id,
            name: t.name.clone(),
            color: t.display_color(),
            kind: t.kind,
            carries_audio: t.carries_audio_for_routing(),
            // A Reference or a take track stores no cable; its computed edge counts as one.
            routes_to: view
                .routes_of(t.id)
                .iter()
                .map(|edge| edge.target)
                .chain(t.reference_edge().map(|edge| edge.target))
                .chain(t.take_feed_edge().map(|edge| edge.target))
                .collect(),
        })
        .collect();
    let levels = (app.tracks.iter())
        .map(|t| [t.track.level_l_dbfs(), t.track.level_r_dbfs()])
        .collect();
    let master_levels = app.audio.as_ref().map_or([f32::NEG_INFINITY; 2], |a| {
        [a.master_level_l_dbfs(), a.master_level_r_dbfs()]
    });
    SourcePicks {
        tracks,
        levels,
        master_levels,
        unresolved,
    }
}

/// What the sidechain dropdown shows as selected.
#[derive(Debug, PartialEq)]
pub(super) enum SidechainSelection<'a> {
    None,
    Routed(&'a SidechainPick),
    /// Selected, but no longer among `sidechain_options`.
    NotRouted(&'a SidechainPick),
}

impl std::fmt::Debug for SidechainPick {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "SidechainPick({})", self.id)
    }
}

impl PartialEq for SidechainPick {
    fn eq(&self, other: &Self) -> bool {
        self.id == other.id
    }
}

pub(super) fn sidechain_selection<'a>(
    picks: &'a [SidechainPick],
    options: &[&'a SidechainPick],
    current: Option<u64>,
) -> SidechainSelection<'a> {
    let Some(id) = current else {
        return SidechainSelection::None;
    };
    if let Some(t) = options.iter().find(|t| t.id == id) {
        return SidechainSelection::Routed(t);
    }
    // A deleted source track was already cleared on deletion.
    match picks.iter().find(|t| t.id == id) {
        Some(t) => SidechainSelection::NotRouted(t),
        None => SidechainSelection::None,
    }
}

/// `owner` and everything it feeds, directly or through buses.
fn sidechain_downstream(
    picks: &[SidechainPick],
    owner: crate::RouteTarget,
) -> Vec<crate::RouteTarget> {
    let mut downstream = vec![owner];
    let mut i = 0;
    while let Some(&target) = downstream.get(i) {
        let crate::RouteTarget::Track(id) = target else {
            i += 1;
            continue;
        };
        if let Some(t) = picks.iter().find(|t| t.id == id) {
            for &target in &t.routes_to {
                if !downstream.contains(&target) {
                    downstream.push(target);
                }
            }
        }
        i += 1;
    }
    downstream
}

/// The sources the dropdown offers an effect on `owner` (a track or Master)
/// for the input `kind`: the tracks routed into `owner` (any gain), in
/// track order, that `offers` (the sidechain: any but an Automation track,
/// which is never audio; an audio sidechain also not an Output Bus, unless it is the `current`
/// pick) and any track `owner` also feeds, directly or through
/// buses -- a routing cycle that would loop `owner`'s own output back
/// into its detector.
pub(super) fn slot_source_options(
    picks: &[SidechainPick],
    owner: crate::RouteTarget,
    kind: SlotInput,
    current: Option<u64>,
) -> Vec<&SidechainPick> {
    let downstream = sidechain_downstream(picks, owner);
    picks
        .iter()
        .filter(|t| t.routes_to.contains(&owner))
        .filter(|t| !downstream.contains(&crate::RouteTarget::Track(t.id)))
        .filter(|t| offers(kind, t.kind))
        .filter(|t| offers_audio_anew(kind, t) || current == Some(t.id))
        .collect()
}

/// The row naming the effect's own track as its note source.
const THIS_TRACK: &str = "This track";

/// The track id "This track" stands for: the owner itself, when it plays notes and the input is
/// MIDI. The pick is stored as that track's id, like any other source.
fn own_note_source(
    picks: &[SidechainPick],
    owner: crate::RouteTarget,
    kind: SlotInput,
) -> Option<u64> {
    let crate::RouteTarget::Track(id) = owner else {
        return None;
    };
    let plays = picks.iter().any(|t| t.id == id && offers(kind, t.kind));
    (kind == SlotInput::Midi && plays).then_some(id)
}

/// Whether a track of `track_kind` can be a source of `kind`: the sidechain
/// takes any audio-making track, MIDI only the kinds that play notes (Groups are
/// not offered in v1).
pub(crate) fn offers(kind: SlotInput, track_kind: crate::TrackKind) -> bool {
    match kind {
        SlotInput::Sidechain => track_kind.makes_audio(),
        SlotInput::Midi => track_kind.plays_notes(),
    }
}

/// Whether `pick` is an audio source for a sidechain: an Output Bus is not.
fn offers_audio_anew(kind: SlotInput, pick: &SidechainPick) -> bool {
    kind != SlotInput::Sidechain || pick.carries_audio
}

/// The tracks that could become a new sidechain input of `owner`: every one
/// that makes audio and is not routed in already, `owner` itself or
/// downstream of it (a route from there would loop).
pub(super) fn slot_source_new(
    picks: &[SidechainPick],
    owner: crate::RouteTarget,
    kind: SlotInput,
) -> Vec<&SidechainPick> {
    let downstream = sidechain_downstream(picks, owner);
    picks
        .iter()
        .filter(|t| !t.routes_to.contains(&owner))
        .filter(|t| !downstream.contains(&crate::RouteTarget::Track(t.id)))
        .filter(|t| offers(kind, t.kind))
        .filter(|t| offers_audio_anew(kind, t))
        // A Reference keys only Master's slots; nothing else can route it.
        .filter(|t| !t.kind.is_outside_mix() || owner == crate::RouteTarget::Master)
        .collect()
}

/// One row of the sidechain dropdown, in the order shown.
#[derive(Debug, PartialEq)]
pub(super) enum SidechainRow<'a> {
    None,
    /// The effect's own track (notes only).
    OwnTrack,
    Routed(&'a SidechainPick),
    /// The selected source that is no longer routed in; only to read.
    NotRouted(&'a SidechainPick),
    /// Shown in place of the routed sources when there are none.
    NoneYet,
    Separator,
    NewLabel,
    New(&'a SidechainPick),
}

pub(super) fn slot_source_rows<'a>(
    picks: &'a [SidechainPick],
    owner: crate::RouteTarget,
    kind: SlotInput,
    selection: &SidechainSelection<'a>,
) -> Vec<SidechainRow<'a>> {
    let mut rows = vec![SidechainRow::None];
    let has_own = own_note_source(picks, owner, kind).is_some();
    if has_own {
        rows.push(SidechainRow::OwnTrack);
    }
    let current = match selection {
        SidechainSelection::Routed(t) | SidechainSelection::NotRouted(t) => Some(t.id),
        SidechainSelection::None => None,
    };
    let options = slot_source_options(picks, owner, kind, current);
    rows.extend(options.iter().map(|&t| SidechainRow::Routed(t)));
    if let SidechainSelection::NotRouted(t) = selection {
        rows.push(SidechainRow::NotRouted(t));
    }
    if options.is_empty() && !has_own {
        rows.push(SidechainRow::NoneYet);
    }
    let new = slot_source_new(picks, owner, kind);
    if !new.is_empty() {
        rows.push(SidechainRow::Separator);
        rows.push(SidechainRow::NewLabel);
        rows.extend(new.into_iter().map(SidechainRow::New));
    }
    rows
}
