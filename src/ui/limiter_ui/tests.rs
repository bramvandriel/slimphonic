use super::*;
use crate::ui::panel_probe::{probe_frame, walk, MEASURED_SIZE_SAFETY_MARGIN};
use crate::ui::widgets::{amplitude_columns, DYNAMICS_TOP_ROW_HEIGHT};

const RATE: u32 = 48_000;

fn slot() -> Arc<effects::EffectSlot> {
    probe_effect_slot("Limiter", probe_controls())
}

/// A slot with a tap, so the overlay is drawn.
fn tapped_slot() -> Arc<effects::EffectSlot> {
    effects::EffectSlot::new(
        "Limiter".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        probe_controls(),
        Box::new(effects::NoopEffect),
        Some(effects::SpectrumTap::new(effects::TapLayout::Stereo)),
    )
}

fn run_panel(slot: &Arc<effects::EffectSlot>) -> egui::FullOutput {
    crate::headless_frame::run_frame(&crate::fonts::context(), Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_panel(ui, slot, RATE);
        });
    })
}

/// Over the ceiling the output stays at it, so the dot slides along the flat top: the same
/// height past the knee (-0.4 and 0 dB in at the default ceiling of -1), a different one at the left of the knee.
#[test]
fn the_level_dot_slides_along_the_flat_top() {
    let slot = slot();
    let dot_y = |level_db: f32| {
        slot.readouts.set_input_level_db(Some(level_db));
        let shapes = crate::ui::panel_probe::painted_shapes(|ui| {
            draw_panel(ui, &slot, RATE);
        });
        let dots: Vec<f32> = shapes
            .iter()
            .filter_map(|s| match s {
                egui::Shape::Circle(c) if c.radius == crate::ui::widgets::LEVEL_DOT_RADIUS => {
                    Some(c.center.y)
                }
                _ => None,
            })
            .collect();
        assert_eq!(dots.len(), 1, "{dots:?}");
        dots[0]
    };
    let (low, over, hot) = (dot_y(-40.0), dot_y(-0.4), dot_y(0.0));
    assert!(
        (over - hot).abs() < 0.01 && low > over + 1.0,
        "{low} {over} {hot}"
    );
}

#[test]
fn every_pill_is_borderless() {
    let slot = slot();
    crate::ui::panel_probe::assert_pills_are_borderless(4, |ui| {
        draw_panel(ui, &slot, RATE);
    });
}

#[test]
fn every_heading_rule_fits_inside_its_pane() {
    let slot = slot();
    let rules = crate::ui::panel_probe::heading_rules_in(None, |ui| {
        draw_panel(ui, &slot, RATE);
    });
    assert_eq!(rules, PANE_TITLES.len());
}

/// `probe_controls` mirrors the real plugin's params.
#[test]
fn the_probe_matches_the_bundled_plugin() {
    crate::ui::panel_probe::assert_probe_matches_bundled_plugin("Slim Limiter", &probe_controls());
}

#[test]
fn tapered_knobs_match_the_panel() {
    let slot = slot();
    crate::ui::effects_ui::assert_drawn_tapers_match_panel_formats(
        crate::BUNDLED_LIMITER_ID,
        false,
        &slot.controls,
        |ui| {
            draw_panel(ui, &slot, RATE);
        },
    );
}

/// Every rect the top row paints (they are `DYNAMICS_TOP_ROW_HEIGHT` tall).
fn top_row_rects(out: &egui::FullOutput) -> Vec<egui::Rect> {
    let mut rects = Vec::new();
    for s in &out.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Rect(r) = shape {
                if (r.rect.height() - DYNAMICS_TOP_ROW_HEIGHT).abs() < 0.01 {
                    rects.push(r.rect);
                }
            }
        });
    }
    rects
}

#[test]
fn the_limiter_panel_has_no_gain_reduction_meter() {
    let rects = top_row_rects(&run_panel(&tapped_slot()));
    let mut rects = rects;
    rects.dedup();
    assert_eq!(
        rects.len(),
        2,
        "the graph and the chart, no meter: {rects:?}"
    );
    // The graph, then one chart to the panel's right edge.
    let graph = rects
        .iter()
        .min_by(|a, b| a.left().total_cmp(&b.left()))
        .unwrap();
    let chart = rects
        .iter()
        .max_by(|a, b| a.right().total_cmp(&b.right()))
        .unwrap();
    assert!(graph.right() < chart.left(), "{graph:?} {chart:?}");
}

/// A steady sine of amplitude `a` reads -0.691 + 10 log10(a^2 / 2) LUFS
/// near 1 kHz (the K-weighting is about flat there, +0.7 dB).
#[test]
fn the_lufs_number_reads_a_sine_at_its_loudness() {
    let len = 131_000usize;
    let post: Vec<f32> = (0..len)
        .map(|i| 0.25 * (std::f32::consts::TAU * 1000.0 * i as f32 / RATE as f32).sin())
        .collect();
    let slice = effects::SpectrumSlice {
        pre: post.clone(),
        post,
        sidechain: Vec::new(),
        stereo: None,
        newest_stamp: len as u64,
    };
    let mut columns = amplitude_columns(&slice, 15 * 8192, 0, 300, None);
    columns.add_lufs(&slice, RATE);
    let expected = -0.691 + 10.0 * (0.25f32 * 0.25 / 2.0).log10() + 0.7;
    let last = columns.lufs.unwrap();
    assert!((last - expected).abs() < 0.5, "{last} vs {expected}");
}

/// The LUFS number after `seconds` of a 1 kHz tone at -23 LUFS
/// by `loudness`'s own definition (every channel the same), fed through a
/// real Stereo tap as `channels`-channel blocks, the second channel times `right_sign`.
fn tone_lufs(channels: usize, seconds: f64, right_sign: f32) -> f32 {
    let tone = |amplitude: f32, i: usize| {
        amplitude * (std::f32::consts::TAU * 1000.0 * i as f32 / RATE as f32).sin()
    };
    // The amplitude that reads -23 LUFS: measured, not derived.
    let reference = |amplitude: f32| {
        let mut meter = loudness::LoudnessMeter::new(RATE, channels);
        let samples: Vec<f32> = (0..RATE as usize * 3)
            .flat_map(|i| std::iter::repeat_n(tone(amplitude, i), channels))
            .collect();
        meter.push_interleaved(&samples);
        meter.integrated_lufs()
    };
    let amplitude = 0.1 * 10f32.powf((-23.0 - reference(0.1) as f32) / 20.0);
    let tap = effects::SpectrumTap::new(effects::TapLayout::Stereo);
    let frames = (RATE as f64 * seconds) as usize;
    for start in (0..frames).step_by(512) {
        let block: Vec<f32> = (start..(start + 512).min(frames))
            .flat_map(|i| {
                (0..channels)
                    .map(move |c| tone(amplitude, i) * if c == 1 { right_sign } else { 1.0 })
            })
            .collect();
        tap.capture_pre(&block, channels);
        tap.push_post(&block, channels);
        tap.read_since(0, 0);
    }
    let slice = tap.read_since(0, frames);
    let mut columns = amplitude_columns(&slice, 15 * 8192, 0, 300, None);
    columns.add_lufs(&slice, RATE);
    columns.lufs.unwrap()
}

#[test]
fn the_lufs_number_still_reads_minus_23_for_a_minus_23_tone() {
    let last = tone_lufs(2, 2.0, 1.0);
    assert!((last + 23.0).abs() < 0.1, "{last}");
}

/// The channels' powers add: a mono downmix of L = -R would read silence.
#[test]
fn an_anti_phase_stereo_tone_reads_its_true_loudness() {
    let last = tone_lufs(2, 2.0, -1.0);
    assert!((last + 23.0).abs() < 0.1, "{last}");
}

/// One channel counts once: the same -23 LUFS by `loudness`, no doubled power.
#[test]
fn a_mono_track_is_not_doubled() {
    let last = tone_lufs(1, 2.0, 1.0);
    assert!((last + 23.0).abs() < 0.1, "{last}");
}

/// A 6-channel buffer reads its first pair (L and R), not the mean of all.
#[test]
fn more_than_two_channels_reads_the_first_pair() {
    let tap = effects::SpectrumTap::new(effects::TapLayout::Stereo);
    let block: Vec<f32> = (0..512)
        .flat_map(|i| {
            let v = (i as f32 * 0.05).sin() * 0.5;
            [v, -v, 0.9, 0.9, 0.9, 0.9]
        })
        .collect();
    tap.capture_pre(&block, 6);
    tap.push_post(&block, 6);
    let slice = tap.read_since(0, 512);
    let stereo = slice.stereo.unwrap();
    for i in 0..512 {
        let v = (i as f32 * 0.05).sin() * 0.5;
        assert_eq!((stereo.left[i], stereo.right[i]), (v, -v));
    }
}

/// All four panes are exactly as tall as each other.
#[test]
fn every_limiter_pane_has_the_same_height() {
    probe_frame(|ui| {
        let controls = probe_controls();
        let height = lower_pane_height(ui, 1);
        let heights = [
            draw_ceiling_pane(ui, &controls, 2, height).height(),
            draw_release_pane(ui, &controls, 2, height).height(),
            draw_detect_pane(ui, &controls, 2, height).height(),
            draw_gain_pane(ui, &controls, 2, height).height(),
        ];
        for h in heights {
            assert!((h - heights[0]).abs() < 0.01, "{heights:?}");
        }
        // No pane is squeezed: each is at least its own content.
        let mut probe = pane_probe(ui);
        for natural in [
            draw_ceiling_pane(&mut probe, &controls, 3, 0.0),
            draw_release_pane(&mut probe, &controls, 3, 0.0),
            draw_detect_pane(&mut probe, &controls, 3, 0.0),
            draw_gain_pane(&mut probe, &controls, 3, 0.0),
        ] {
            assert!(natural.height() <= heights[0] + 0.01, "{natural:?}");
        }
    });
}

/// Every label the panel's pills show, widest first, fits inside the pill
/// with the room text gets (`text_breathing_room` on both sides).
#[test]
fn every_limiter_button_label_fits_its_pill() {
    probe_frame(|ui| {
        let font = egui::FontId::proportional(crate::UI_FONT_SIZE);
        let room = crate::fonts::text_breathing_room(ui.ctx(), &font);
        let groups: [&[&str]; 3] = [
            &[AUTO_LABEL],
            &[TRUE_PEAK_LABEL, DELTA_LABEL],
            &[MATCH_LABEL],
        ];
        for labels in groups {
            let width = pill_width_for(ui, labels);
            for label in labels {
                let text = ui.fonts_mut(|f| {
                    f.layout_no_wrap(label.to_string(), font.clone(), egui::Color32::WHITE)
                        .size()
                        .x
                });
                assert!(
                    text + 2.0 * room <= width + 0.01,
                    "{label}: {text} in {width}"
                );
            }
        }
    });
}

/// `measure_panel_size` is the drawn panel's size (plus the safety
/// margin): the top row over the panes.
#[test]
fn the_measured_size_is_the_drawn_panels() {
    let (drawn, lower) = probe_frame(|ui| {
        let slot = slot();
        let mut lower = egui::Vec2::ZERO;
        let rect = ui
            .scope(|ui| lower = draw_panel(ui, &slot, 48_000))
            .response
            .rect;
        (rect.size(), lower)
    });
    let measured = measure_panel_size() - egui::Vec2::splat(MEASURED_SIZE_SAFETY_MARGIN);
    assert!(
        (measured.y - drawn.y).abs() < 0.5,
        "{measured:?} vs {drawn:?}"
    );
    assert!(
        measured.x >= lower.x.max(GRAPH_SIZE.x) - 0.5,
        "{measured:?}"
    );
}

/// What the Limiter's chart painted for a tapped slot whose tap holds a
/// -6 dBFS stereo tone and whose gain ring holds a dip: the chart's frame,
/// the accent polylines and every text.
struct Chart {
    frame: egui::Rect,
    accent: Vec<Vec<egui::Pos2>>,
    texts: Vec<String>,
}

/// `dip_db` of reduction for the blocks from `dip_from` on of 60 blocks of
/// 256 frames (0 dB before), a tone fed through the Stereo tap alongside.
fn chart_with_dip(dip_db: f32, dip_from: usize) -> Chart {
    let slot = tapped_slot();
    let tap = slot.spectrum_tap.clone().expect("a tapped slot");
    // 1.6 s: 400 ms of loudness and the settling run, and more than a window.
    for block in 0..300usize {
        let samples: Vec<f32> = (0..256)
            .flat_map(|i| {
                let at = block * 256 + i;
                let v = 0.5 * (std::f32::consts::TAU * 1000.0 * at as f32 / RATE as f32).sin();
                [v, v]
            })
            .collect();
        tap.capture_pre(&samples, 2);
        tap.push_post(&samples, 2);
        let reduction = if block >= dip_from { dip_db } else { 0.0 };
        slot.readouts.push_gain(tap.frames_pushed(), reduction);
        tap.read_since(0, 0);
    }
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_panel(ui, &slot, RATE);
        });
    });
    let accent = ctx.global_style().visuals.selection.bg_fill;
    let mut chart = Chart {
        frame: egui::Rect::NOTHING,
        accent: Vec::new(),
        texts: Vec::new(),
    };
    let mut paths = Vec::new();
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut |shape| match shape {
            egui::Shape::Path(p) if p.stroke.color == egui::epaint::ColorMode::Solid(accent) => {
                paths.push(p.points.clone());
            }
            egui::Shape::Text(t) => chart.texts.push(t.galley.text().to_string()),
            egui::Shape::Rect(r)
                if (r.rect.height() - DYNAMICS_TOP_ROW_HEIGHT).abs() < 0.01
                    && r.rect.width() > GRAPH_SIZE.x + 20.0 =>
            {
                chart.frame = r.rect;
            }
            _ => {}
        });
    }
    // The graph's curve and the knobs' arcs are accent too: the chart's own are inside it.
    chart.accent = paths
        .into_iter()
        .filter(|p| p.iter().all(|pt| chart.frame.expand(1.0).contains(*pt)))
        .collect();
    chart
}

#[test]
fn the_limiter_chart_draws_the_gain_reduction_and_no_lufs_line() {
    let chart = chart_with_dip(-6.0, 150);
    assert_eq!(chart.accent.len(), 1, "one accent line: the gain reduction");
    let line = &chart.accent[0];
    let floor = WaveformOverlay::levels_with_lufs_number(RATE)
        .gain_floor_db
        .unwrap();
    let rest = crate::ui::widgets::gain_line_y(chart.frame, 0.0, floor);
    let dipped = crate::ui::widgets::gain_line_y(chart.frame, -6.0, floor);
    // The newest blocks sit on the dip, the oldest on the top edge.
    let newest = line.iter().max_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
    let oldest = line.iter().min_by(|a, b| a.x.total_cmp(&b.x)).unwrap();
    assert!((newest.y - dipped).abs() < 0.5, "{newest:?} vs {dipped}");
    assert!((oldest.y - rest).abs() < 0.5, "{oldest:?} vs {rest}");
    assert!(
        chart.texts.iter().any(|t| t.ends_with(" LUFS")),
        "{:?}",
        chart.texts
    );
}

/// A 3 dB limiter reduction is at least 20 px deep on the 150 px chart (25 px at the
/// -18 dB floor; the Compressor's -48 dB axis would give 9).
#[test]
fn a_three_db_reduction_is_clearly_visible() {
    let chart = chart_with_dip(-3.0, 150);
    let line = &chart.accent[0];
    let top = line.iter().map(|p| p.y).fold(f32::INFINITY, f32::min);
    let bottom = line.iter().map(|p| p.y).fold(f32::NEG_INFINITY, f32::max);
    assert!(bottom - top >= 20.0, "{} px", bottom - top);
}

/// One panel in one context across frames, so a click lands on what the
/// last frame drew.
struct Rig {
    ctx: egui::Context,
    slot: Arc<effects::EffectSlot>,
    time: f64,
    shapes: Vec<egui::epaint::ClippedShape>,
}

impl Rig {
    fn new() -> Self {
        let mut rig = Self {
            ctx: crate::fonts::context(),
            slot: slot(),
            time: 0.0,
            shapes: Vec::new(),
        };
        rig.frame(Vec::new());
        rig
    }

    fn frame(&mut self, events: Vec<egui::Event>) {
        self.time += 0.01;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::Pos2::ZERO,
                egui::vec2(1500.0, 1000.0),
            )),
            time: Some(self.time),
            events,
            ..Default::default()
        };
        let slot = self.slot.clone();
        let out = crate::headless_frame::run_frame(&self.ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_panel(ui, &slot, RATE);
            });
        });
        self.shapes = out.shapes;
    }

    fn button(at: egui::Pos2, pressed: bool) -> egui::Event {
        egui::Event::PointerButton {
            pos: at,
            button: egui::PointerButton::Primary,
            pressed,
            modifiers: egui::Modifiers::NONE,
        }
    }

    /// The black knob face under the lowest text reading `label`.
    fn knob_under(&self, label: &str) -> egui::Pos2 {
        let mut labels = Vec::new();
        let mut faces = Vec::new();
        for s in &self.shapes {
            walk(&s.shape, &mut |shape| match shape {
                egui::Shape::Text(t) if t.galley.text() == label => {
                    labels.push(egui::Rect::from_min_size(t.pos, t.galley.size()));
                }
                egui::Shape::Circle(c) if c.fill == egui::Color32::BLACK => faces.push(c.center),
                _ => {}
            });
        }
        let label = labels
            .into_iter()
            .max_by(|a, b| a.top().total_cmp(&b.top()));
        let label = label.unwrap_or_else(|| panic!("no {label:?} drawn"));
        faces
            .into_iter()
            .filter(|f| f.y > label.bottom())
            .min_by(|a, b| {
                (*a - label.center())
                    .length()
                    .total_cmp(&(*b - label.center()).length())
            })
            .expect("a knob under the label")
    }

    fn double_click(&mut self, at: egui::Pos2) {
        self.frame(vec![egui::Event::PointerMoved(at)]);
        for _ in 0..2 {
            self.frame(vec![Self::button(at, true)]);
            self.frame(vec![Self::button(at, false)]);
        }
        self.frame(Vec::new());
    }

    fn value(&self, name: &str) -> f32 {
        find(&self.slot.controls, name).unwrap().shown_value()
    }
}

/// The Gain pane is the panel's last: its title, Match above the Gain knob,
/// all right of the Detect pane's Link knob. Match sits in the pane, over
/// the knob as Auto does over Release's, so the panel gains no row and
/// every pane keeps one pill row over one knob floor.
#[test]
fn the_gain_pane_holds_gain_and_match() {
    let rig = Rig::new();
    let find_all = |label: &str| {
        let mut found = Vec::new();
        for s in &rig.shapes {
            walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    if t.galley.text() == label {
                        found.push(egui::Rect::from_min_size(t.pos, t.galley.size()));
                    }
                }
            });
        }
        found
    };
    let title = find_all("GAIN");
    assert_eq!(title.len(), 1, "the pane's title");
    let knob_label = find_all("Gain");
    assert_eq!(knob_label.len(), 1, "the knob's label");
    let (title, knob_label) = (title[0].top(), knob_label[0].top());
    let matched = find_all(MATCH_LABEL);
    assert_eq!(matched.len(), 1);
    assert!(title < matched[0].top() && matched[0].bottom() < knob_label);
    let link = find_all("Link")[0];
    assert!(matched[0].left() > link.right());
    // The Auto pill sits on the same row as Match.
    let auto = find_all(AUTO_LABEL)[0];
    assert!((auto.center().y - matched[0].center().y).abs() < 0.5);
}

#[test]
fn the_match_pill_toggles_the_parameter() {
    let mut rig = Rig::new();
    let mut label = None;
    for s in &rig.shapes {
        walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                if t.galley.text() == MATCH_LABEL {
                    label = Some(egui::Rect::from_min_size(t.pos, t.galley.size()).center());
                }
            }
        });
    }
    let at = label.expect("the Match pill");
    assert_eq!(rig.value("Match"), 0.0);
    for expected in [1.0, 0.0] {
        rig.frame(vec![egui::Event::PointerMoved(at)]);
        rig.frame(vec![Rig::button(at, true)]);
        rig.frame(vec![Rig::button(at, false)]);
        rig.frame(Vec::new());
        assert_eq!(rig.value("Match"), expected);
    }
}

#[test]
fn a_double_click_resets_gain() {
    let mut rig = Rig::new();
    find(&rig.slot.controls, "Gain").unwrap().value.set(9.0);
    rig.frame(Vec::new());
    assert_eq!(rig.value("Gain"), 9.0);
    let knob = rig.knob_under("Gain");
    rig.double_click(knob);
    assert_eq!(rig.value("Gain"), 0.0);
}

/// A -30 dBFS tone's input fill reaches well above the chart's floor: on the
/// 0 to -48 dB level axis it tops out about 55 px above the bottom (on the
/// reduction's -18 dB axis it would have sat on the floor).
#[test]
fn a_quiet_input_still_shows_in_the_limiter_chart() {
    let slot = tapped_slot();
    let tap = slot.spectrum_tap.clone().expect("a tapped slot");
    let tone = 10f32.powf(-30.0 / 20.0);
    for block in 0..300usize {
        let samples: Vec<f32> = (0..256)
            .flat_map(|i| {
                let at = block * 256 + i;
                let v = tone * (std::f32::consts::TAU * 1000.0 * at as f32 / RATE as f32).sin();
                [v, v]
            })
            .collect();
        tap.capture_pre(&samples, 2);
        tap.push_post(&samples, 2);
        tap.read_since(0, 0);
    }
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_panel(ui, &slot, RATE);
        });
    });
    let mut frame = egui::Rect::NOTHING;
    let mut top = f32::INFINITY;
    for clipped in &out.shapes {
        walk(&clipped.shape, &mut |shape| match shape {
            egui::Shape::Rect(r)
                if (r.rect.height() - DYNAMICS_TOP_ROW_HEIGHT).abs() < 0.01
                    && r.rect.width() > GRAPH_SIZE.x + 20.0 =>
            {
                frame = r.rect;
            }
            egui::Shape::Mesh(m) => {
                for v in &m.vertices {
                    top = top.min(v.pos.y);
                }
            }
            _ => {}
        });
    }
    let height = frame.bottom() - top;
    assert!((height - 55.0).abs() < 3.0, "{height} px above the floor");
}
