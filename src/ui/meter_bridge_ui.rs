//! Slim Meter Bridge's panel: a read-only view of the slot's readings that returns actions
//! (`links_ui.rs`' shape), in three rows that fold by their headings (`PaneOptions::foldable`), all open at
//! first. Row 1 is Channels (`channels_pane.rs`); row 2 is Tonal balance (`tonal_pane.rs`);
//! row 3 is the Stereo (`stereo_pane.rs`) and Loudness (`loudness_pane.rs`) panes side by side,
//! folding as one by either heading and, folded, one heading as wide as the row. The window resizes in width only from `PANEL_WIDTH`; the panes and the
//! canvas stretch with it, and the height follows the open rows (`fit_window_on_change`).

mod channels_pane;
mod loudness_pane;
mod stereo_pane;
mod tonal_pane;

use std::sync::Arc;

use eframe::egui;

use super::panel_probe::{probe_frame, PerScale, SafetyMargin};
use super::widgets::{pane_is_open, titled_pane_with, PaneOptions};
use crate::effects;
use crate::meter_bridge::SideReadings;
use crate::meter_bridge::{Curves, LoudnessReadings, Resolution, StereoReadings};
pub(crate) use channels_pane::{channel_feeds, ChannelFeed};

/// The design width: the window's narrowest.
pub(crate) const PANEL_WIDTH: f32 = 640.0;
/// The third row's name: its heading while folded and the key of the fold its two panes share.
const LOWER_ROW: &str = "Stereo · Loudness";

/// Which curves the Tonal balance pane draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct TonalMode {
    pub(crate) resolution: Resolution,
    /// Song minus reference as one curve (needs a reference).
    pub(crate) difference: bool,
}

/// The compared reference track.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct ReferenceLook {
    pub(crate) name: String,
    pub(crate) colour: egui::Color32,
}

/// What the panel shows.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct MeterBridgeView {
    pub(crate) mode: TonalMode,
    pub(crate) song_colour: egui::Color32,
    /// `None`: nothing followed or picked; the panel is a single-column analyser.
    pub(crate) reference: Option<ReferenceLook>,
    /// The averaged levels at `mode.resolution`; `None` until the first hop is analysed.
    pub(crate) tonal: Option<Curves>,
    /// Song, then reference.
    pub(crate) stereo: [StereoReadings; 2],
    pub(crate) loudness: LoudnessReadings,
}

impl MeterBridgeView {
    /// The colour and stereo readings of each side shown: the reference only when there is one.
    fn sides(&self) -> impl Iterator<Item = (egui::Color32, StereoReadings)> + '_ {
        let reference = self.reference.as_ref().map(|r| (r.colour, self.stereo[1]));
        std::iter::once((self.song_colour, self.stereo[0])).chain(reference)
    }
}

/// What the panel asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MeterBridgeAction {
    /// The one Reset: the averages, the stereo readings, the loudness and the true peak.
    Reset,
    /// Coarse / Fine, Difference: view state, kept in egui memory.
    SetMode(TonalMode),
}

/// `None` for a slot that is no Bridge.
pub(crate) fn meter_bridge_view(
    slot: &effects::EffectSlot,
    mode: TonalMode,
    song_colour: egui::Color32,
    reference: Option<ReferenceLook>,
) -> Option<MeterBridgeView> {
    let bridge = slot.bridge.as_ref()?;
    let mut loudness = bridge.loudness_readings();
    if reference.is_none() {
        // The second input is silence: nothing of it is shown.
        loudness.reference = Default::default();
    }
    Some(MeterBridgeView {
        mode,
        song_colour,
        reference,
        tonal: bridge.tonal_curves(mode.resolution),
        stereo: bridge.stereo_readings(),
        loudness,
    })
}

pub(crate) fn apply_meter_bridge_action(slot: &effects::EffectSlot, action: MeterBridgeAction) {
    if let (Some(bridge), MeterBridgeAction::Reset) = (&slot.bridge, action) {
        bridge.reset();
    }
}

/// The third row's panes' common height: the taller of the two, each measured with everything
/// it can show at once (the reference's column and the hover sentences).
fn lower_pane_height() -> f32 {
    static MEASURED: PerScale<f32> = PerScale::new();
    MEASURED.get_or_make(|| {
        let reading = SideReadings {
            short_term: Some(-14.0),
            integrated: Some(-14.0),
            ..Default::default()
        };
        let view = MeterBridgeView {
            mode: TonalMode::default(),
            song_colour: egui::Color32::WHITE,
            reference: Some(ReferenceLook {
                name: String::new(),
                colour: egui::Color32::WHITE,
            }),
            tonal: None,
            stereo: Default::default(),
            loudness: LoudnessReadings {
                song: reading,
                reference: reading,
                incomplete: false,
            },
        };
        probe_frame(|ui| {
            let half = (PANEL_WIDTH - ui.spacing().item_spacing.x) / 2.0;
            let options = PaneOptions {
                fixed_width: Some(half),
                foldable: true,
                ..Default::default()
            };
            let (stereo, ..) =
                titled_pane_with(ui, "Stereo", options, |ui| stereo_pane::draw(ui, &view));
            let (loudness, ..) =
                titled_pane_with(ui, "Loudness", options, |ui| loudness_pane::draw(ui, &view));
            stereo.height().max(loudness.height())
        })
    })
}

/// All rows, as wide as `ui` offers, top to bottom: Channels, Tonal balance, then the Stereo
/// and Loudness panes, which fold as one by either heading. `channels` builds the first row's
/// list and runs only while that row is open.
pub(crate) fn draw_meter_bridge(
    ui: &mut egui::Ui,
    view: &MeterBridgeView,
    channels: &dyn Fn() -> Vec<ChannelFeed>,
) -> Option<MeterBridgeAction> {
    let width = ui.available_width();
    let row = |min_height, fixed_width| PaneOptions {
        min_height,
        fixed_width: Some(fixed_width),
        foldable: true,
        ..Default::default()
    };
    titled_pane_with(ui, "Channels", row(0.0, width), |ui| {
        channels_pane::draw(ui, &channels())
    });
    let (_, _, tonal) = titled_pane_with(ui, "Tonal balance", row(0.0, width), |ui| {
        tonal_pane::draw(ui, view)
    });
    let mut lower = None;
    ui.horizontal(|ui| {
        // Folded, the one heading keeps the row's full width.
        let open = pane_is_open(ui, LOWER_ROW);
        let half = (width - ui.spacing().item_spacing.x) / 2.0;
        let shared = |fixed_width| PaneOptions {
            folded_title: Some(LOWER_ROW),
            fold_key: Some(LOWER_ROW),
            ..row(lower_pane_height(), fixed_width)
        };
        titled_pane_with(
            ui,
            "Stereo",
            shared(if open { half } else { width }),
            |ui| stereo_pane::draw(ui, view),
        );
        if open {
            let (_, _, loudness) = titled_pane_with(ui, "Loudness", shared(half), |ui| {
                loudness_pane::draw(ui, view)
            });
            lower = loudness.flatten();
        }
    });
    tonal.flatten().or(lower)
}

/// The panel in the window. Returns the content size the window should have: `PANEL_WIDTH`
/// wide (its narrowest) and as tall as the open rows.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    slot: &Arc<effects::EffectSlot>,
    sample_rate: u32,
    reference: Option<ReferenceLook>,
    channels: &dyn Fn() -> Vec<ChannelFeed>,
) -> egui::Vec2 {
    let Some(bridge) = &slot.bridge else {
        return egui::Vec2::ZERO;
    };
    bridge.mark_viewed(sample_rate);
    // Audible frames arrive with the transport stopped too: keep drawing them, and let an idle
    // silent app sleep.
    if bridge.heard() {
        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Live);
    }
    let mode_id = ui.make_persistent_id(("meter_bridge_mode", slot.id));
    let mode = ui
        .data(|d| d.get_temp::<TonalMode>(mode_id))
        .unwrap_or_default();
    let song = ui.visuals().selection.bg_fill;
    let Some(view) = meter_bridge_view(slot, mode, song, reference) else {
        return egui::Vec2::ZERO;
    };
    let drawn = ui.vertical(|ui| draw_meter_bridge(ui, &view, channels));
    match drawn.inner {
        Some(MeterBridgeAction::SetMode(mode)) => {
            ui.data_mut(|d| d.insert_temp(mode_id, mode));
            ui.ctx().request_repaint();
        }
        Some(action) => apply_meter_bridge_action(slot, action),
        None => {}
    }
    egui::vec2(PANEL_WIDTH, drawn.response.rect.height().with_margin())
}

/// One channel's feed, for the default size: the Channels row is never without its owner's own.
fn sample_feed() -> ChannelFeed {
    ChannelFeed {
        id: u64::MAX,
        name: "Master".into(),
        colour: egui::Color32::WHITE,
        reference: false,
        peaks: [f32::NEG_INFINITY; 2],
    }
}

/// The open window's content size, for its default.
pub(crate) fn measure_panel_size() -> egui::Vec2 {
    static MEASURED: PerScale<egui::Vec2> = PerScale::new();
    MEASURED.get_or_make(|| {
        let view = MeterBridgeView {
            mode: TonalMode::default(),
            song_colour: egui::Color32::WHITE,
            reference: None,
            tonal: None,
            stereo: Default::default(),
            loudness: Default::default(),
        };
        probe_frame(|ui| {
            let height = ui
                .allocate_ui(egui::vec2(PANEL_WIDTH, 0.0), |ui| {
                    draw_meter_bridge(ui, &view, &|| vec![sample_feed()])
                })
                .response
                .rect
                .height();
            egui::vec2(PANEL_WIDTH, height.with_margin())
        })
    })
}

#[cfg(test)]
mod channels_tests;
#[cfg(test)]
mod tests;
