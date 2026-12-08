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
        bridge.drain(&tap, RATE, true);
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
            bridge.drain(&tap, RATE, true);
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
    assert!(texts.iter().any(|t| t == "Ref"), "{texts:?}");
    let numbers = texts
        .iter()
        .filter(|t| t.ends_with(" LUFS") || t.ends_with(" dB"))
        .count();
    assert!(dashes >= 8, "{texts:?}");
    assert!(numbers <= 4, "the song's own readings only: {texts:?}");
}

#[test]
fn the_loudness_columns_spread_over_the_pane_the_reference_is_headed_ref_and_the_legend_is_centred()
{
    let slot = fed_slot(true);
    let mut view = view_of(&slot, true, TonalMode::default());
    view.reference.as_mut().unwrap().name = "A reference track with a very long name".repeat(4);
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
        texts
            .iter()
            .filter(|t| t.0.starts_with(name))
            .map(|t| t.1)
            .collect()
    };
    // The last: the Tonal pane's legend also names the song and the reference.
    let rect = |name: &str| *rects(name).last().unwrap();
    let song = rect("Song");
    let reference = rect("Ref");
    assert_eq!(reference, rects("Ref")[0], "one heading reads Ref");
    // The meters have no heading: "Short-term" is drawn once, as a row label.
    assert_eq!(rects("Short-term").len(), 1);
    let label = rect("Momentary");
    let values = |c: &egui::Rect| {
        texts
            .iter()
            .filter(|t| t.0.ends_with(" LUFS") && (t.1.right() - c.right()).abs() < 0.5)
            .map(|t| t.1.left())
            .fold(f32::MAX, f32::min)
    };
    // Left to right: labels, song, reference, meters; the values end where their headings do,
    // and a long name stays right of the Song column.
    assert!(label.right() < values(&song), "{label:?} {song:?}");
    assert!(song.right() < values(&reference), "{song:?} {reference:?}");
    assert!(reference.left() > song.right(), "{song:?} {reference:?}");
    // The Tonal pane's legend (Song, then the reference's name, elided) is centred in the
    // space between its last control and Reset.
    let legend_song = rects("Song")[0];
    let legend_name = rects("A refer")[0];
    let pill_around = |text: &str| {
        let at = rects(text)[0].center();
        *fills
            .iter()
            .filter(|r| r.contains(at))
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .unwrap()
    };
    let gap = (
        pill_around("Difference").right(),
        pill_around("Reset").left(),
    );
    let centre = (legend_song.left() + legend_name.right()) / 2.0;
    assert!(
        (centre - (gap.0 + gap.1) / 2.0).abs() < 1.0,
        "{centre} in {gap:?}"
    );
    assert!(legend_name.right() < gap.1, "the name never pushes Reset");
    // The Reset pill sits on top of the bars and ends the column at the pane's inner right edge.
    let smallest_around = |at: egui::Pos2| {
        *fills
            .iter()
            .filter(|r| r.contains(at))
            .min_by(|a, b| a.area().total_cmp(&b.area()))
            .unwrap()
    };
    let pill = smallest_around(rect("Reset").center());
    let pane = smallest_around(rect("LOUDNESS").min + egui::vec2(2.0, 2.0));
    let bars: Vec<_> = fills
        .iter()
        .filter(|r| r.width() == 16.0 && r.height() > 100.0)
        .collect();
    assert_eq!(bars.len(), 2, "{fills:?}");
    let bars_centre =
        (bars[0].left().min(bars[1].left()) + bars[0].right().max(bars[1].right())) / 2.0;
    assert!(reference.right() < bars[0].left().min(bars[1].left()));
    // Reset on top, the bars under it.
    assert!(pill.bottom() < bars[0].top(), "{pill:?} {bars:?}");
    assert!(
        (pill.center().x - bars_centre).abs() < 1.0,
        "the bars are centred over Reset"
    );
    assert!(pane.right() - pill.right() < crate::ui::widgets::pane_horizontal_margins());
}

#[test]
fn the_loudness_bars_reach_the_pane_floor_and_the_third_row_ends_on_one_line_in_every_view() {
    let slot = fed_slot(true);
    let mut both = view_of(&slot, true, TonalMode::default());
    both.loudness.song.short_term = Some(-14.0);
    both.loudness.reference.short_term = Some(-12.0);
    let mut one = both.clone();
    one.loudness.reference.integrated = None;
    let none = view_of(&slot, false, TonalMode::default());
    for (name, view, lines) in [("none", none, 0), ("one", one, 1), ("both", both, 2)] {
        assert_eq!(loudness_pane::difference_lines(&view.loudness).len(), lines);
        let ctx = crate::fonts::context();
        let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_meter_bridge(ui, &view, &Vec::new);
            });
        });
        let (mut fills, mut titles) = (Vec::new(), Vec::new());
        for s in &out.shapes {
            crate::ui::panel_probe::walk(&s.shape, &mut |shape| match shape {
                egui::Shape::Text(t) => titles.push((t.galley.text().to_string(), t.pos)),
                egui::Shape::Rect(r) => fills.push(r.rect),
                _ => {}
            });
        }
        let pane_at = |title: &str| {
            let at = titles.iter().find(|t| t.0 == title).unwrap().1 + egui::vec2(2.0, 2.0);
            *fills
                .iter()
                .filter(|r| r.contains(at))
                .min_by(|a, b| a.area().total_cmp(&b.area()))
                .unwrap()
        };
        let (loudness, stereo) = (pane_at("LOUDNESS"), pane_at("STEREO"));
        let floor = loudness.bottom() - crate::ui::widgets::PANE_MARGIN;
        // Each bar is a track and its level fill, all ending on the floor.
        let bars: Vec<_> = fills
            .iter()
            .filter(|r| r.width() == 16.0 && r.height() > 50.0)
            .collect();
        assert!(bars.len() >= 2, "{name}: {fills:?}");
        for bar in bars {
            assert!(
                (bar.bottom() - floor).abs() < 1.0,
                "{name}: {bar:?} {floor}"
            );
        }
        assert!(
            (stereo.bottom() - loudness.bottom()).abs() < 0.5,
            "{name}: {stereo:?} {loudness:?}"
        );
    }
}
