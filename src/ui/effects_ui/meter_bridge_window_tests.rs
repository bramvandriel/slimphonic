//! Test-only: Slim Meter Bridge's window sizing. The panel and `fit_window_on_change` run in
//! headless frames, as the effect window runs them; no window is opened.

use super::*;
use crate::ui::meter_bridge_ui::{draw_panel, measure_panel_size, ChannelFeed, PANEL_WIDTH};
use crate::ui::panel_probe::walk;

const RATE: u32 = 48_000;

struct Rig {
    ctx: egui::Context,
    slot: Arc<effects::EffectSlot>,
    /// How often the Channels row asked for its list.
    built: std::cell::Cell<usize>,
}

/// What one frame showed and sent.
struct Frame {
    wanted: egui::Vec2,
    commands: Vec<egui::ViewportCommand>,
    /// Where each text starts.
    texts: Vec<(String, egui::Pos2)>,
    /// The widest filled rectangle: the pane or the canvas.
    widest: f32,
    /// Every filled rectangle.
    rects: Vec<egui::Rect>,
}

impl Frame {
    /// The pane whose heading reads `title`: the smallest filled rectangle around it.
    fn pane_of(&self, title: &str) -> egui::Rect {
        let at = self.at(title) + egui::vec2(2.0, 2.0);
        *self
            .rects
            .iter()
            .filter(|r| r.contains(at))
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .unwrap()
    }

    fn at(&self, title: &str) -> egui::Pos2 {
        self.texts
            .iter()
            .find(|t| t.0 == title.to_uppercase())
            .unwrap_or_else(|| panic!("{title} in {:?}", self.texts))
            .1
    }
}

impl Rig {
    fn new() -> Self {
        let source = crate::plugin_source::PluginSource::clap(
            std::path::Path::new(""),
            crate::BUNDLED_METER_BRIDGE_ID,
        );
        let slot = effects::EffectSlot::new(
            "Slim Meter Bridge".to_string(),
            source,
            Vec::new(),
            Box::new(effects::NoopEffect),
            None,
        );
        Self {
            ctx: crate::fonts::context(),
            slot,
            built: Default::default(),
        }
    }

    /// One frame in a window whose content is `content_width` wide.
    fn frame(&self, content_width: f32, events: Vec<egui::Event>) -> Frame {
        let input = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(content_width + 2.0 * CENTRAL_PANEL_MARGIN, 1200.0),
            )),
            ..Default::default()
        };
        let mut wanted = egui::Vec2::ZERO;
        let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                let channels = || {
                    self.built.set(self.built.get() + 1);
                    vec![ChannelFeed {
                        id: 1,
                        name: "Lead".into(),
                        colour: egui::Color32::WHITE,
                        peaks: [-6.0; 2],
                    }]
                };
                wanted = draw_panel(ui, &self.slot, RATE, None, &channels);
                fit_window_on_change(ui, "meter_bridge_test", 1, wanted, PanelResize::Width);
            });
        });
        let (mut texts, mut widest, mut rects) = (Vec::new(), 0.0f32, Vec::new());
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| match shape {
                egui::Shape::Text(t) => texts.push((t.galley.text().to_uppercase(), t.pos)),
                egui::Shape::Rect(r) if r.fill != egui::Color32::TRANSPARENT => {
                    widest = widest.max(r.rect.width());
                    rects.push(r.rect);
                }
                _ => {}
            });
        }
        Frame {
            wanted,
            commands: out.viewport_output[&egui::ViewportId::ROOT]
                .commands
                .clone(),
            texts,
            widest,
            rects,
        }
    }

    /// Clicks the heading `title` is drawn in, then runs a settling frame.
    fn click_heading(&self, width: f32, title: &str) -> Frame {
        let at = self
            .frame(width, vec![])
            .texts
            .iter()
            .find(|t| t.0 == title.to_uppercase())
            .unwrap()
            .1
            + egui::vec2(8.0, 4.0);
        let button = |pressed| egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: Default::default(),
        };
        self.frame(width, vec![egui::Event::PointerMoved(at)]);
        self.frame(width, vec![button(true), button(false)]);
        self.frame(width, vec![])
    }
}

#[test]
fn each_row_folds_by_its_heading_and_the_window_follows() {
    let rig = Rig::new();
    let open = rig.frame(PANEL_WIDTH, vec![]);
    assert_eq!(
        open.commands.last(),
        Some(&egui::ViewportCommand::InnerSize(wrapper_window_size(
            open.wanted
        ))),
        "the first frame fits the window to the open rows"
    );
    // Row 1 by its heading.
    let row1 = rig.click_heading(PANEL_WIDTH, "Tonal balance");
    assert!(row1.wanted.y < open.wanted.y - 150.0, "{:?}", row1.wanted);
    // Folded, the canvas and its pills are gone; row 2, with its own Reset pill, stays.
    assert!(!row1.texts.iter().any(|t| t.0 == "COARSE"));
    assert!(row1.texts.iter().any(|t| t.0 == "RESET"));
    assert!(row1.texts.iter().any(|t| t.0 == "STEREO"));
    let size = wrapper_window_size(row1.wanted);
    let sent = rig.frame(PANEL_WIDTH, vec![]).commands;
    assert!(sent.is_empty(), "nothing is sent while nothing changes");
    let again = rig.click_heading(PANEL_WIDTH, "Tonal balance");
    assert_eq!(again.wanted, open.wanted);
    // Row 2 by its first pane's heading: its second pane goes with it.
    let row2 = rig.click_heading(PANEL_WIDTH, "Stereo");
    assert!(row2.wanted.y < open.wanted.y - 50.0, "{:?}", row2.wanted);
    assert!(!row2.texts.iter().any(|t| t.0 == "LOUDNESS"));
    assert!(row2.texts.iter().any(|t| t.0 == "COARSE"));
    assert!(row2.texts.iter().any(|t| t.0 == "STEREO · LOUDNESS"));
    assert!(size.y < wrapper_window_size(open.wanted).y);
}

#[test]
fn the_window_resizes_in_width_only_from_640() {
    let rig = Rig::new();
    let narrow = rig.frame(PANEL_WIDTH, vec![]);
    let size = wrapper_window_size(narrow.wanted);
    assert_eq!(size.x, PANEL_WIDTH + 2.0 * CENTRAL_PANEL_MARGIN);
    // Height pinned by min and max, width free from the design width up.
    assert!(narrow
        .commands
        .contains(&egui::ViewportCommand::MinInnerSize(size)));
    assert!(narrow
        .commands
        .contains(&egui::ViewportCommand::MaxInnerSize(egui::vec2(
            MAX_WRAPPER_WIDTH,
            size.y
        ))));
    // Wider, the panes and the canvas stretch, the height wanted is the same, nothing is sent.
    let wide = rig.frame(900.0, vec![]);
    assert_eq!(wide.wanted, narrow.wanted);
    assert!(wide.commands.is_empty());
    assert!(
        (wide.widest - narrow.widest - 260.0).abs() < 1.0,
        "{} -> {}",
        narrow.widest,
        wide.widest
    );
    assert_eq!(
        dedicated_effect_window_size(effects::BundledEffectKind::MeterBridge).resize,
        PanelResize::Width
    );
}

#[test]
fn the_four_window_sizes() {
    let rig = Rig::new();
    let open = rig.frame(PANEL_WIDTH, vec![]).wanted;
    assert_eq!(open, measure_panel_size());
    let tonal_folded = rig.click_heading(PANEL_WIDTH, "Tonal balance").wanted;
    rig.click_heading(PANEL_WIDTH, "Tonal balance");
    let lower_folded = rig.click_heading(PANEL_WIDTH, "Stereo").wanted;
    rig.click_heading(PANEL_WIDTH, "Stereo · Loudness");
    let channels_folded = rig.click_heading(PANEL_WIDTH, "Channels").wanted;
    for (what, content) in [
        ("all open", open),
        ("tonal folded", tonal_folded),
        ("stereo and loudness folded", lower_folded),
        ("channels folded", channels_folded),
    ] {
        let window = wrapper_window_size(content);
        println!("meter bridge {what}: content {content:?}, window {window:?}");
    }
    assert_eq!(
        wrapper_window_size(open).x,
        PANEL_WIDTH + 2.0 * CENTRAL_PANEL_MARGIN
    );
    assert!(tonal_folded.y < open.y && lower_folded.y < open.y && channels_folded.y < open.y);
}

#[test]
fn the_channels_row_starts_open_and_the_window_shrinks_by_its_height_when_folded() {
    let rig = Rig::new();
    let open = rig.frame(PANEL_WIDTH, vec![]);
    assert_eq!(open.wanted, measure_panel_size());
    assert!(open.texts.iter().any(|t| t.0 == "LEAD"));
    let folded = rig.click_heading(PANEL_WIDTH, "Channels");
    assert!(!folded.texts.iter().any(|t| t.0 == "LEAD"));
    let shrank = open.wanted.y - folded.wanted.y;
    assert!((88.0..140.0).contains(&shrank), "{shrank}");
}

#[test]
fn a_folded_row_builds_no_list() {
    let rig = Rig::new();
    rig.frame(PANEL_WIDTH, vec![]);
    assert!(rig.built.get() > 0);
    rig.click_heading(PANEL_WIDTH, "Channels");
    rig.built.set(0);
    rig.frame(PANEL_WIDTH, vec![]);
    assert_eq!(rig.built.get(), 0);
}

#[test]
fn the_rows_run_channels_tonal_balance_stereo_and_loudness_and_the_third_folds_as_one() {
    let rig = Rig::new();
    let open = rig.frame(PANEL_WIDTH, vec![]);
    let y = |f: &Frame, title: &str| f.at(title).y;
    assert!(y(&open, "Channels") < y(&open, "Tonal balance"));
    assert!(y(&open, "Tonal balance") < y(&open, "Stereo"));
    assert_eq!(y(&open, "Stereo"), y(&open, "Loudness"));
    let tonal_width = open.pane_of("Tonal balance").width();
    // Either heading folds the row to one heading as wide as the Tonal pane, and that opens it.
    for heading in ["Loudness", "Stereo"] {
        let folded = rig.click_heading(PANEL_WIDTH, heading);
        assert!(!folded.texts.iter().any(|t| t.0 == "LOUDNESS"), "{heading}");
        let width = folded.pane_of("Stereo · Loudness").width();
        assert!((width - tonal_width).abs() < 0.5, "{heading}: {width}");
        let reopened = rig.click_heading(PANEL_WIDTH, "Stereo · Loudness");
        assert!(
            reopened.texts.iter().any(|t| t.0 == "LOUDNESS"),
            "{heading}"
        );
        assert!(reopened.pane_of("Loudness").width() < tonal_width - 100.0);
    }
}

#[test]
fn a_reopened_window_is_fitted_to_the_rows_as_they_are_folded() {
    let rig = Rig::new();
    let mut placements = WindowPlacements::default();
    // One frame of the real effect window: the sizes it sent and where each text starts.
    let mut frame = |show: bool, events: Vec<egui::Event>| {
        rig.slot.show_editor.store(show, Ordering::Relaxed);
        let input = egui::RawInput {
            events,
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(900.0, 1200.0),
            )),
            ..Default::default()
        };
        let out = crate::headless_frame::run_frame(&rig.ctx, input, |ui| {
            let ctx = &ui.ctx().clone();
            let _ = draw_effect_editor_window(
                ctx,
                &rig.slot,
                RATE,
                120.0,
                0,
                crate::span_edit::SnapGrid::new(4, crate::time_signature::TimeSignature::COMMON),
                None,
                Some(crate::RouteTarget::Master),
                effect_owner_accent(None, &ctx.global_style().visuals),
                &SourcePicks::default(),
                &mut placements,
                &PluginFacts::default(),
                None,
                EffectWindowKeys::default(),
                false,
            );
        });
        let sent: Vec<egui::Vec2> = out
            .viewport_output
            .values()
            .flat_map(|v| v.commands.iter())
            .filter_map(|c| match c {
                egui::ViewportCommand::InnerSize(size) => Some(*size),
                _ => None,
            })
            .collect();
        let mut channels = None;
        for s in &out.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text().eq_ignore_ascii_case("channels") {
                        channels = Some(t.pos);
                    }
                }
            });
        }
        (sent, channels)
    };
    let (first, _) = frame(true, vec![]);
    assert_eq!(first.len(), 1, "the first frame fits the window: {first:?}");
    let (_, channels) = frame(true, vec![]);
    let at = channels.expect("the Channels heading") + egui::vec2(8.0, 4.0);
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    frame(true, vec![egui::Event::PointerMoved(at)]);
    frame(true, vec![button(true), button(false)]);
    let (folded, _) = frame(true, vec![]);
    assert_eq!(folded.len(), 1, "folding sends the new size: {folded:?}");
    assert!(folded[0].y < first[0].y);
    assert!(frame(false, vec![]).0.is_empty());
    assert_eq!(
        frame(true, vec![]).0,
        folded,
        "the reopened window is refitted"
    );
}
