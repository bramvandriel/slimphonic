//! What the bundled plugins' panels measure themselves with: a synthetic
//! control list mirroring the plugin's params (`probe_controls`), a
//! throwaway `EffectSlot` around it (`probe_effect_slot`), and a headless
//! frame to lay the real panel out in once (`probe_frame`,
//! `measure_once`). `StyleGuideAndTips.md` section 2: measure, don't
//! guess.

use std::sync::{Arc, Mutex};

use eframe::egui;

use crate::effects;
use crate::lock::LockIgnorePoison;

/// A small pad on a measured size: egui's float slack could otherwise
/// leave the window a fraction short and trigger scrollbars.
pub(crate) const MEASURED_SIZE_SAFETY_MARGIN: f32 = 4.0;

/// One control per `(name, min, max, default)`, each at its default.
pub(crate) fn probe_controls_from<S: Into<String>>(
    specs: impl IntoIterator<Item = (S, f32, f32, f32)>,
) -> Vec<effects::EffectControl> {
    specs
        .into_iter()
        .map(|(name, min, max, default)| {
            effects::EffectControl::new(
                name.into(),
                Arc::new(crate::atomic_value::AtomicF32::new(default)),
                min,
                max,
                default,
            )
        })
        .collect()
}

/// An `EffectSlot` named `name` around `controls` and an
/// `effects::NoopEffect`, so a probe can call a panel's real
/// `draw_panel`.
pub(crate) fn probe_effect_slot(
    name: &str,
    controls: Vec<effects::EffectControl>,
) -> Arc<effects::EffectSlot> {
    slot_with_tap(name, controls, None)
}

/// `probe_effect_slot` with a spectrum tap of `layout`, as the app makes a dynamics panel's slot,
/// so the level display is drawn.
#[cfg(test)]
pub(crate) fn probe_tapped_slot(
    name: &str,
    controls: Vec<effects::EffectControl>,
    layout: effects::TapLayout,
) -> Arc<effects::EffectSlot> {
    slot_with_tap(name, controls, Some(effects::SpectrumTap::new(layout)))
}

fn slot_with_tap(
    name: &str,
    controls: Vec<effects::EffectControl>,
    tap: Option<Arc<effects::SpectrumTap>>,
) -> Arc<effects::EffectSlot> {
    effects::EffectSlot::new(
        name.to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        controls,
        Box::new(effects::NoopEffect),
        tap,
    )
}

/// An `InstrumentHandle` named `name` for bundled plugin `plugin_id`
/// around `controls`, for measuring and testing a panel: a measure never
/// gets a live handle (`docs/ui-lessons.md` lesson 14).
pub(crate) fn probe_instrument_handle(
    plugin_id: &str,
    name: &str,
    controls: Vec<effects::EffectControl>,
) -> Arc<crate::InstrumentHandle> {
    Arc::new(crate::InstrumentHandle {
        source: crate::plugin_source::PluginSource::clap(std::path::Path::new(""), plugin_id),
        display_name: name.to_string(),
        controls,
        sample_path: std::sync::Mutex::new(None),
        bar: Default::default(),
    })
}

/// Added to a panel's widget-id salt for an invisible probe pass drawn in
/// the same frame as the real one, so the two never share widget ids
/// (`StyleGuideAndTips.md` section 3).
pub(crate) const PROBE_SALT: usize = 0x9E37_79B9;

/// An invisible child of `ui` over its remaining space (real layout, no
/// paint), for measuring part of a panel in the frame it's drawn. Draw
/// into it with the panel's salt plus `PROBE_SALT`. `id_salt` keeps
/// several probes' children apart.
pub(crate) fn invisible_probe(ui: &mut egui::Ui, id_salt: impl std::hash::Hash) -> egui::Ui {
    ui.new_child(
        egui::UiBuilder::new()
            .id_salt(id_salt)
            .max_rect(ui.available_rect_before_wrap())
            .invisible(),
    )
}

/// Runs `draw` in one fresh headless frame (a default `Context`, a
/// `CentralPanel`) and returns what it returns.
pub(crate) fn probe_frame<R>(draw: impl FnOnce(&mut egui::Ui) -> R) -> R {
    probe_frame_in(crate::fonts::context(), draw)
}

/// `probe_frame` with `style`, for a panel measuring with the style it's
/// drawn in.
pub(crate) fn probe_frame_styled<R>(
    style: impl Into<std::sync::Arc<egui::Style>>,
    draw: impl FnOnce(&mut egui::Ui) -> R,
) -> R {
    let ctx = crate::fonts::context();
    ctx.set_global_style(style);
    probe_frame_in(ctx, draw)
}

pub(crate) fn probe_frame_in<R>(ctx: egui::Context, draw: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let mut draw = Some(draw);
    let mut out = None;
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            if let Some(draw) = draw.take() {
                out = Some(draw(ui));
            }
        });
    });
    out.expect("the probe frame ran its panel")
}

/// A panel's measured value kept per display scale (`fonts::probe_pixels_per_point`) and,
/// for a panel whose layout also depends on something (`K`: a Groovebox's rows and length), per
/// key: the layout changes with the scale, so a value measured at one scale is wrong at another.
pub(crate) struct PerScale<T, K = ()>(Mutex<Vec<(u32, K, T)>>);

impl<T: Clone, K: PartialEq + Copy> PerScale<T, K> {
    pub(crate) const fn new() -> Self {
        Self(Mutex::new(Vec::new()))
    }

    /// The value for `key` at `scale`; `make` runs on the first ask for that pair (never under
    /// the lock, so it may itself measure).
    pub(crate) fn get_or_measure(&self, scale: f32, key: K, make: impl FnOnce() -> T) -> T {
        let bits = scale.to_bits();
        let found = self
            .0
            .lock_ignore_poison()
            .iter()
            .find(|e| e.0 == bits && e.1 == key)
            .map(|e| e.2.clone());
        found.unwrap_or_else(|| {
            let value = make();
            self.0.lock_ignore_poison().push((bits, key, value.clone()));
            value
        })
    }
}

/// A measured size or length that takes the safety margin.
pub(crate) trait SafetyMargin {
    fn with_margin(self) -> Self;
}

impl SafetyMargin for egui::Vec2 {
    fn with_margin(self) -> Self {
        self + egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN)
    }
}

impl SafetyMargin for f32 {
    fn with_margin(self) -> Self {
        self + MEASURED_SIZE_SAFETY_MARGIN
    }
}

impl<T: Clone> PerScale<T> {
    /// The value for the current scale; `make` runs on the first ask at that scale.
    pub(crate) fn get_or_make(&self, make: impl FnOnce() -> T) -> T {
        self.get_or_measure(crate::fonts::probe_pixels_per_point(), (), make)
    }
}

impl<T: Clone + SafetyMargin> PerScale<T> {
    /// `probe_frame` at the current scale, once per scale, plus the safety margin: the one
    /// place a measured panel size gets it.
    pub(crate) fn measure(&self, draw: impl FnOnce(&mut egui::Ui) -> T) -> T {
        self.get_or_make(|| probe_frame(draw).with_margin())
    }
}

/// Draws `draw` in one headless frame and checks every pane heading's
/// rule fits inside its pane (`widgets::assert_heading_rules_fit_their_
/// panes`, against `accent`, or the default theme's accent); returns how
/// many rules there are.
#[cfg(test)]
pub(crate) fn heading_rules_in(
    accent: Option<egui::Color32>,
    mut draw: impl FnMut(&mut egui::Ui),
) -> usize {
    let ctx = crate::fonts::context();
    // Every pass draws: a panel may ask egui for a second (sizing) pass,
    // and the shapes are the last pass's.
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| draw(ui));
    });
    let accent = accent.unwrap_or(ctx.global_style().visuals.selection.bg_fill);
    crate::ui::widgets::assert_heading_rules_fit_their_panes(&out.shapes, accent)
}

/// Every shape `draw` paints in one headless frame (the last pass's),
/// flattened out of their clip rects.
#[cfg(test)]
pub(crate) fn painted_shapes(mut draw: impl FnMut(&mut egui::Ui)) -> Vec<egui::Shape> {
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| draw(ui));
    });
    out.shapes
        .into_iter()
        .map(|clipped| clipped.shape)
        .collect()
}

/// Asserts `draw` paints at least `at_least` pills (rects `PILL_HEIGHT`
/// tall) in one headless frame and none of them with a border: every
/// panel's pills are the standard borderless `button_pill` look.
#[cfg(test)]
pub(crate) fn assert_pills_are_borderless(at_least: usize, draw: impl FnMut(&mut egui::Ui)) {
    let mut pills = Vec::new();
    for shape in painted_shapes(draw) {
        walk(&shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if r.rect.height() == crate::ui::widgets::PILL_HEIGHT {
                    pills.push(r.clone());
                }
            }
        });
    }
    let bordered: Vec<_> = pills.iter().filter(|r| r.stroke.width > 0.0).collect();
    assert!(bordered.is_empty(), "bordered pills: {bordered:?}");
    assert!(
        pills.len() >= at_least,
        "{} pills, expected at least {at_least}",
        pills.len()
    );
}

/// Asserts that every control in `probe` exists, by name, on the bundled
/// plugin `plugin_name` (instantiated for real through the CLAP host)
/// with the same range and default: a panel's measured size and its
/// tests are only as good as its probe's likeness to the plugin.
/// Reports every mismatch at once. Skips, loudly, when the plugin isn't
/// built.
#[cfg(test)]
pub(crate) fn assert_probe_matches_bundled_plugin(
    plugin_name: &str,
    probe: &[effects::EffectControl],
) {
    let Some(info) = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.name == plugin_name)
    else {
        eprintln!("skipping: {plugin_name} not found by scan_plugins");
        return;
    };
    let (_effect, real) =
        crate::clap_host::instantiate(&info, 48_000, 512).expect("hosting the bundled plugin");
    let close = |a: f32, b: f32| (a - b).abs() <= 1e-4 * a.abs().max(b.abs()).max(1.0);
    let mut mismatches = Vec::new();
    for p in probe {
        let Some(r) = real.iter().find(|r| r.name() == p.name()) else {
            mismatches.push(format!("{}: no such param on the plugin", p.name()));
            continue;
        };
        for (what, probe_value, real_value) in [
            ("min", p.min(), r.min()),
            ("max", p.max(), r.max()),
            ("default", p.default(), r.default()),
        ] {
            if !close(probe_value, real_value) {
                mismatches.push(format!(
                    "{}: {what} is {probe_value} in the probe, {real_value} on the plugin",
                    p.name()
                ));
            }
        }
    }
    assert!(
        mismatches.is_empty(),
        "{plugin_name}'s panel probe differs from the plugin:\n{}",
        mismatches.join("\n")
    );
}

// Test support: finding what a panel painted.

#[cfg(test)]
pub(crate) fn walk<'a>(shape: &'a egui::Shape, f: &mut impl FnMut(&'a egui::Shape)) {
    match shape {
        egui::Shape::Vec(v) => v.iter().for_each(|s| walk(s, f)),
        other => f(other),
    }
}

/// The rect of the text shape whose text is exactly `text`.
#[cfg(test)]
pub(crate) fn find_text(shapes: &[egui::epaint::ClippedShape], text: &str) -> Option<egui::Rect> {
    let mut found = None;
    for s in shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == text {
                    // A centred label's galley rect starts left of the shape's position.
                    found = Some(t.galley.rect.translate(t.pos.to_vec2()));
                }
            }
        });
    }
    found
}

/// How many white keys a strip painted lit (not greyed toward the panel colour).
#[cfg(test)]
pub(crate) fn lit_white_keys(shapes: &[egui::epaint::ClippedShape]) -> usize {
    let mut lit = 0;
    for s in shapes {
        walk(&s.shape, &mut |shape| {
            if matches!(shape, egui::Shape::Rect(r) if r.fill == crate::ui::widgets::WHITE_KEY) {
                lit += 1;
            }
        });
    }
    lit
}

/// Every colour a shape strokes or fills with.
#[cfg(test)]
pub(crate) fn shape_colours(shape: &egui::Shape) -> Vec<egui::Color32> {
    let solid = |color: egui::epaint::ColorMode, width: f32| match color {
        egui::epaint::ColorMode::Solid(c) if width > 0.0 => vec![c],
        _ => vec![],
    };
    match shape {
        egui::Shape::LineSegment { stroke, .. } => {
            solid(egui::epaint::ColorMode::Solid(stroke.color), stroke.width)
        }
        egui::Shape::Path(p) => {
            [solid(p.stroke.color.clone(), p.stroke.width), vec![p.fill]].concat()
        }
        egui::Shape::Circle(c) => vec![c.fill, c.stroke.color],
        egui::Shape::Rect(r) => vec![r.fill, r.stroke.color],
        egui::Shape::Text(t) => t
            .galley
            .job
            .sections
            .iter()
            .map(|s| s.format.color)
            .chain([t.fallback_color])
            .collect(),
        _ => vec![],
    }
}

/// The accent [`accent_frame`] puts in `selection.bg_fill`: a colour no
/// theme uses, so any shape painted in it (or its hover tint) is the
/// accent.
#[cfg(test)]
pub(crate) const PROBE_ACCENT: egui::Color32 = egui::Color32::from_rgb(250, 10, 200);

/// One frame of `draw` in `ctx` with `events`, [`PROBE_ACCENT`] in
/// `selection.bg_fill` as a plugin panel has its accent.
#[cfg(test)]
pub(crate) fn accent_frame(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    draw: &mut impl FnMut(&mut egui::Ui),
) -> egui::FullOutput {
    crate::headless_frame::run_frame(
        ctx,
        egui::RawInput {
            events,
            ..Default::default()
        },
        |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                ui.visuals_mut().selection.bg_fill = PROBE_ACCENT;
                draw(ui);
            });
        },
    )
}

/// Hovers `at` and clicks it, a press and its release on separate
/// [`accent_frame`]s (StyleGuide 8); returns the hovered frame's shapes,
/// flattened, where an active pill under the pointer shows its hover tint.
#[cfg(test)]
pub(crate) fn hover_and_click(
    ctx: &egui::Context,
    at: egui::Pos2,
    draw: &mut impl FnMut(&mut egui::Ui),
) -> Vec<egui::Shape> {
    let button = |pressed| button_event(at, egui::PointerButton::Primary, pressed);
    let hovered = accent_frame(ctx, vec![egui::Event::PointerMoved(at)], draw);
    accent_frame(ctx, vec![button(true)], draw);
    accent_frame(ctx, vec![button(false)], draw);
    accent_frame(ctx, Vec::new(), draw);
    let mut flat = Vec::new();
    for s in &hovered.shapes {
        walk(&s.shape, &mut |shape| flat.push(shape.clone()));
    }
    flat
}

/// Whether a shape touching `rect` paints [`PROBE_ACCENT`] or its hover
/// tint (`theme::muted_accent`).
#[cfg(test)]
pub(crate) fn paints_accent_in(shapes: &[egui::Shape], rect: egui::Rect) -> bool {
    let tint = crate::theme::muted_accent(PROBE_ACCENT);
    shapes.iter().any(|shape| {
        shape.visual_bounding_rect().intersects(rect)
            && shape_colours(shape)
                .iter()
                .any(|c| *c == PROBE_ACCENT || *c == tint)
    })
}

/// The knob face (the black disc) right of `label` on the label's row.
#[cfg(test)]
pub(crate) fn knob_beside(
    shapes: &[egui::epaint::ClippedShape],
    label: egui::Rect,
) -> Option<egui::Rect> {
    let mut best: Option<egui::Rect> = None;
    for s in shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Circle(c) = shape {
                if c.fill == egui::Color32::BLACK
                    && c.center.x > label.right()
                    && (c.center.y - label.center().y).abs() < 4.0
                    && best.is_none_or(|b| c.center.x < b.center().x)
                {
                    // The nearest to the right: other panes' knobs
                    // can share the row's height.
                    best = Some(egui::Rect::from_center_size(
                        c.center,
                        egui::Vec2::splat(2.0 * c.radius),
                    ));
                }
            }
        });
    }
    best
}

/// Every text `draw` paints in one headless frame.
#[cfg(test)]
pub(crate) fn painted_texts(draw: impl FnMut(&mut egui::Ui)) -> Vec<String> {
    let mut texts = Vec::new();
    for shape in painted_shapes(draw) {
        walk(&shape, &mut |s| {
            if let egui::Shape::Text(t) = s {
                texts.push(t.galley.text().to_string());
            }
        });
    }
    texts
}

/// One frame of `draw` alone (in a central panel at the screen's corner) with `events`; returns
/// the rect of `size` at the cursor where `draw` started.
#[cfg(test)]
pub(crate) fn graph_frame(
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    size: egui::Vec2,
    mut draw: impl FnMut(&mut egui::Ui),
) -> egui::Rect {
    let screen_rect = Some(egui::Rect::from_min_size(
        egui::Pos2::ZERO,
        egui::vec2(900.0, 400.0),
    ));
    let input = egui::RawInput {
        screen_rect,
        events,
        ..Default::default()
    };
    let mut rect = egui::Rect::NOTHING;
    crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            rect = egui::Rect::from_min_size(ui.cursor().min, size);
            draw(ui);
        });
    });
    rect
}

/// `key` going down, no modifiers.
#[cfg(test)]
pub(crate) fn key_press(key: egui::Key) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed: true,
        repeat: false,
        modifiers: egui::Modifiers::NONE,
    }
}

/// A primary or secondary button event at `at`.
#[cfg(test)]
pub(crate) fn button_event(
    at: egui::Pos2,
    button: egui::PointerButton,
    pressed: bool,
) -> egui::Event {
    egui::Event::PointerButton {
        pos: at,
        button,
        pressed,
        modifiers: egui::Modifiers::NONE,
    }
}

/// One whole primary drag from `start` by `by`, a `frame` per event, through `undo`'s gesture
/// (one undo step when it changes `c`).
#[cfg(test)]
pub(crate) fn drag_through_undo(
    c: &[effects::EffectControl],
    undo: &mut crate::param_undo::ParamUndo,
    (start, by): (egui::Pos2, egui::Vec2),
    mut frame: impl FnMut(Vec<egui::Event>) -> egui::Rect,
) {
    let primary = egui::PointerButton::Primary;
    let mut frames = vec![
        (vec![egui::Event::PointerMoved(start)], false),
        (vec![button_event(start, primary, true)], true),
    ];
    for step in 1..=4 {
        let at = start + by * (step as f32 / 4.0);
        frames.push((vec![egui::Event::PointerMoved(at)], true));
    }
    frames.push((vec![button_event(start + by, primary, false)], false));
    frames.push((Vec::new(), false));
    for (now, (events, pointer_down)) in frames.into_iter().enumerate() {
        let gesture = crate::param_undo::GestureInput {
            pointer_down,
            now: now as f64,
            ..Default::default()
        };
        undo.frame(c, gesture, || {
            frame(events);
        });
    }
}

/// A panel's two Style pills over `c` (its `Style` control): a click on each picks it, and one
/// undo step goes back to the first pick. `draw` is the panel's contents at 1.0 scale.
#[cfg(test)]
pub(crate) fn assert_style_pills_pick_one_and_undo(
    c: &[effects::EffectControl],
    (first, second): (&str, &str),
    draw: impl Fn(&mut egui::Ui),
) {
    let ctx = crate::fonts::context();
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(c);
    let frame = |events| {
        let screen = egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(900.0, 400.0));
        let input = egui::RawInput {
            screen_rect: Some(screen),
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| draw(ui));
        })
        .shapes
    };
    let style = effects::find_control(c, "Style").unwrap();
    let style = || style.value.get();
    let shapes = frame(vec![]);
    for (label, want) in [(second, 1.0), (first, 0.0)] {
        let at = find_text(&shapes, label).unwrap().center();
        drag_through_undo(c, &mut undo, (at, egui::Vec2::ZERO), |events| {
            frame(events);
            egui::Rect::NOTHING
        });
        assert_eq!(style(), want, "{label}");
    }
    assert!(undo.undo(c, None));
    assert_eq!(style(), 1.0, "one step back to {second}");
}

/// A right-click at `at`, a `frame` per event.
#[cfg(test)]
pub(crate) fn secondary_click(
    at: egui::Pos2,
    mut frame: impl FnMut(Vec<egui::Event>) -> egui::Rect,
) {
    let secondary = egui::PointerButton::Secondary;
    frame(vec![egui::Event::PointerMoved(at)]);
    frame(vec![button_event(at, secondary, true)]);
    frame(vec![button_event(at, secondary, false)]);
}

#[cfg(test)]
mod per_scale_tests {
    use super::*;

    #[test]
    fn a_measurement_is_kept_per_display_scale_and_made_once() {
        let cache = PerScale::<f32>::new();
        let mut made = 0;
        let mut ask = |scale: f32| {
            cache.get_or_measure(scale, (), || {
                made += 1;
                scale * 100.0
            })
        };
        assert_eq!(ask(1.0), 100.0);
        assert_eq!(ask(1.5), 150.0, "a new scale measures again");
        assert_eq!(ask(1.0), 100.0);
        assert_eq!(made, 2, "a repeated scale is served from the cache");
    }

    #[test]
    fn a_keyed_measurement_is_kept_per_scale_and_key() {
        let cache = PerScale::<f32, u8>::new();
        let mut made = 0;
        let mut ask = |scale: f32, key: u8| {
            cache.get_or_measure(scale, key, || {
                made += 1;
                scale * f32::from(key)
            })
        };
        assert_eq!(ask(1.0, 2), 2.0);
        assert_eq!(ask(1.0, 3), 3.0, "a new key measures again");
        assert_eq!(ask(2.0, 2), 4.0, "a new scale measures again");
        assert_eq!(ask(1.0, 2), 2.0);
        assert_eq!(made, 3, "a repeated pair is served from the cache");
    }
}
