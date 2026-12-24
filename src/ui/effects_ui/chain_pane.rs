//! The MIDI and audio effects pane: the effect-chain widget, the slot look, drop index and
//! line, the slot editor request and the bottom panel.

use super::*;
use crate::app_effect_move::effect_role_of;
use crate::project::pieces::PieceName;
use crate::ui::widgets::{
    dynamics_graph, held_scope, label_knob_row_with, takes_raw_input, under_hold, DynamicsGraph,
    MenuUntilClosedExt,
};

/// Opens (or re-foregrounds) an effect slot's editor: the box's own click
/// and the name label's click both land here.
fn open_slot_editor(ui: &egui::Ui, slot: &effects::EffectSlot) {
    // The pane has no app to open through; the request is picked up once
    // per frame by `SlimphonicApp::take_slot_editor_request`.
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(SLOT_EDITOR_REQUEST), slot.id));
}

pub(super) const SLOT_EDITOR_REQUEST: &str = "slot_editor_request";

impl crate::SlimphonicApp {
    /// Opens the effect editor a MIDI and audio effects slot asked for this
    /// frame, through the one policy (`open_editor`).
    pub(crate) fn take_slot_editor_request(&mut self, ctx: &egui::Context) {
        let id = ctx.data_mut(|d| d.remove_temp::<u64>(egui::Id::new(SLOT_EDITOR_REQUEST)));
        if let Some(id) = id {
            self.open_editor(crate::editor_window::EditorWindow::Effect(id));
        }
    }
}

/// One row of an effect slot's parameter list in the MIDI and audio effects pane
/// (`right_aligned_knob`: a label beside a small knob), for `show_rows`.
pub(super) fn slot_param_row_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body)
        .max(KnobSize::S.px())
}

/// How an effect slot in the MIDI and audio effects pane colours itself, so an active effect
/// stands out from a bypassed one. Active: the header's underline and the mini curve in the
/// track's accent (the colour of its selected name pill; Master's selection accent), and so
/// are the knobs' value arcs. Bypassed: the underline as plain as the slot's border, and the curve, the knobs'
/// value arcs and every text grey.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(super) struct SlotLook {
    pub(super) underline: egui::Color32,
    pub(super) curve: egui::Color32,
    pub(super) knob_accent: egui::Color32,
    /// Overrides the slot's text colour (`None`: the pane's own).
    pub(super) text: Option<egui::Color32>,
}

pub(super) fn slot_look(
    bypassed: bool,
    accent: egui::Color32,
    visuals: &egui::Visuals,
) -> SlotLook {
    if bypassed {
        // The inactive state every panel widget shares.
        let look = crate::ui::widgets::inactive_look(visuals);
        SlotLook {
            underline: look.underline,
            curve: look.accent,
            knob_accent: look.accent,
            text: Some(look.text),
        }
    } else {
        SlotLook {
            underline: accent,
            curve: accent,
            knob_accent: accent,
            text: None,
        }
    }
}

/// The share of a slot's width, from its left edge, where a dropped effect
/// lands before it; over the rest it lands after it. Not half: adding after
/// is the default.
const DROP_BEFORE_SHARE: f32 = 0.4;

/// Where an effect dropped at `x` lands in a chain whose slots span `slots`
/// (left to right): the index it is inserted at. In a gap or the left
/// `DROP_BEFORE_SHARE` of a slot, before that slot; over the rest of a slot,
/// right after it; past the last slot (or on an empty chain), appended.
pub(crate) fn effect_drop_index(x: f32, slots: &[egui::Rangef]) -> usize {
    slots
        .iter()
        .position(|span| x < span.min + span.span() * DROP_BEFORE_SHARE)
        .unwrap_or(slots.len())
}

/// The x of the insertion line for a drop at `index` among `slots`: the
/// middle of the gap it lands in, half a `spacing` outside the chain's
/// ends, `fallback` on an empty chain.
pub(super) fn effect_drop_line_x(
    index: usize,
    slots: &[egui::Rangef],
    spacing: f32,
    fallback: f32,
) -> f32 {
    match (
        index.checked_sub(1).and_then(|i| slots.get(i)),
        slots.get(index),
    ) {
        (Some(before), Some(after)) => (before.max + after.min) / 2.0,
        (None, Some(after)) => after.min - spacing / 2.0,
        (Some(before), None) => before.max + spacing / 2.0,
        (None, None) => fallback,
    }
}

/// An effect the user chose for a chain, and where it goes: `Some(index)`
/// to insert before that position, `None` to append.
type PickedEffect = (AnyPluginInfo, Option<usize>);

/// What the user did to one chain this frame, applied by the app once the
/// pane is drawn, each as one app undo step.
#[derive(Default)]
pub(super) struct ChainEdits {
    /// The effect to add, if any, with where it goes.
    pub(super) picked: Option<PickedEffect>,
    /// A slot to remove, by `EffectSlot::id`.
    pub(super) removed: Option<u64>,
    /// A reorder drag ended with the chain in a new order: the slot ids as
    /// they were when it started. The drag reorders live, frame by frame.
    pub(super) reordered_from: Option<Vec<u64>>,
    /// A missing plugin's action from its slot menu: the slot (`EffectSlot::id`) and what.
    pub(super) missing: Option<(u64, MissingAction)>,
    /// A reorder drag left the pane: the chain is back in its starting order
    /// and this slot (id, name) is now carried to another track.
    hand_off: Option<(u64, String)>,
    /// A carried slot came back over the pane: the reorder drag resumes.
    resumed: bool,
    /// Bypass clicks made this frame, already applied: one undo step each.
    steps: Vec<EffectStep>,
}

/// Tests only: every slot box the last frame drew, left to right: the audio chain's under
/// this id, a MIDI chain's under `slot_rects_probe_id(EffectRole::Midi)`.
#[cfg(test)]
pub(super) const EFFECT_SLOT_RECTS_PROBE_ID: &str = "effect_slot_rects_probe";

#[cfg(test)]
pub(crate) fn slot_rects_probe_id(role: effects::EffectRole) -> egui::Id {
    match role {
        effects::EffectRole::Audio => egui::Id::new(EFFECT_SLOT_RECTS_PROBE_ID),
        effects::EffectRole::Midi => egui::Id::new(EFFECT_SLOT_RECTS_PROBE_ID).with("midi"),
    }
}

/// Tests only: the pane's MIDI group, its separator and the audio group, as laid out.
#[cfg(test)]
pub(crate) const EFFECT_BLOCKS_PROBE_ID: &str = "effect_blocks_probe";

/// The width of a chain of `slots` boxes drawn by `draw_chain_group`: where the separator
/// after a MIDI group stands. An empty chain has none.
fn chain_row_width(ui: &egui::Ui, slots: &[Arc<effects::EffectSlot>]) -> f32 {
    let style = ui.style();
    let widths: f32 = slots.iter().map(|slot| slot_outer_width(style, slot)).sum();
    widths + style.spacing.item_spacing.x * slots.len().saturating_sub(1) as f32
}

/// The group frame's margin and stroke around the generic box's inner size.
pub(super) fn slot_frame_margin(style: &egui::Style) -> egui::Vec2 {
    egui::Frame::group(style).total_margin().sum()
}

/// A slot's outer size: the generic box's, which a face keeps; the EQ's face is two boxes and
/// the gap between.
fn slot_outer_width(style: &egui::Style, slot: &effects::EffectSlot) -> f32 {
    let box_width = EFFECT_SLOT_WIDTH + slot_frame_margin(style).x;
    match slot_face(slot) {
        Some(effects::BundledEffectKind::ParametricEq) => {
            2.0 * box_width + style.spacing.item_spacing.x
        }
        _ => box_width,
    }
}

#[cfg(test)]
thread_local! {
    /// Tests only: draw every slot as the generic box, the path a face replaces.
    pub(super) static GENERIC_SLOTS_ONLY: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// The bundled effect whose embedded face the slot draws, if any: a missing or failed slot
/// keeps the generic body.
fn slot_face(slot: &effects::EffectSlot) -> Option<effects::BundledEffectKind> {
    use effects::BundledEffectKind as K;
    #[cfg(test)]
    if GENERIC_SLOTS_ONLY.get() {
        return None;
    }
    let kind = slot.source.bundled_kind()?;
    (slot.missing.is_none()
        && slot.failure().is_none()
        && matches!(
            kind,
            K::Compressor
                | K::ParametricEq
                | K::StereoImager
                | K::Wummsgeber
                | K::Flanger
                | K::Phaser
                | K::Limiter
                | K::Gate
                | K::TransientShaper
        ))
    .then_some(kind)
}

/// What a face adds under the heading's rule before its square (the rule's own 3 px gap, then
/// these, make 6), and the gap it leaves under the square: equal above and below.
const FACE_TOP_EXTRA: f32 = 3.0;
const FACE_GAP: f32 = 6.0;

/// A face's body: `square` draws the graph (given its side, the body's height less the two
/// gaps), then a column of knobs level with its top, each a
/// three-letter label and a `KnobSize::S` knob at the standard rows' height; a pan, or a parameter
/// `centred` names, draws from the centre. `knobs` are (parameter, label, format); a parameter
/// `controls` lacks is left out.
pub(crate) fn face_with_knobs<'a>(
    ui: &mut egui::Ui,
    salt: usize,
    controls: &[effects::EffectControl],
    square: impl FnOnce(&mut egui::Ui, egui::Vec2),
    knobs: impl IntoIterator<Item = (&'a str, &'a str, KnobFormat)>,
    centred: impl Fn(&str) -> bool,
) {
    ui.add_space(FACE_TOP_EXTRA);
    ui.horizontal_top(|ui| {
        let side = egui::Vec2::splat(ui.available_height() - FACE_GAP);
        square(ui, side);
        ui.vertical(|ui| {
            let (width, row_height) = (ui.available_width(), slot_param_row_height(ui));
            ui.spacing_mut().item_spacing.y = EFFECT_SLOT_ROW_GAP;
            for (name, label, format) in knobs {
                let Some(control) = effects::find_control(controls, name) else {
                    continue;
                };
                let (rect, _) =
                    ui.allocate_exact_size(egui::vec2(width, row_height), egui::Sense::hover());
                let layout = egui::Layout::left_to_right(egui::Align::Center);
                let mut row = ui.new_child(egui::UiBuilder::new().max_rect(rect).layout(layout));
                let (drawn, _) = label_knob_row_with(
                    &mut row,
                    label,
                    (salt, "face", name),
                    control,
                    KnobSize::S,
                    format,
                    width,
                    matches!(format, KnobFormat::Pan { .. }) || centred(name),
                );
                ui.interact(
                    drawn.label,
                    egui::Id::new((salt, "face_label", label)),
                    egui::Sense::hover(),
                )
                .on_hover_text(&*control.name());
            }
        });
    });
}

/// A dynamics effect's face: its transfer curve (handles and level dot) from `graph` at the
/// square's side, and `knobs`. Known: the 14 px grab radius is absolute, so the handles crowd
/// near the top (the Compressor above about -12 dB, the Limiter always).
pub(crate) fn dynamics_face<'a>(
    ui: &mut egui::Ui,
    slot: &'a Arc<effects::EffectSlot>,
    graph: impl FnOnce(&'a [effects::EffectControl], egui::Vec2) -> Option<DynamicsGraph<'a>>,
    knobs: &[(&str, &str, KnobFormat)],
) {
    let salt = Arc::as_ptr(slot) as usize;
    let square = |ui: &mut egui::Ui, side| {
        if let Some(graph) = graph(&slot.controls, side) {
            dynamics_graph(ui, slot, salt, &graph);
        }
    };
    face_with_knobs(
        ui,
        salt,
        &slot.controls,
        square,
        knobs.iter().copied(),
        |_| false,
    );
}

/// `ui.horizontal` drawn 1 px higher that takes the room of the unraised row, so the rule
/// under the heading and everything below stay where they are.
fn raised_row(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui)) {
    let size = egui::vec2(ui.available_width(), ui.spacing().interact_size.y);
    let rect = egui::Rect::from_min_size(ui.cursor().min, size);
    let layout = egui::Layout::left_to_right(egui::Align::Center);
    let mut row = ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect.translate(egui::vec2(0.0, -1.0)))
            .layout(layout),
    );
    add(&mut row);
    ui.allocate_exact_size(row.min_rect().size(), egui::Sense::hover());
}

/// The header's right end: Bypass with its undo step and the promoted knob (`draw_header_controls`).
fn draw_slot_header_controls(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    steps: &mut Vec<EffectStep>,
) {
    let _header = draw_header_controls(ui, slot, None);
    if let Some(was) = _header.bypass_was {
        steps.push(EffectStep::Bypass(slot.id, was));
    }
    #[cfg(test)]
    ui.ctx()
        .data_mut(|d| d.insert_temp(egui::Id::new(EFFECT_SLOT_BYPASS_PROBE_ID), _header.bypass));
    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            egui::Id::new(EFFECT_SLOT_HEADER_KNOB_PROBE_ID),
            _header.knob,
        )
    });
}

/// Where the test reads which slot's context menu showed this pass.
#[cfg(test)]
pub(crate) const EFFECT_SLOT_MENU_PROBE_ID: &str = "effect_slot_menu_probe";
/// Tests only: the Bypass switch of the last slot header drawn, and the chain's power switch.
#[cfg(test)]
pub(crate) const EFFECT_SLOT_BYPASS_PROBE_ID: &str = "effect_slot_bypass_probe";
#[cfg(test)]
pub(crate) const CHAIN_POWER_PROBE_ID: &str = "chain_power_probe";
/// Where the test reads the last drawn slot's header knob.
#[cfg(test)]
pub(crate) const EFFECT_SLOT_HEADER_KNOB_PROBE_ID: &str = "effect_slot_header_knob_probe";

/// The slot box's own response, read as right-clicked when this pass's
/// right-click landed anywhere in `slot_rect` and no knob took it: the
/// header label, curve strip, a row's label and the param list's scroll area
/// sit on top of the box and would otherwise keep it from the menu.
fn slot_menu_target(
    ui: &egui::Ui,
    box_response: &egui::Response,
    slot_rect: egui::Rect,
    machine_local_menu: bool,
) -> egui::Response {
    let mut target = box_response.clone();
    // Under a hold the cover takes the click, but a missing or failed slot still opens its
    // machine-local menu.
    let right_click_inside = (takes_raw_input(ui) || (under_hold() && machine_local_menu))
        && ui.input(|i| {
            i.pointer.button_clicked(egui::PointerButton::Secondary)
                && i.pointer
                    .interact_pos()
                    .is_some_and(|p| slot_rect.contains(p))
        });
    if right_click_inside && !knob_took_right_click(ui.ctx()) {
        // `context_menu` reads exactly these two (with the raw click).
        target
            .flags
            .insert(egui::response::Flags::CLICKED | egui::response::Flags::HOVERED);
    }
    target
}

/// One chain of a track's pane row.
pub(super) struct ChainGroup<'a> {
    pub(super) chain: &'a effects::EffectChain,
    // A slot of this chain carried by a reorder drag that left the pane (`EffectSlot::id`).
    pub(super) in_hand: Option<u64>,
}

/// What a pane row returns: each group's edits and, per group, the zone where a drag let go
/// belongs to its chain (one group: the whole pane; two: each side of the separator).
pub(super) struct ChainRowOutcome {
    pub(super) edits: Vec<ChainEdits>,
    pub(super) zones: Vec<egui::Rect>,
}

/// A single chain in the rest of `ui`: `draw_effect_row` with one group.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_effect_chain_ui(
    ui: &mut egui::Ui,
    chain: &effects::EffectChain,
    selected_slot: &mut Option<u64>,
    accent: egui::Color32,
    pane_rect: egui::Rect,
    in_hand: Option<u64>,
    pointer_pos: Option<egui::Pos2>,
    pointer_released: bool,
    plugins: &RowPlugins,
    catalog: Option<&Catalog>,
) -> ChainEdits {
    let group = ChainGroup { chain, in_hand };
    let mut row = draw_effect_row(
        ui,
        &[group],
        selected_slot,
        accent,
        plugins,
        pane_rect,
        pointer_pos,
        pointer_released,
        catalog,
    );
    row.edits.remove(0)
}

/// Draws a track's chains as one row in the rest of `ui`, inside one horizontal `ScrollArea`:
/// the groups left to right (a MIDI chain first, when there is one), a separator in the gap
/// between two groups, each group's slot boxes (`draw_chain_group`), then the one Add button
/// (`draw_add_button`) at the row's end. A reorder stays a reorder in its own group's zone; a
/// Browser plugin let go anywhere on the row lands in the group of its kind.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_effect_row(
    ui: &mut egui::Ui,
    groups: &[ChainGroup],
    selected_slot: &mut Option<u64>,
    accent: egui::Color32,
    plugins: &RowPlugins,
    // The pane: past it a reorder drag turns into a carried effect.
    pane_rect: egui::Rect,
    pointer_pos: Option<egui::Pos2>,
    pointer_released: bool,
    catalog: Option<&Catalog>,
) -> ChainRowOutcome {
    // The row's scroll state belongs to the last group: the audio chain, as when it stood alone.
    let chain = groups.last().expect("a row has a group").chain;
    let row_rect = ui.available_rect_before_wrap();
    let mut outcome = ChainRowOutcome {
        edits: Vec::new(),
        zones: Vec::new(),
    };

    // Middle-drag panning, as on the timeline -- but written straight
    // into this ScrollArea's own persisted offset (by id, below) rather
    // than through `Ui::scroll_with_delta`. That method queues onto
    // `PassState::scroll_delta`, a *single value shared by every
    // `ScrollArea` in the whole frame* (confirmed by reading egui's own
    // `scroll_area.rs`: `Prepared::end` unconditionally `take()`s it,
    // "to avoid them leaking to other scroll areas" -- which only holds
    // if exactly one `ScrollArea` ever reads it per frame). Each effect
    // slot below has its own *inner* vertical `ScrollArea` for its
    // parameter list, and every one of those finishes (and drains the
    // shared value) before this outer horizontal row's own `end()` ever
    // runs, since they're nested inside its content closure -- so the
    // first slot's own param list silently ate the pan delta every
    // time, before the row itself saw any of it (reported live: a
    // middle-drag over a slot scrolled its params vertically instead --
    // egui's own built-in drag-to-scroll on that inner area, not
    // anything this file draws -- and the row never panned at all,
    // hovering a slot or the empty space between slots alike).
    let scroll_id_salt = (
        "effect_chain_scroll",
        chain as *const effects::EffectChain as usize,
    );
    let pan_delta_x = crate::ui::middle_drag(ui.ctx(), row_rect).map_or(0.0, |d| d.x);

    let mut scroll_area = egui::ScrollArea::horizontal()
        .id_salt(scroll_id_salt)
        // Only once the row overflows; a few effects that fit show no bar.
        .scroll_bar_visibility(egui::scroll_area::ScrollBarVisibility::VisibleWhenNeeded);
    if pan_delta_x != 0.0 {
        // `ScrollArea::id_salt` hashes its salt into an `Id` before
        // `make_persistent_id`, so the same two steps find its state; the raw
        // tuple finds nothing and the pan restarted from 0 every frame.
        let scroll_id = ui.make_persistent_id(egui::Id::new(scroll_id_salt));
        let current_offset = egui::scroll_area::State::load(ui.ctx(), scroll_id)
            .map(|s| s.offset.x)
            .unwrap_or(0.0);
        scroll_area = scroll_area.horizontal_scroll_offset(current_offset - pan_delta_x);
    }
    scroll_area.show(ui, |ui| {
        ui.horizontal(|ui| {
            let spacing = ui.spacing().item_spacing.x;
            let origin = ui.cursor().min.x;
            // Where the separator stands: in the gap after the first group's boxes, which
            // are as wide as `chain_row_width` says.
            let split = (groups.len() > 1).then(|| {
                let first = groups[0].chain;
                let width = chain_row_width(ui, &first.snapshot());
                ui.painter()
                    .round_to_pixel_center(origin + width + spacing / 2.0)
            });
            for (i, group) in groups.iter().enumerate() {
                let side = |rect: egui::Rect| match split {
                    Some(x) if i == 0 => egui::Rect::from_x_y_ranges(
                        rect.left()..=x.min(rect.right()),
                        rect.y_range(),
                    ),
                    Some(x) => egui::Rect::from_x_y_ranges(
                        x.max(rect.left())..=rect.right(),
                        rect.y_range(),
                    ),
                    None => rect,
                };
                let (zone, drop_zone) = (side(pane_rect), side(row_rect));
                outcome.zones.push(zone);
                let dragging = plugins
                    .dragging
                    .filter(|p| plugins.role_of(p) == Some(group.chain.role()));
                outcome.edits.push(draw_chain_group(
                    ui,
                    group,
                    selected_slot,
                    accent,
                    (zone, drop_zone, row_rect),
                    dragging,
                    pointer_pos,
                    pointer_released,
                    catalog,
                    plugins,
                ));
                if i == 0 && split.is_some() && group.chain.snapshot().is_empty() {
                    // An empty MIDI block draws nothing: keep the gap the separator stands in.
                    ui.add_space(ui.spacing().item_spacing.x);
                }
            }
            // A chain with room left takes what the one Add button offers.
            let room = |role| {
                groups.iter().any(|g| {
                    g.chain.role() == role && g.chain.snapshot().len() < effects::MAX_CHAIN_LEN
                })
            };
            let (midi_room, audio_room) = (
                room(effects::EffectRole::Midi),
                room(effects::EffectRole::Audio),
            );
            if midi_room || audio_room {
                if let Some(picked) = draw_add_button(ui, plugins, midi_room, audio_room) {
                    let target = plugins.role_of(&picked);
                    if let Some(i) = groups.iter().position(|g| Some(g.chain.role()) == target) {
                        outcome.edits[i].picked = Some((picked, None));
                    }
                }
            }
            if let Some(x) = split {
                ui.painter().vline(
                    x,
                    row_rect.y_range(),
                    egui::Stroke::new(
                        theme::BORDER_WIDTH,
                        ui.visuals().widgets.noninteractive.bg_stroke.color,
                    ),
                );
                #[cfg(test)]
                {
                    let width = |g: &ChainGroup| chain_row_width(ui, &g.chain.snapshot());
                    let size = |w: f32| egui::vec2(w, row_rect.height());
                    let midi = egui::Rect::from_min_size(
                        egui::pos2(origin, row_rect.top()),
                        size(width(&groups[0])),
                    );
                    let audio = egui::Rect::from_min_size(
                        egui::pos2(midi.right() + spacing, row_rect.top()),
                        size(width(&groups[1])),
                    );
                    let line = egui::Rect::from_x_y_ranges(x..=x, row_rect.y_range());
                    ui.ctx().data_mut(|d| {
                        d.insert_temp(egui::Id::new(EFFECT_BLOCKS_PROBE_ID), [midi, line, audio])
                    });
                }
            }
        });
    });
    outcome
}

/// One chain's slot boxes, drawn left to right in `ui` (a horizontal layout), and a drop
/// target for `dragging_effect`, a Browser plugin of this chain's kind. Bypass and open act on
/// the shared `Arc<EffectSlot>`s directly; an add, a removal and the end of a reorder drag are
/// returned (`ChainEdits`) for the app to apply as undo steps. The effect to add goes before
/// `Some(index)` for a drop (`effect_drop_index`). `zones` are, in order: where a reorder drag
/// stays one, this block's own rect, and the whole row, where the drop is taken: over the block
/// it lands at the pointer, elsewhere on the row at the block's end (the line shows there).
#[allow(clippy::too_many_arguments)]
fn draw_chain_group(
    ui: &mut egui::Ui,
    group: &ChainGroup,
    selected_slot: &mut Option<u64>,
    accent: egui::Color32,
    (pane_rect, block_rect, row_rect): (egui::Rect, egui::Rect, egui::Rect),
    dragging_effect: Option<&AnyPluginInfo>,
    pointer_pos: Option<egui::Pos2>,
    pointer_released: bool,
    catalog: Option<&Catalog>,
    plugins: &RowPlugins,
) -> ChainEdits {
    let ChainGroup { chain, in_hand } = *group;
    let sample_rate = plugins.sample_rate;
    let mut result = None;
    // Each slot box's horizontal span as drawn, for placing a drop.
    let mut slot_spans: Vec<egui::Rangef> = Vec::new();
    // Their common vertical span (every slot box is the same height).
    let mut slot_rows: Option<egui::Rangef> = None;
    let mut steps: Vec<EffectStep> = Vec::new();
    let mut removed_slot = None;
    let mut missing_action: Option<(u64, MissingAction)> = None;
    let mut reordered_from = None;
    // Counted from the snapshot drawn below, so the "+" square always
    // matches what the row shows.
    let mut slot_count: usize;
    // Drag-to-reorder state in `ui.memory()`, keyed per chain: a purely
    // local gesture that never crosses app boundaries.
    let reorder_drag_id = ui.id().with((
        "effect_reorder_drag",
        chain as *const effects::EffectChain as usize,
    ));
    let mut dragging_slot: Option<usize> = ui
        .memory(|m| m.data.get_temp::<Option<usize>>(reorder_drag_id))
        .flatten();
    // A release this chain was not drawn for, or a chain since made shorter, ends the drag.
    let held = pointer_released || ui.input(|i| i.pointer.any_down());
    if dragging_slot.is_some_and(|from| !held || from >= chain.snapshot().len()) {
        ui.memory_mut(|m| m.data.insert_temp(reorder_drag_id, None::<usize>));
        dragging_slot = None;
    }
    // The chain's order when the reorder drag started, for its undo step.
    let reorder_start_id = reorder_drag_id.with("start_order");
    let mut resumed = false;
    let mut hand_off: Option<(u64, String)> = None;
    if let (Some(slot_id), Some(pos)) = (in_hand, pointer_pos) {
        if pane_rect.contains(pos) {
            if let Some(idx) = chain.snapshot().iter().position(|s| s.id == slot_id) {
                ui.memory_mut(|m| m.data.insert_temp(reorder_drag_id, Some(idx)));
                dragging_slot = Some(idx);
                resumed = true;
            }
        }
    }
    let mut reorder: Option<(usize, usize)> = None;
    let mut remove_idx: Option<usize> = None;
    {
        // The GUI mirror: drawing never touches the audio thread's lock.
        let slots: Vec<Arc<effects::EffectSlot>> = chain.snapshot();
        slot_count = slots.len();
        for (i, slot) in slots.iter().enumerate() {
            let bypassed = slot.is_bypassed();
            let slot_size = egui::vec2(slot_outer_width(ui.style(), slot), EFFECT_SLOT_HEIGHT)
                + slot_frame_margin(ui.style()).y * egui::Vec2::Y;
            let slot_rect = egui::Rect::from_min_size(ui.cursor().min, slot_size);
            // The whole box is the drag source and right-click target,
            // registered before its content so the smaller click widgets on
            // top still win their clicks (egui's hit-test resolves this).
            let drag_id = ui.id().with((
                "effect_slot_drag",
                chain as *const effects::EffectChain as usize,
                slot.id,
            ));
            let drag_response = ui.interact(slot_rect, drag_id, egui::Sense::click_and_drag());
            // The cursor only changes once a drag is really under
            // way; a grab hand on mere hover read as "can't click".
            // Primary button specifically -- `Response::dragged()`
            // fires for *any* button by default (per its own doc
            // comment: "to find out which button(s), use
            // dragged_by"), so a middle-mouse pan gesture over
            // this slot picked up and reordered it instead of
            // panning the row (reported live).
            if in_hand.is_none() && drag_response.dragged_by(egui::PointerButton::Primary) {
                ui.ctx().set_cursor_icon(egui::CursorIcon::Grabbing);
            }
            // Same select-then-open shape as a track's own name
            // button (plans/done/20260923.
            // SelectThenOpenPattern.md): a click selects; a
            // click on an already-selected slot opens it; a
            // double-click opens it directly either way.
            let click = list_click(ui, egui::Id::new(("effect_slot", slot.id)), &drag_response);
            match select_or_open(click, *selected_slot == Some(slot.id)) {
                SelectOpen::Open => {
                    *selected_slot = Some(slot.id);
                    open_slot_editor(ui, slot);
                }
                SelectOpen::Select => *selected_slot = Some(slot.id),
                SelectOpen::None => {}
            }
            if drag_response.drag_started_by(egui::PointerButton::Primary) {
                let order: Vec<u64> = slots.iter().map(|s| s.id).collect();
                ui.memory_mut(|m| {
                    m.data.insert_temp(reorder_drag_id, Some(i));
                    m.data.insert_temp(reorder_start_id, order);
                });
            }

            // Selection is just this frame's own border color
            // changing to the owning track's accent (the same
            // bright accent its name button uses) -- no
            // separate pane/shade drawn behind or around it,
            // per the earlier fix's own regression (a second,
            // larger accent-colored outline drawn outside this
            // frame's already-visible default border read as
            // "another pane behind it," not one changed
            // border).
            let failure = slot.failure();
            // Why the plugin is not running, which the name's hover says.
            let trouble = match (&slot.missing, failure) {
                (Some(missing), _) => Some(format!(
                    "{} is missing: {}",
                    slot.display_name,
                    missing.reason.describe()
                )),
                (None, Some(failure)) => Some(format!(
                    "{} {}; it plays dry until restarted",
                    slot.display_name,
                    failure.describe()
                )),
                (None, None) => None,
            };
            let border = if *selected_slot == Some(slot.id) {
                egui::Stroke::new(theme::BORDER_WIDTH, accent)
            } else {
                ui.visuals().widgets.noninteractive.bg_stroke
            };
            let slot_drawn = egui::Frame::group(ui.style())
                .stroke(border)
                .fill(if bypassed {
                    ui.visuals().faint_bg_color
                } else {
                    ui.visuals().extreme_bg_color
                })
                .show(ui, |ui| {
                    ui.set_width(
                        slot_outer_width(ui.style(), slot) - slot_frame_margin(ui.style()).x,
                    );
                    ui.set_height(EFFECT_SLOT_HEIGHT);
                    let look = slot_look(bypassed, accent, ui.visuals());
                    // The knobs' value arcs read `selection.bg_fill`.
                    ui.visuals_mut().selection.bg_fill = look.knob_accent;
                    // The warning colour all through, so a missing or crashed slot
                    // reads at a glance.
                    ui.visuals_mut().override_text_color = match trouble {
                        Some(_) => Some(ui.visuals().warn_fg_color),
                        None => look.text,
                    };
                    ui.vertical(|ui| {
                        // The header sits flush: no spacing around the row and the rule.
                        let body_spacing = ui.spacing().item_spacing.y;
                        ui.spacing_mut().item_spacing.y = 0.0;
                        raised_row(ui, |ui| {
                            let (shown_name, name_hover) = match trouble.clone() {
                                Some(why) => (
                                    format!(
                                        "{} {}",
                                        icons::WARNING,
                                        truncate_label(&slot.display_name, 14)
                                    ),
                                    why,
                                ),
                                None => (
                                    truncate_label(&slot.display_name, 16),
                                    texts::fill(
                                        "effects.slot_name",
                                        &[("name", &slot.display_name)],
                                    ),
                                ),
                            };
                            let label = ui
                                .add(egui::Label::new(shown_name).sense(egui::Sense::click()))
                                .on_hover_text(name_hover);
                            let click =
                                list_click(ui, egui::Id::new(("effect_slot", slot.id)), &label);
                            match select_or_open(click, *selected_slot == Some(slot.id)) {
                                SelectOpen::Open => {
                                    *selected_slot = Some(slot.id);
                                    open_slot_editor(ui, slot);
                                }
                                SelectOpen::Select => *selected_slot = Some(slot.id),
                                SelectOpen::None => {}
                            }
                            // Mix/Output knob top-right with Bypass left of it.
                            ui.with_layout(
                                egui::Layout::right_to_left(egui::Align::Center),
                                |ui| draw_slot_header_controls(ui, slot, &mut steps),
                            );
                        });
                        ui.scope(|ui| {
                            ui.visuals_mut().widgets.noninteractive.bg_stroke.color =
                                look.underline;
                            ui.separator();
                        });
                        ui.spacing_mut().item_spacing.y = body_spacing;
                        if let Some(missing) = &slot.missing {
                            missing_slot_body(ui, missing);
                            return;
                        }
                        if let Some(failure) = failure {
                            if let Some(action) = failed_notice(ui, &slot.display_name, failure) {
                                missing_action = Some((slot.id, action));
                            }
                            return;
                        }
                        // A face is the body: the drawing and its knobs, in place of the
                        // curve strip and the rows.
                        if let Some(kind) = slot_face(slot) {
                            let size = egui::vec2(
                                ui.available_width(),
                                EFFECT_SLOT_HEIGHT - EFFECT_SLOT_HEADER_HEIGHT,
                            );
                            let body = egui::Rect::from_min_size(ui.cursor().min, size);
                            let mut face = ui.new_child(egui::UiBuilder::new().max_rect(body));
                            face.push_id(slot.id, |ui| match kind {
                                effects::BundledEffectKind::Compressor => {
                                    crate::ui::compressor_ui::draw_face(ui, slot)
                                }
                                effects::BundledEffectKind::StereoImager => {
                                    crate::ui::stereo_imager_ui::draw_face(ui, slot, sample_rate)
                                }
                                effects::BundledEffectKind::Wummsgeber => {
                                    crate::ui::wummsgeber_ui::draw_face(ui, slot, plugins.grid)
                                }
                                effects::BundledEffectKind::Flanger => {
                                    crate::ui::flanger_ui::draw_face(ui, slot)
                                }
                                effects::BundledEffectKind::Phaser => {
                                    crate::ui::phaser_ui::draw_face(ui, slot)
                                }
                                effects::BundledEffectKind::Limiter => {
                                    crate::ui::limiter_ui::draw_face(ui, slot)
                                }
                                effects::BundledEffectKind::Gate => {
                                    crate::ui::gate_ui::draw_face(ui, slot)
                                }
                                effects::BundledEffectKind::TransientShaper => {
                                    crate::ui::transient_shaper_ui::draw_face(ui, slot)
                                }
                                _ => crate::ui::parametric_eq_ui::draw_face(ui, slot, sample_rate),
                            });
                            return;
                        }
                        let curve_height = effect_slot_curve_strip(ui, slot, look.curve);
                        draw_plugin_error(ui, &slot.readouts);
                        // The generic parameter list, scrolling rather than
                        // growing the box. Plain `ScrollArea`: a left-gutter
                        // variant wrapped this in a `horizontal`, which
                        // unbounded the rows' width and spread every label
                        // and knob across the pane. The bar is hidden (wheel
                        // and drag still scroll): shown, it covered the
                        // right-aligned knobs. A hovered knob claims the
                        // wheel itself (`knob_at_rect`).
                        let param_rows = slot.controls.len()
                            - usize::from(
                                control_layout(ui.ctx(), &slot.controls).promoted.is_some(),
                            );
                        // Each drawn row is exactly the height `show_rows` is given.
                        let row_height = slot_param_row_height(ui);
                        ui.spacing_mut().item_spacing.y = EFFECT_SLOT_ROW_GAP;
                        ui.spacing_mut().interact_size.y = row_height;
                        egui::ScrollArea::vertical()
                            .scroll_bar_visibility(
                                egui::scroll_area::ScrollBarVisibility::AlwaysHidden,
                            )
                            .id_salt((
                                "effect_slot_params",
                                chain as *const effects::EffectChain as usize,
                                slot.id,
                            ))
                            .max_height(
                                (EFFECT_SLOT_HEIGHT - EFFECT_SLOT_HEADER_HEIGHT - curve_height)
                                    .max(0.0),
                            )
                            .show_rows(ui, row_height, param_rows, |ui, rows| {
                                // Only the rows in view are laid out: a
                                // plugin with thousands of parameters (Fire:
                                // 4634) cost ~12 ms a frame in release, far
                                // more in a debug build, when every one was.
                                // Each knob in its panel's format: a knob
                                // declares its taper as it draws, and the
                                // editor window may draw the same control
                                // this frame (`declare_knob_taper`).
                                let formats = effect_knob_formats(
                                    ui.ctx(),
                                    slot.source.plugin_id(),
                                    &slot.controls,
                                );
                                let promoted = control_layout(ui.ctx(), &slot.controls).promoted;
                                for row in rows {
                                    // The promoted control has no row of its own.
                                    let p = row + usize::from(promoted.is_some_and(|h| row >= h));
                                    let (control, format) = (&slot.controls[p], formats[p]);
                                    right_aligned_knob(
                                        ui,
                                        &control.name(),
                                        (chain as *const effects::EffectChain as usize, slot.id, p),
                                        control,
                                        KnobSize::S,
                                        format.unwrap_or(KnobFormat::Raw {
                                            decimals: 2,
                                            suffix: "",
                                        }),
                                    );
                                }
                            });
                    });
                })
                .response
                .rect;
            // The menu answers a right-click anywhere on the box (header,
            // curve, a row's label, empty space), after the content so
            // a knob that took it for its value box keeps it.
            let machine_local_menu = slot.missing.is_some() || slot.failure().is_some();
            let menu_target = slot_menu_target(ui, &drag_response, slot_drawn, machine_local_menu);
            menu_target.context_menu_until_closed(|ui| {
                #[cfg(test)]
                ui.ctx()
                    .data_mut(|d| d.insert_temp(egui::Id::new(EFFECT_SLOT_MENU_PROBE_ID), slot.id));
                // Under another installation's hold the menu is the machine-local actions only.
                let held = under_hold();
                if let Some(missing) = &slot.missing {
                    let install = catalog
                        .and_then(|c| {
                            super::super::plugin_facts::installable_id_of(c, &missing.source)
                        })
                        .is_some();
                    if let Some(action) = missing_menu_items(ui, missing, install, held) {
                        missing_action = Some((slot.id, action));
                        ui.close();
                    }
                    ui.separator();
                } else if held {
                    if let Some(action) = restart_menu_item(ui) {
                        missing_action = Some((slot.id, action));
                        ui.close();
                    }
                }
                // Right-click for destructive actions, as elsewhere.
                // not a pill: menu entry
                if !held && ui.button("Remove").clicked() {
                    remove_idx = Some(i);
                    ui.close();
                }
            });
            slot_spans.push(slot_drawn.x_range());
            slot_rows.get_or_insert(slot_drawn.y_range());
            if let Some(from) = dragging_slot {
                if from != i {
                    if let Some(pos) = pointer_pos {
                        if slot_drawn.contains(pos) {
                            // Live reflow the instant the drag crosses
                            // another slot, as with track reordering.
                            reorder = Some((from, i));
                        }
                    }
                }
            }
        }
        // Out of the pane the reorder becomes a carried effect: the chain goes
        // back to its order before the drag.
        if let (Some(from), Some(pos)) = (dragging_slot, pointer_pos) {
            if !pointer_released && !pane_rect.contains(pos) {
                if let Some(carried) = slots.get(from) {
                    hand_off = Some((carried.id, carried.display_name.clone()));
                }
                let start = ui.memory_mut(|m| {
                    m.data.insert_temp(reorder_drag_id, None::<usize>);
                    m.data.get_temp::<Vec<u64>>(reorder_start_id)
                });
                if let Some(start) = start {
                    chain.edit(|slots| {
                        slots.sort_by_key(|s| {
                            start
                                .iter()
                                .position(|id| *id == s.id)
                                .unwrap_or(usize::MAX)
                        })
                    });
                }
                dragging_slot = None;
                reorder = None;
            }
        }
        // A "holding" ghost label follows the cursor while reordering
        // (local, since there's no `&mut self` for the app-global ghost).
        if let Some(from) = dragging_slot {
            if let Some(pos) = pointer_pos {
                if let Some(dragged_name) = slots.get(from).map(|s| s.display_name.clone()) {
                    egui::Area::new(ui.id().with((
                        "effect_drag_ghost",
                        chain as *const effects::EffectChain as usize,
                    )))
                    .fixed_pos(pos + egui::vec2(12.0, 12.0))
                    .order(egui::Order::Tooltip)
                    .interactable(false)
                    .show(ui.ctx(), |ui| {
                        egui::Frame::popup(&ui.ctx().global_style()).show(ui, |ui| {
                            crate::ui::widgets::icon_label(
                                ui,
                                crate::ui::icons::PaintedIcon::Plug,
                                &dragged_name,
                                egui::Sense::hover(),
                            );
                        });
                    });
                }
            }
        }
    }
    if let Some((from, to)) = reorder {
        chain.edit(|slots| {
            let moved = slots.remove(from);
            slots.insert(to, moved);
        });
        // Track the dragged effect from its new spot.
        if !pointer_released {
            ui.memory_mut(|m| m.data.insert_temp(reorder_drag_id, Some(to)));
        }
    }
    if pointer_released && dragging_slot.is_some() {
        let start = ui.memory_mut(|m| {
            m.data.insert_temp(reorder_drag_id, None::<usize>);
            m.data.get_temp::<Vec<u64>>(reorder_start_id)
        });
        let now: Vec<u64> = chain.snapshot().iter().map(|s| s.id).collect();
        reordered_from = start.filter(|start| *start != now);
    }
    if let Some(idx) = remove_idx {
        // The app removes it after this pass (an undo step); its
        // box was drawn this one last time and takes no drop.
        removed_slot = chain.snapshot().get(idx).map(|slot| slot.id);
        slot_count = slot_count.saturating_sub(1);
    }

    #[cfg(test)]
    ui.ctx().data_mut(|d| {
        d.insert_temp(
            slot_rects_probe_id(chain.role()),
            slot_spans
                .iter()
                .map(|x| {
                    egui::Rect::from_x_y_ranges(*x, slot_rows.unwrap_or(egui::Rangef::NOTHING))
                })
                .collect::<Vec<_>>(),
        )
    });
    // A slot removed this frame leaves its span behind: no drop then.
    let can_add_drop = slot_count < effects::MAX_CHAIN_LEN && slot_spans.len() == slot_count;
    if can_add_drop {
        if let Some(dragged) = dragging_effect {
            if let Some(pos) = pointer_pos {
                if row_rect.contains(pos) {
                    // A vertical line in the gap where the effect will land.
                    let index = if block_rect.contains(pos) {
                        effect_drop_index(pos.x, &slot_spans)
                    } else {
                        slot_spans.len()
                    };
                    let x = effect_drop_line_x(
                        index,
                        &slot_spans,
                        ui.spacing().item_spacing.x,
                        row_rect.left() + 2.0,
                    );
                    let rows = slot_rows.unwrap_or(egui::Rangef::new(
                        row_rect.top(),
                        row_rect.top() + EFFECT_SLOT_HEIGHT,
                    ));
                    ui.painter().with_clip_rect(row_rect).vline(
                        x,
                        rows,
                        egui::Stroke::new(
                            theme::BORDER_WIDTH,
                            theme::palette().drag_drop_highlight,
                        ),
                    );
                    if pointer_released {
                        result = Some((dragged.clone(), Some(index)));
                    }
                }
            }
        }
    }
    ChainEdits {
        picked: result,
        removed: removed_slot,
        reordered_from,
        missing: missing_action,
        hand_off,
        resumed,
        steps,
    }
}

impl SlimphonicApp {
    /// The MIDI and audio effects pane: the selected track's (or Master's)
    /// chain plus a read-only routing summary.
    pub(crate) fn draw_bottom_panel(&mut self, ui: &mut egui::Ui) {
        self.draw_bottom_panel_inner(ui);
    }
}

/// The MIDI and audio effects header's height, shared by its tint rect and
/// `effects_pane_height`.
const EFFECTS_PANE_HEADER_HEIGHT: f32 = 4.0 + 18.0 + 14.0;
/// Room for the row's horizontal scrollbar, which floats over the row's
/// bottom edge once it overflows.
const HORIZONTAL_SCROLLBAR_ROOM: f32 = 12.0;
/// The header's tint band is this fraction of the header's layout
/// height (15% shorter) less `HEADER_TINT_TRIM_PX`, ending just under
/// the title line with a sliver of plain background before the slots.
const HEADER_TINT_HEIGHT_FACTOR: f32 = 0.85;
const HEADER_TINT_TRIM_PX: f32 = 4.0;
/// The gap between the header band and the slot row.
const HEADER_TO_SLOTS_GAP: f32 = 6.0;

/// The MIDI and audio effects pane's full height: its frame margins (omitting
/// those clipped the boxes), header, one row of fixed-size slots and the
/// scrollbar room. Also the Mixer's Master pane's height, so the two
/// stay level whatever the slot height becomes.
pub(crate) fn effects_pane_height(ctx: &egui::Context) -> f32 {
    let margin = egui::Frame::side_top_panel(&ctx.global_style()).inner_margin;
    margin.topf()
        + EFFECTS_PANE_HEADER_HEIGHT
        + EFFECT_SLOT_HEIGHT
        + margin.bottomf()
        + HORIZONTAL_SCROLLBAR_ROOM
}

/// What an instrument editor shows for its track's current plugin.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct InstrumentEditorView {
    /// The plugin embeds a native GUI (`clap.gui`, VST3 `IPlugView`).
    pub gui_supported: bool,
    /// One of our bundled instruments, drawn with its own panel.
    pub bundled_kind: Option<BundledInstrumentKind>,
    /// The tab showing: the user's pick, else Native (the plugin's GUI, or
    /// our panel for a bundled one) when there is one, else Generic.
    pub effective_tab: crate::WrapperTab,
}

/// `InstrumentEditorView` for `track`. `gui_supported` is asked of the
/// current plugin once and cached until its next swap
/// (`TrackHandle::set_instrument`).
pub(crate) fn instrument_editor_view(track: &crate::Track) -> InstrumentEditorView {
    let plugin_file = track.slot.handle().map(|h| h.source.path());
    let held = plugin_file.is_some_and(crate::web_catalog::editor_marks::is_held);
    // A held editor is not asked (a VST3 view is created by the question) and not cached.
    let gui_supported = held
        || track.track.gui_supported_cache().get_or_init(|| {
            let _marked = plugin_file.and_then(crate::web_catalog::editor_marks::arm);
            track
                .track
                .with_native_gui_mut(|gui| gui.supported())
                .unwrap_or(false)
        });
    // Real native embedding or one of our own bundled instruments'
    // dedicated panel: either way the wrapper offers a real two-tab choice
    // (`BundledInstrumentKind`). Only `gui_supported` governs sizing and
    // embedding; a dedicated panel is drawn in-process, never embedded.
    let bundled_kind = track
        .slot
        .handle()
        .and_then(|handle| BundledInstrumentKind::from_plugin_id(handle.plugin_id()));
    let first_tab = wrapper_first_tab(gui_supported, bundled_kind.is_some());
    let effective_tab = track
        .view
        .wrapper_tab
        .unwrap_or(default_wrapper_tab(first_tab));
    InstrumentEditorView {
        gui_supported,
        bundled_kind,
        effective_tab,
    }
}

impl SlimphonicApp {
    fn draw_bottom_panel_inner(&mut self, ui: &mut egui::Ui) {
        let ctx = &ui.ctx().clone();
        let pointer_released = ctx.input(|i| i.pointer.any_released());
        let pointer_pos = ctx.input(|i| i.pointer.interact_pos());

        // An Automation track neither takes audio in nor makes any, so it
        // has no chain: selecting one empties the pane, as at start-up
        // (nothing shown, nothing accepted, no "+"), with its own hint.
        let selected_is_automation = self
            .focus_track_idx()
            .and_then(|i| self.tracks.get(i))
            .is_some_and(|t| t.kind == crate::TrackKind::Automation);
        if selected_is_automation {
            self.effects_pane_master = false;
            self.effects_pane_track_id = None;
        } else {
            self.effects_pane_master = self.selection.is_master();
            self.effects_pane_track_id = self
                .focus_track_idx()
                .and_then(|i| self.tracks.get(i))
                .map(|t| t.id);
        }
        let shown_master = self.effects_pane_master;
        let shown_track: Option<usize> = self
            .effects_pane_track_id
            .and_then(|id| self.tracks.iter().position(|t| t.id == id));

        // Which chain the panel shows, captured before the panel closure
        // so it doesn't re-borrow `self`.
        enum ChainOwner {
            Master,
            Track(Arc<crate::audio::TrackHandle>),
        }
        let shown_track_id = shown_track.and_then(|i| self.tracks.get(i)).map(|c| c.id);
        let chain_owner = if shown_master {
            Some(ChainOwner::Master)
        } else {
            shown_track
                .and_then(|i| self.tracks.get(i))
                .map(|c| ChainOwner::Track(c.track.clone()))
        };
        let shown_no_effects = shown_track
            .and_then(|i| self.tracks.get(i))
            .and_then(|t| t.no_effects_reason());
        let master_chain = self.audio.as_ref().map(|a| a.master_effects.clone());
        let sample_rate = self.audio.as_ref().map_or(48_000, |a| a.sample_rate);
        let grid = self.snap_grid();
        let shown_chain_id = if shown_master {
            Some(crate::EffectChainId::Master)
        } else {
            shown_track_id.map(crate::EffectChainId::Track)
        };
        // The track's audio and MIDI chains are one piece, its Sound.
        let held = shown_chain_id.and_then(|id| self.edit_refusal(id.piece()));
        let held = held.as_deref();
        // Read only while `held` is a reason, which needs a shown chain.
        let held_piece = shown_chain_id.map_or(PieceName::Master, |id| id.piece());
        // A track that plays notes into an instrument, or a Group with instruments below it,
        // shows its MIDI effects at the left.
        let shown_is_group = shown_track
            .and_then(|i| self.tracks.get(i))
            .is_some_and(|t| t.kind == crate::TrackKind::Group);
        let shows_midi_block = shown_no_effects.is_none()
            && shown_track
                .and_then(|i| self.tracks.get(i))
                .is_some_and(|t| {
                    crate::track_hierarchy::chain_takes(
                        &self.tracks,
                        t.id,
                        effects::EffectRole::Midi,
                    )
                });
        let in_hand_of = |chain: crate::EffectChainId| match &self.dragging {
            Some(DragPayload::EffectSlot { from, slot_id, .. }) if *from == chain => Some(*slot_id),
            _ => None,
        };
        let in_hand = shown_chain_id.and_then(in_hand_of);
        let in_hand_midi = shown_track_id
            .map(crate::EffectChainId::TrackMidi)
            .and_then(in_hand_of);
        // A dragged Browser effect lands in the block of its kind, wherever it is let go.
        let dragging_effect = match &self.dragging {
            Some(DragPayload::Plugin(p))
                if effect_role_of(self.web_catalog.prefs.kind_of(p)).is_some() =>
            {
                Some(p.clone())
            }
            _ => None,
        };
        // What the Add menu lists: the installed, not hidden, audio and MIDI effects.
        let installed: Vec<AnyPluginInfo> = self
            .web_catalog
            .prefs
            .visible_plugins(&self.available_plugins)
            .into_iter()
            .filter(|p| effect_role_of(self.web_catalog.prefs.kind_of(p)).is_some())
            .collect();
        // Current before the panel's closure borrows the fields it edits.
        self.refresh_routing();
        let row_plugins = |add_hover| RowPlugins {
            installed: &installed,
            prefs: &self.web_catalog.prefs,
            dragging: dragging_effect.as_ref(),
            add_hover,
            sample_rate,
            grid,
        };
        let mut edits = ChainEdits::default();
        let mut midi_edits = ChainEdits::default();
        // Where each shown chain takes a drop: its block, the pane's full height.
        let mut drop_zones: Vec<(crate::EffectChainId, egui::Rect)> = Vec::new();
        let mut power_step: Option<EffectStep> = None;
        let mut background_clicked = false;

        // Matches the selected track row's highlight; Master gets no tint
        // (it has no name-derived color). Painted behind the header only.
        let panel_bg = if shown_master {
            None
        } else {
            shown_track
                .and_then(|i| self.tracks.get(i))
                .map(|c| blend_color(ctx.global_style().visuals.panel_fill, track_color(c), 0.15))
        };
        // The slots' accent: the owner's, as in its editor windows.
        let slot_selection_accent = effect_owner_accent(
            shown_track.and_then(|i| self.tracks.get(i)),
            &ctx.global_style().visuals,
        );

        let panel_frame = egui::Frame::side_top_panel(&ctx.global_style());
        // Reverse the frame's inner margin so the tint reaches the pane's
        // outer edges.
        let panel_margin = panel_frame.inner_margin;
        let header_height = EFFECTS_PANE_HEADER_HEIGHT;
        let panel_height = effects_pane_height(ctx);

        egui::Panel::bottom("bottom_panel")
            .frame(panel_frame)
            .resizable(false)
            .exact_size(panel_height)
            .show_inside(ui, |ui| {
                // The whole pane, margins included: where a reorder drag stays a reorder.
                let pane_rect = egui::Rect::from_min_max(
                    ui.max_rect().min - panel_margin.left_top(),
                    ui.max_rect().max + panel_margin.right_bottom(),
                );
                // Registered before the header and the slots, so every widget
                // drawn later wins its own click and this one only sees the
                // pane's bare background.
                let background = ui.interact(
                    ui.max_rect(),
                    ui.id().with("effects_background_click"),
                    egui::Sense::click(),
                );
                if background.clicked_by(egui::PointerButton::Primary)
                    && ui.input(|i| i.modifiers.is_none())
                {
                    background_clicked = true;
                }
                if let Some(bg) = panel_bg {
                    // A flat fill; `bg` is already near the plain background.
                    // Deliberately shorter than the header's own layout
                    // height: the tint stops just under the title line.
                    let header_rect = egui::Rect::from_min_size(
                        ui.max_rect().min - panel_margin.left_top(),
                        egui::vec2(
                            ui.available_width() + panel_margin.leftf() + panel_margin.rightf(),
                            (header_height + panel_margin.topf()) * HEADER_TINT_HEIGHT_FACTOR
                                - HEADER_TINT_TRIM_PX,
                        ),
                    );
                    ui.painter().rect_filled(header_rect, 0.0, bg);
                }
                ui.add_space(4.0);
                // The cables in effect, as the engine plays them.
                let routing = self.routing.borrow();
                if shown_master {
                    let inputs: Vec<String> = self
                        .tracks
                        .iter()
                        .filter_map(|c| {
                            routing
                                .routes_of(c.id)
                                .iter()
                                .find(|e| e.target == RouteTarget::Master)
                                .map(|e| format!("{} ({:.0}%)", c.name, e.gain))
                        })
                        .collect();
                    let inputs = if inputs.is_empty() {
                        "(none)".to_string()
                    } else {
                        inputs.join(", ")
                    };
                    if let Some(chain) = &master_chain {
                        let ms = chain.gui_latency_samples() as f32 * 1000.0 / sample_rate as f32;
                        let header = held_scope(ui, held, held_piece, |ui| {
                            chain_header(
                                ui,
                                "Master",
                                ms,
                                (&inputs, "Speakers"),
                                chain,
                                (false, None),
                                slot_selection_accent,
                            )
                        });
                        if let Some(was) = header {
                            power_step =
                                Some(EffectStep::ChainPower(crate::EffectChainId::Master, was));
                        }
                    }
                } else {
                    match shown_track.and_then(|i| self.tracks.get(i)) {
                        Some(track) => {
                            // A bound Recording track's own external input
                            // reads alongside whatever else routes into it.
                            let mut inputs: Vec<String> = track
                                .audio_input
                                .as_ref()
                                .map(|b| b.display_name.clone())
                                .into_iter()
                                .collect();
                            inputs.extend(
                                self.tracks
                                    .iter()
                                    .filter(|c| c.id != track.id)
                                    .filter_map(|c| {
                                        routing
                                            .routes_of(c.id)
                                            .iter()
                                            .find(|e| e.target == RouteTarget::Track(track.id))
                                            .map(|e| format!("{} ({:.0}%)", c.name, e.gain))
                                    }),
                            );
                            let inputs = if inputs.is_empty() {
                                "(none)".to_string()
                            } else {
                                inputs.join(", ")
                            };
                            let outputs: Vec<String> = routing
                                .routes_of(track.id)
                                .iter()
                                .map(|edge| {
                                    let name = match edge.target {
                                        RouteTarget::Master => "Master".to_string(),
                                        RouteTarget::Track(id) => self
                                            .tracks
                                            .iter()
                                            .find(|c| c.id == id)
                                            .map(|c| c.name.clone())
                                            .unwrap_or_else(|| "?".to_string()),
                                    };
                                    format!("{name} ({:.0}%)", edge.gain)
                                })
                                .collect();
                            let outputs = if outputs.is_empty() {
                                "(none)".to_string()
                            } else {
                                outputs.join(", ")
                            };
                            let name = track.name.clone();
                            let chain = track.track.clone();
                            let track_id = track.id;
                            let frozen_wet = track.is_frozen_with_effects();
                            let frozen_stale = track
                                .is_frozen_stale()
                                .then(|| track.freeze_hover())
                                .flatten();
                            let midi = if shows_midi_block {
                                chain.midi_effects.gui_latency_samples()
                            } else {
                                0
                            };
                            let ms = (midi + chain.effects.gui_latency_samples()) as f32 * 1000.0
                                / sample_rate as f32;
                            let header = held_scope(ui, held, held_piece, |ui| {
                                chain_header(
                                    ui,
                                    &name,
                                    ms,
                                    (&inputs, &outputs),
                                    &chain.effects,
                                    (frozen_wet, frozen_stale.as_deref()),
                                    slot_selection_accent,
                                )
                            });
                            if let Some(was) = header {
                                power_step = Some(EffectStep::ChainPower(
                                    crate::EffectChainId::Track(track_id),
                                    was,
                                ));
                            }
                        }
                        None if selected_is_automation => {
                            ui.weak(texts::text("effects.automation_selected"));
                        }
                        None => {
                            ui.weak("Select a track to view its MIDI and audio effects.");
                        }
                    }
                }
                drop(routing);
                // No separator under the title: the tinted header band
                // already sets it apart from the slots.
                ui.add_space(HEADER_TO_SLOTS_GAP);
                match &chain_owner {
                    Some(ChainOwner::Master) => match &master_chain {
                        Some(chain) => {
                            edits = held_scope(ui, held, held_piece, |ui| {
                                draw_effect_chain_ui(
                                    ui,
                                    chain,
                                    &mut self.selected_effect_slot,
                                    slot_selection_accent,
                                    pane_rect,
                                    in_hand,
                                    pointer_pos,
                                    pointer_released,
                                    &row_plugins(None),
                                    Some(&self.web_catalog.catalog),
                                )
                            });
                        }
                        None => {
                            ui.weak("No audio device — effects unavailable.");
                        }
                    },
                    Some(ChainOwner::Track(_)) if shown_no_effects.is_some() => {
                        ui.weak(shown_no_effects.unwrap_or_default());
                    }
                    Some(ChainOwner::Track(track)) if shows_midi_block => {
                        let groups = [
                            ChainGroup {
                                chain: &track.midi_effects,
                                in_hand: in_hand_midi,
                            },
                            ChainGroup {
                                chain: &track.effects,
                                in_hand,
                            },
                        ];
                        let block_hover = texts::text("effects.group_midi_block");
                        let row = held_scope(ui, held, held_piece, |ui| {
                            draw_effect_row(
                                ui,
                                &groups,
                                &mut self.selected_effect_slot,
                                slot_selection_accent,
                                &row_plugins(shown_is_group.then_some(block_hover)),
                                pane_rect,
                                pointer_pos,
                                pointer_released,
                                Some(&self.web_catalog.catalog),
                            )
                        });
                        let mut drawn = row.edits.into_iter();
                        midi_edits = drawn.next().unwrap_or_default();
                        edits = drawn.next().unwrap_or_default();
                        if let Some(id) = shown_track_id {
                            drop_zones = vec![
                                (crate::EffectChainId::TrackMidi(id), row.zones[0]),
                                (crate::EffectChainId::Track(id), row.zones[1]),
                            ];
                        }
                    }
                    Some(ChainOwner::Track(track)) => {
                        edits = held_scope(ui, held, held_piece, |ui| {
                            draw_effect_chain_ui(
                                ui,
                                &track.effects,
                                &mut self.selected_effect_slot,
                                slot_selection_accent,
                                pane_rect,
                                in_hand,
                                pointer_pos,
                                pointer_released,
                                &row_plugins(None),
                                Some(&self.web_catalog.catalog),
                            )
                        });
                    }
                    None => {}
                }
                // A single chain shown: the whole pane is its block.
                let single_chain = match &chain_owner {
                    Some(ChainOwner::Master) => master_chain.is_some(),
                    Some(ChainOwner::Track(_)) => shown_no_effects.is_none() && !shows_midi_block,
                    None => false,
                };
                if let Some(id) = shown_chain_id.filter(|_| single_chain) {
                    drop_zones.push((id, pane_rect));
                }
            });
        if background_clicked {
            self.left_tab = crate::ui::LeftTab::Effects;
        }
        for step in power_step
            .into_iter()
            .chain(std::mem::take(&mut edits.steps))
            .chain(std::mem::take(&mut midi_edits.steps))
        {
            self.push_effect_step(step);
        }
        let Some(chain_id) = shown_chain_id.filter(|_| chain_owner.is_some()) else {
            return;
        };
        let midi_chain_id = shown_track_id
            .map(crate::EffectChainId::TrackMidi)
            .filter(|_| shows_midi_block);
        for (id, edits) in midi_chain_id
            .map(|id| (id, midi_edits))
            .into_iter()
            .chain([(chain_id, edits)])
        {
            self.apply_chain_edits(id, edits);
        }
        if pointer_released {
            let zone =
                pointer_pos.and_then(|pos| drop_zones.iter().find(|(_, rect)| rect.contains(pos)));
            if let Some(&(zone, _)) = zone {
                self.release_on_effect_block(ctx, zone, shows_midi_block);
            }
        }
    }

    /// What one block's `draw_effect_chain_ui` returned, applied to chain `chain_id` as
    /// undo steps.
    pub(super) fn apply_chain_edits(&mut self, chain_id: crate::EffectChainId, edits: ChainEdits) {
        if let Some((slot_id, name)) = edits.hand_off {
            self.dragging = Some(DragPayload::EffectSlot {
                from: chain_id,
                slot_id,
                name,
            });
        } else if edits.resumed {
            self.dragging = None;
        }
        // Runs every frame: only a real edit asks the holder.
        // A missing-plugin action asks the holder itself (`apply_missing_action`).
        let edits_chain =
            edits.reordered_from.is_some() || edits.removed.is_some() || edits.picked.is_some();
        if edits_chain && self.refuse_if_held(chain_id.piece()) {
            return;
        }
        if let Some(before) = edits.reordered_from {
            self.effect_chain_reordered(chain_id, &before);
        }
        if let Some(slot) = edits.removed {
            self.remove_effect(chain_id, slot);
        }
        if let Some((slot, action)) = edits.missing {
            self.apply_missing_action(MissingTarget::Effect(chain_id, slot), action);
        }
        if let Some((plugin, at)) = edits.picked {
            self.run_busy(move |app, _| {
                let added = app
                    .effect_chain(chain_id)
                    .and_then(|chain| app.add_effect_to_chain_at(&chain, &plugin, at));
                // Only a drop names a position; the "+" picker appends and stays closed.
                if let (Some(id), Some(_)) = (added, at) {
                    app.open_editor(crate::editor_window::EditorWindow::Effect(id));
                }
            });
        }
    }

    /// A drag let go over the block of chain `zone`: a carried slot of another chain moves
    /// or copies there (refused when it is the other kind). A Browser plugin lands in the block
    /// of its kind wherever it is let go (`ChainEdits::picked`); it is refused with a status
    /// line only when the pane shows no such block: a MIDI effect where `midi_block` is false.
    fn release_on_effect_block(
        &mut self,
        ctx: &egui::Context,
        zone: crate::EffectChainId,
        midi_block: bool,
    ) {
        match &self.dragging {
            Some(DragPayload::EffectSlot { from, .. }) if *from != zone => {
                self.drop_effect_slot(ctx, zone);
            }
            Some(DragPayload::Plugin(plugin)) => {
                let kind = self.web_catalog.prefs.kind_of(plugin);
                let Some(dragged) = effect_role_of(kind) else {
                    return;
                };
                if dragged == effects::EffectRole::Midi && !midi_block {
                    self.refuse_wrong_block(zone, dragged);
                }
            }
            _ => {}
        }
    }
}
