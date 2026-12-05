use super::*;
use crate::effects::{SpectrumTap, TapLayout};
use crate::meter_bridge::Resolution;

const RATE: u32 = 48_000;
const SONG: egui::Color32 = egui::Color32::from_rgb(10, 200, 30);
const REFERENCE: egui::Color32 = egui::Color32::from_rgb(220, 40, 160);

/// A Bridge slot and its pair tap.
fn bridge_slot() -> (Arc<effects::EffectSlot>, Arc<SpectrumTap>) {
    let tap = SpectrumTap::new(TapLayout::StereoPair);
    let source = crate::plugin_source::PluginSource::clap(
        std::path::Path::new(""),
        crate::BUNDLED_METER_BRIDGE_ID,
    );
    let slot = effects::EffectSlot::new(
        "Slim Meter Bridge".to_string(),
        source,
        Vec::new(),
        Box::new(effects::NoopEffect),
        Some(tap.clone()),
    );
    (slot, tap)
}

/// One second of a 1 kHz tone on the song and, when `reference`, half as loud on the second
/// input, drained with the panel marked as shown.
fn fed_slot(reference: bool) -> Arc<effects::EffectSlot> {
    let (slot, tap) = bridge_slot();
    let tone = |amp: f32| -> Vec<f32> {
        (0..RATE as usize)
            .flat_map(|i| {
                let v = amp * (std::f32::consts::TAU * 1000.0 * i as f32 / RATE as f32).sin();
                [v, v]
            })
            .collect()
    };
    let main = tone(0.5);
    let second = tone(0.25);
    for (chunk, side) in main.chunks(1024).zip(second.chunks(1024)) {
        tap.capture_pre(chunk, 2);
        tap.capture_sidechain(reference.then_some(side), chunk.len() / 2, 2);
        tap.push_post(chunk, 2);
        let bridge = slot.bridge.as_ref().unwrap();
        bridge.mark_viewed(RATE);
        bridge.drain(&tap, RATE);
    }
    slot
}

fn view_of(slot: &effects::EffectSlot, reference: bool, mode: TonalMode) -> MeterBridgeView {
    let look = reference.then(|| ReferenceLook {
        name: "Master ref".into(),
        colour: REFERENCE,
    });
    meter_bridge_view(slot, mode, SONG, look).expect("a Bridge")
}

/// The solid colours of every polyline drawn.
fn curve_colours(shapes: &[egui::epaint::ClippedShape]) -> Vec<egui::Color32> {
    let mut colours = Vec::new();
    for s in shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Path(p) = shape {
                if let egui::epaint::ColorMode::Solid(c) = p.stroke.color {
                    colours.push(c);
                }
            }
        });
    }
    colours
}

fn draw(view: &MeterBridgeView) -> (Option<MeterBridgeAction>, Vec<egui::Color32>) {
    let ctx = crate::fonts::context();
    let mut action = None;
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            action = draw_meter_bridge(ui, view, &Vec::new);
        });
    });
    (action, curve_colours(&out.shapes))
}

#[test]
fn the_song_is_drawn_in_the_selection_colour_and_the_reference_in_its_track_colour() {
    let slot = fed_slot(true);
    let view = view_of(&slot, true, TonalMode::default());
    assert!(view.tonal.is_some());
    let (_, colours) = draw(&view);
    assert!(colours.contains(&SONG), "{colours:?}");
    assert!(colours.contains(&REFERENCE), "{colours:?}");
    // The song is drawn last, on top.
    let last = |c| colours.iter().rposition(|x| *x == c).unwrap();
    assert!(last(SONG) > last(REFERENCE));
}

#[test]
fn no_second_input_draws_one_curve() {
    let slot = fed_slot(false);
    let view = view_of(
        &slot,
        false,
        TonalMode {
            difference: true,
            ..Default::default()
        },
    );
    let (_, colours) = draw(&view);
    assert_eq!(
        colours.iter().filter(|c| **c == SONG).count(),
        1,
        "{colours:?}"
    );
    assert!(!colours.contains(&REFERENCE));
    // Difference needs a reference: asked without one, the song's own curve still shows.
    let with_reference = view_of(
        &fed_slot(true),
        true,
        TonalMode {
            difference: true,
            ..Default::default()
        },
    );
    let (_, colours) = draw(&with_reference);
    assert!(
        !colours.contains(&SONG) && !colours.contains(&REFERENCE),
        "{colours:?}"
    );
}

#[test]
fn a_reset_action_clears_the_view_and_the_view_has_the_resolutions_bands() {
    let slot = fed_slot(true);
    let view = view_of(&slot, true, TonalMode::default());
    assert!(view
        .tonal
        .as_ref()
        .is_some_and(|c| c.song.len() == Resolution::Coarse.bands()));
    apply_meter_bridge_action(&slot, MeterBridgeAction::Reset);
    assert!(meter_bridge_view(&slot, TonalMode::default(), SONG, None)
        .unwrap()
        .tonal
        .is_none());
}

#[test]
fn a_slot_that_is_no_bridge_has_no_view() {
    let slot = crate::ui::panel_probe::probe_effect_slot("Fx", Vec::new());
    assert!(meter_bridge_view(&slot, TonalMode::default(), SONG, None).is_none());
}

/// `fed_slot`'s tone, the same on both inputs.
fn same_on_both_sides() -> Arc<effects::EffectSlot> {
    let (slot, tap) = bridge_slot();
    let bridge = slot.bridge.as_ref().unwrap();
    for _ in 0..8 {
        let second: Vec<f32> = (0..RATE as usize)
            .flat_map(|i| {
                let v = 0.3 * (std::f32::consts::TAU * 1000.0 * i as f32 / RATE as f32).sin();
                [v, v]
            })
            .collect();
        for chunk in second.chunks(1024) {
            tap.capture_pre(chunk, 2);
            tap.capture_sidechain(Some(chunk), chunk.len() / 2, 2);
            tap.push_post(chunk, 2);
            bridge.drain(&tap, RATE);
        }
    }
    slot
}

#[test]
fn the_same_file_on_both_sides_gives_identical_values_and_a_0_0_lu_difference() {
    let slot = same_on_both_sides();
    let view = view_of(&slot, true, TonalMode::default());
    assert_eq!(view.loudness.song, view.loudness.reference);
    assert!(view.loudness.song.integrated.is_some());
    let lines = loudness_pane::difference_lines(&view.loudness);
    assert_eq!(lines.len(), 2, "{lines:?}");
    assert!(lines.iter().all(|l| l.contains("0.0 LU")), "{lines:?}");
}

#[test]
fn the_difference_line_reads_louder_and_quieter_with_the_right_sign() {
    let side = |short_term, integrated| crate::meter_bridge::SideReadings {
        short_term: Some(short_term),
        integrated: Some(integrated),
        ..Default::default()
    };
    let lines = |song, reference| {
        loudness_pane::difference_lines(&LoudnessReadings {
            song,
            reference,
            incomplete: false,
        })
    };
    let louder = lines(side(-14.0, -14.0), side(-11.5, -12.0));
    assert!(louder[0].contains("2.5 LU louder"), "{louder:?}");
    assert!(louder[1].contains("2.0 LU louder"), "{louder:?}");
    let quieter = lines(side(-10.0, -10.0), side(-12.3, -9.0));
    assert!(quieter[0].contains("2.3 LU quieter"), "{quieter:?}");
    assert!(quieter[1].contains("1.0 LU louder"), "{quieter:?}");
    // Nothing to compare with: no line.
    assert!(lines(side(-10.0, -10.0), Default::default()).is_empty());
}

#[test]
fn no_reference_shows_dashes_on_the_reference_side() {
    // The second input carried a tone, but no reference is picked: its column reads dashes.
    let slot = fed_slot(true);
    let view = view_of(&slot, false, TonalMode::default());
    assert_eq!(view.loudness.reference, Default::default());
    assert_eq!(
        loudness_pane::reading_text(view.loudness.reference.momentary, "LUFS"),
        "–"
    );
    assert!(view.loudness.song.momentary.is_some());
    assert_eq!(view.sides().count(), 1);
    // Drawn, no number sits in the reference column: every value text is the song's or a dash.
    let ctx = crate::fonts::context();
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_meter_bridge(ui, &view, &Vec::new);
        });
    });
    let mut texts = Vec::new();
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
            if let egui::Shape::Text(t) = shape {
                texts.push(t.galley.text().to_string());
            }
        });
    }
    let dashes = texts.iter().filter(|t| t.as_str() == "–").count();
    let numbers = texts
        .iter()
        .filter(|t| t.ends_with(" LUFS") || t.ends_with(" dB"))
        .count();
    assert!(dashes >= 8, "{texts:?}");
    assert!(numbers <= 4, "the song's own readings only: {texts:?}");
}

#[test]
fn row_2_folded_reads_stereo_and_loudness() {
    let slot = fed_slot(true);
    let view = view_of(&slot, true, TonalMode::default());
    let ctx = crate::fonts::context();
    let texts = |out: &egui::FullOutput| {
        let mut texts = Vec::new();
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| {
                if let egui::Shape::Text(t) = shape {
                    texts.push((t.galley.text().to_uppercase(), t.pos));
                }
            });
        }
        texts
    };
    let frame = |events: Vec<egui::Event>| {
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(
                egui::pos2(0.0, 0.0),
                egui::vec2(800.0, 900.0),
            )),
            events,
            ..Default::default()
        };
        crate::headless_frame::run_frame(&ctx, input, |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_meter_bridge(ui, &view, &Vec::new);
            });
        })
    };
    let open = texts(&frame(Vec::new()));
    assert!(open.iter().any(|(t, _)| t == "STEREO"));
    assert!(!open.iter().any(|(t, _)| t == "STEREO · LOUDNESS"));
    let heading = open.iter().find(|(t, _)| t == "STEREO").unwrap().1;
    let at = heading + egui::vec2(6.0, 6.0);
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: Default::default(),
    };
    frame(vec![egui::Event::PointerMoved(at)]);
    frame(vec![button(true)]);
    frame(vec![button(false)]);
    let folded = texts(&frame(Vec::new()));
    assert!(
        folded.iter().any(|(t, _)| t == "STEREO · LOUDNESS"),
        "{folded:?}"
    );
    assert!(!folded.iter().any(|(t, _)| t == "LOUDNESS"));
}

#[test]
fn the_loudness_columns_spread_over_the_pane_and_short_term_heads_the_bars() {
    let slot = fed_slot(true);
    let view = view_of(&slot, true, TonalMode::default());
    let ctx = crate::fonts::context();
    let input = egui::RawInput {
        screen_rect: Some(egui::Rect::from_min_size(
            egui::Pos2::ZERO,
            egui::vec2(800.0, 900.0),
        )),
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_meter_bridge(ui, &view, &Vec::new);
        });
    });
    let (mut texts, mut fills) = (Vec::new(), Vec::new());
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| match shape {
            egui::Shape::Text(t) => texts.push((
                t.galley.text().to_string(),
                egui::Rect::from_min_size(t.pos, t.galley.size()),
            )),
            egui::Shape::Rect(r) => fills.push(r.rect),
            _ => {}
        });
    }
    let rects = |name: &str| -> Vec<egui::Rect> {
        texts.iter().filter(|t| t.0 == name).map(|t| t.1).collect()
    };
    // The last: the Tonal pane's legend also names the song and the reference.
    let rect = |name: &str| *rects(name).last().unwrap();
    let song = rect("Song");
    let reference = rect("Master ref");
    // The label "Short-term" is the left one, the heading the right one.
    let heading = rects("Short-term")
        .into_iter()
        .max_by(|a, b| a.left().total_cmp(&b.left()))
        .unwrap();
    let label = rect("Momentary");
    let bars: Vec<_> = fills
        .iter()
        .filter(|r| (r.width(), r.height()) == (16.0, 88.0))
        .collect();
    assert_eq!(bars.len(), 2, "{fills:?}");
    let values = |c: &egui::Rect| {
        texts
            .iter()
            .filter(|t| t.0.ends_with(" LUFS") && (t.1.right() - c.right()).abs() < 0.5)
            .map(|t| t.1.left())
            .fold(f32::MAX, f32::min)
    };
    // Left to right: labels, song, reference, meters; the values end where their headings do.
    assert!(label.right() < values(&song), "{label:?} {song:?}");
    assert!(song.right() < values(&reference), "{song:?} {reference:?}");
    assert!(reference.right() < bars[0].left());
    let (bars_left, bars_right) = (
        bars[0].left().min(bars[1].left()),
        bars[0].right().max(bars[1].right()),
    );
    println!("loudness: label {label:?} song {song:?} reference {reference:?} heading {heading:?} bars {bars_left}..{bars_right}");
    assert!((heading.center().x - (bars_left + bars_right) / 2.0).abs() < 1.0);
    assert!((heading.center().y - song.center().y).abs() < 1.0);
    // The Reset pill ends the meters column at the pane's inner right edge.
    let smallest_around = |at: egui::Pos2| {
        *fills
            .iter()
            .filter(|r| r.contains(at))
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .unwrap()
    };
    let pill = smallest_around(rect("Reset").center());
    let pane = smallest_around(rect("LOUDNESS").min + egui::vec2(2.0, 2.0));
    let slack = pane.right() - pill.right();
    println!("pane {pane:?} pill {pill:?}");
    assert!(
        (0.0..=crate::ui::widgets::pane_horizontal_margins()).contains(&slack),
        "{slack}"
    );
}
