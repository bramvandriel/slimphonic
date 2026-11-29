//! The header controls of an effect slot and of the chain: the header knob, the bypass toggle and the chain power toggle.

use super::*;

const CHAIN_POWER_HINT: &str = "Effects on/off. Off: the track's audio passes this chain untouched but keeps its delay, so nothing shifts. Remove an effect to lose its latency.";

/// The pane's heading row: title, name, the chain's latency, what feeds it and where it goes,
/// then the power pill. One row for Master and for a track. `latency_ms` is the MIDI and audio
/// effect chains' (never the instrument's); `accent` is the owner's (`effect_owner_accent`). Returns the power toggle's click (`chain_power_toggle`).
pub(super) fn chain_header(
    ui: &mut egui::Ui,
    name: &str,
    latency_ms: f32,
    (inputs, outputs): (&str, &str),
    chain: &effects::EffectChain,
    frozen: (bool, Option<&str>),
    accent: egui::Color32,
) -> Option<bool> {
    ui.horizontal(|ui| {
        ui.strong("MIDI and Audio Effects");
        ui.separator();
        ui.label(name);
        ui.separator();
        ui.label(format!(
            "Latency: {}",
            super::super::plugin_facts::latency_text(latency_ms)
        ));
        ui.separator();
        ui.label(format!("In: {inputs}"));
        ui.separator();
        ui.label(format!("Out: {outputs}"));
        // "On" reads in the owner's accent, as the slots' own bypass toggles do.
        ui.visuals_mut().selection.bg_fill = accent;
        chain_power_toggle(ui, chain, frozen.0, frozen.1)
    })
    .inner
}

/// The chain's power pill at the right end of the heading row, in a child
/// `Ui` bounded to the row's remaining width (a bare right-to-left layout
/// would take the pane's whole width). A click flips the chain at once and
/// returns the state it had, for the caller's undo step (`EffectStep::ChainPower`).
///
/// A track frozen with effects shows a ❄ in the pill's place instead: the
/// effects are in its file, and the chain's own on/off is not touched.
///
/// `frozen_stale` is the hover of an out-of-date freeze (`Track::freeze_hover`):
/// the ❄ then wears the warning colour.
pub(super) fn chain_power_toggle(
    ui: &mut egui::Ui,
    chain: &effects::EffectChain,
    frozen_wet: bool,
    frozen_stale: Option<&str>,
) -> Option<bool> {
    let mut was = None;
    let size = egui::vec2(
        ui.available_width().max(ui.spacing().interact_size.y),
        ui.spacing().interact_size.y,
    );
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::right_to_left(egui::Align::Center),
        |ui| {
            if frozen_wet {
                let size = ui.spacing().interact_size.y;
                let (rect, response) =
                    ui.allocate_exact_size(egui::vec2(size, size), egui::Sense::hover());
                ui.painter().text(
                    rect.center(),
                    egui::Align2::CENTER_CENTER,
                    super::super::icons::SNOWFLAKE,
                    egui::FontId::proportional(size * 0.8),
                    match frozen_stale {
                        Some(_) => ui.visuals().warn_fg_color,
                        None => ui.visuals().text_color(),
                    },
                );
                response.on_hover_text(frozen_stale.unwrap_or(FROZEN_CHAIN_HINT));
                return;
            }
            let on = chain.is_enabled();
            let response =
                super::super::widgets::power_toggle(ui, on).on_hover_text(CHAIN_POWER_HINT);
            #[cfg(test)]
            ui.ctx()
                .data_mut(|d| d.insert_temp(egui::Id::new(CHAIN_POWER_PROBE_ID), response.rect));
            if response.clicked() {
                chain.set_enabled(!on);
                was = Some(on);
            }
        },
    );
    was
}

/// The control an effect's header promotes to a knob, in this order of preference: "Mix",
/// then any name ending in "Mix" ("Output Mix", Surge XT Effects' wet control), then
/// "Dry/Wet", then "Output" — so a mix wins when both exist and the other stays in the
/// body; compared case-insensitively. Read-only and hidden controls never qualify.
pub(crate) fn header_knob_index(controls: &[effects::EffectControl]) -> Option<usize> {
    let usable = |c: &effects::EffectControl| {
        let flags = c.flags();
        !flags.read_only() && !flags.hidden()
    };
    let exact = |wanted: &str| {
        controls
            .iter()
            .position(|c| usable(c) && c.name().eq_ignore_ascii_case(wanted))
    };
    let ends_with_mix = || {
        controls.iter().position(|c| {
            let name = c.name().to_ascii_lowercase();
            usable(c) && name != "mix" && name.ends_with(" mix")
        })
    };
    exact("mix")
        .or_else(ends_with_mix)
        .or_else(|| exact("dry/wet"))
        .or_else(|| exact("output"))
}

/// Where `draw_header_controls` put its widgets (only the tests read them).
#[cfg_attr(not(test), allow(dead_code))]
pub(crate) struct HeaderRects {
    pub knob: Option<egui::Rect>,
    pub bypass: egui::Rect,
    /// The slot's Bypass state before a click this frame flipped it.
    pub bypass_was: Option<bool>,
}

/// The right end of an effect slot's header in the MIDI and audio effects pane, for a
/// right-to-left layout: the promoted knob (`draw_header_knob`) flush right and the Bypass
/// switch (the power symbol) directly left of it.
pub(super) fn draw_header_controls(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    accent: Option<egui::Color32>,
) -> HeaderRects {
    let knob = draw_header_knob(ui, slot, accent, BarLayer::Plain);
    let was = slot.is_bypassed();
    let bypass = bypass_toggle(ui, was);
    let clicked = bypass.clicked();
    if clicked {
        slot.toggle_bypass_by_user();
    }
    HeaderRects {
        knob,
        bypass: bypass.rect,
        bypass_was: clicked.then_some(was),
    }
}

/// The power symbol as an effect's on/off: lit while the effect is active, grey while
/// bypassed; a click toggles. The effect slot's Bypass and a plugin's own bypass parameter
/// in the Generic list, the same switch as the chain's.
pub(super) fn bypass_toggle(ui: &mut egui::Ui, bypassed: bool) -> egui::Response {
    #[cfg(test)]
    BYPASS_TOGGLES_DRAWN.with(|n| n.set(n.get() + 1));
    super::super::widgets::power_toggle(ui, !bypassed).on_hover_text("Bypass")
}

#[cfg(test)]
thread_local! {
    /// How many `bypass_toggle`s this thread drew: where a test looks for a Bypass.
    pub(super) static BYPASS_TOGGLES_DRAWN: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// An effect's promoted control (`header_knob_index`) as a small knob, no label, name and
/// value on hover; `None` when it has none. `accent` themes the knob when the caller is
/// outside a plugin-visuals scope (the editor window's bar).
pub(super) fn draw_header_knob(
    ui: &mut egui::Ui,
    slot: &effects::EffectSlot,
    accent: Option<egui::Color32>,
    layer: BarLayer,
) -> Option<egui::Rect> {
    control_layout(ui.ctx(), &slot.controls)
        .promoted
        .map(|index| {
            let control = &slot.controls[index];
            let format = effect_knob_formats(ui.ctx(), slot.source.plugin_id(), &slot.controls)
                [index]
                .unwrap_or(KnobFormat::Raw {
                    decimals: 2,
                    suffix: "",
                });
            let draw = |ui: &mut egui::Ui| {
                // Above a docked GUI its readout and type-in box stay in the bar, left of
                // it: the bar is the one place the plugin does not cover, and typing
                // needs this window's keyboard focus, which an overlay window never takes.
                let popups = match layer {
                    BarLayer::Plain => KnobPopups::Below,
                    BarLayer::Overlay { .. } => KnobPopups::Left,
                };
                // A salt of its own: a bundled panel may draw this control too, in the same window.
                let response = knob_control_ui_with_popups(
                    ui,
                    egui::Id::new(("header_knob", slot.id)),
                    control,
                    KnobSize::S,
                    format,
                    popups,
                );
                #[cfg(test)]
                ui.ctx().data_mut(|d| {
                    d.insert_temp(
                        egui::Id::new(("header_knob", slot.id)).with("test_rect"),
                        response.rect,
                    )
                });
                let text = format!(
                    "{}: {}",
                    control.name(),
                    format.display(control.shown_value())
                );
                super::super::wrapper_overlay::hover_text(response, layer, text).rect
            };
            match accent {
                Some(accent) => {
                    ui.scope(|ui| {
                        *ui.visuals_mut() = theme::plugin_visuals(accent);
                        draw(ui)
                    })
                    .inner
                }
                None => draw(ui),
            }
        })
}
