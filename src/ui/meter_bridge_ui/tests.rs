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

/// Every text (with its rect) and every filled rect one frame of the view draws, on a screen of
/// `screen` (the default one when `None`).
fn drawn(
    view: &MeterBridgeView,
    screen: Option<egui::Vec2>,
) -> (Vec<(String, egui::Rect)>, Vec<egui::Rect>) {
    let ctx = crate::fonts::context();
    let input = egui::RawInput {
        screen_rect: screen.map(|size| egui::Rect::from_min_size(egui::Pos2::ZERO, size)),
        ..Default::default()
    };
    let out = crate::headless_frame::run_frame(&ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_meter_bridge(ui, view, &Vec::new);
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
    (texts, fills)
}

/// The smallest filled rect around a point: the pill or pane drawn there.
fn smallest_around(fills: &[egui::Rect], at: egui::Pos2) -> egui::Rect {
    *fills
        .iter()
        .filter(|r| r.contains(at))
        .min_by(|a, b| a.area().total_cmp(&b.area()))
        .unwrap()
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
    let lines = loudness_pane::differences(&view.loudness);
    assert!(
        lines.iter().all(|l| l.as_ref().unwrap().contains("0.0 LU")),
        "{lines:?}"
    );
}

#[test]
fn the_value_hovers_are_the_difference_sentences_and_the_incomplete_note() {
    let side = |short_term, integrated| crate::meter_bridge::SideReadings {
        short_term: Some(short_term),
        integrated: Some(integrated),
        ..Default::default()
    };
    let loudness = |song, reference, incomplete| LoudnessReadings {
        song,
        reference,
        incomplete,
    };
    let hover = |l: &LoudnessReadings, row, side| loudness_pane::value_hover(l, row, side);
    let louder = loudness(side(-14.0, -14.0), side(-11.5, -12.0), false);
    assert_eq!(
        hover(&louder, 1, 1).as_deref(),
        Some("reference is 2.5 LU louder (short-term)")
    );
    assert_eq!(
        hover(&louder, 2, 1).as_deref(),
        Some("reference is 2.0 LU louder (integrated)")
    );
    let quieter = loudness(side(-10.0, -10.0), side(-12.3, -10.02), false);
    assert_eq!(
        hover(&quieter, 1, 1).as_deref(),
        Some("reference is 2.3 LU quieter (short-term)")
    );
    assert_eq!(
        hover(&quieter, 2, 1).as_deref(),
        Some("reference is level with the song, 0.0 LU (integrated)")
    );
    // Only the Ref values of those two rows carry a sentence; without a reference, none.
    assert_eq!(hover(&louder, 1, 0), None);
    assert_eq!(hover(&louder, 0, 1), None);
    let alone = loudness(side(-10.0, -10.0), Default::default(), true);
    assert_eq!(hover(&alone, 1, 1), None);
    // The incomplete note sits on the Integrated row's values, under the sentence on Ref.
    assert_eq!(
        hover(&alone, 2, 0).as_deref(),
        Some("incomplete since Reset")
    );
    let both = loudness(side(-14.0, -14.0), side(-11.5, -12.0), true);
    assert_eq!(
        hover(&both, 2, 1).as_deref(),
        Some("reference is 2.0 LU louder (integrated)\nincomplete since Reset")
    );
    assert_eq!(hover(&both, 1, 0), None);
}

#[test]
fn a_reading_is_a_bare_number_with_one_decimal_or_a_dash() {
    assert_eq!(loudness_pane::reading_text(Some(-14.23)), "-14.2");
    assert_eq!(loudness_pane::reading_text(None), "–");
}

#[test]
fn no_reference_shows_dashes_on_the_reference_side() {
    // The second input carried a tone, but no reference is picked: its column reads dashes.
    let slot = fed_slot(true);
    let view = view_of(&slot, false, TonalMode::default());
    assert_eq!(view.loudness.reference, Default::default());
    assert_eq!(
        loudness_pane::reading_text(view.loudness.reference.momentary),
        "–"
    );
    assert!(view.loudness.song.momentary.is_some());
    assert_eq!(view.sides().count(), 1);
    // Drawn, no number sits in the reference column: every value text is the song's or a dash.
    let texts: Vec<_> = drawn(&view, None).0.into_iter().map(|t| t.0).collect();
    let dashes = texts.iter().filter(|t| t.as_str() == "–").count();
    assert!(texts.iter().any(|t| t == "Ref"), "{texts:?}");
    let numbers = texts
        .iter()
        .filter(|t| t.parse::<f32>().is_ok() && t.split('.').nth(1).is_some_and(|d| d.len() == 1))
        .count();
    let song = view.loudness.song;
    let song_readings = [song.momentary, song.short_term, song.integrated, song.lra]
        .iter()
        .chain([&song.true_peak, &song.plr, &song.psr, &song.low_crest])
        .filter(|v| v.is_some())
        .count();
    assert!(dashes >= 8, "{texts:?}");
    assert_eq!(
        numbers, song_readings,
        "the song's own readings only: {texts:?}"
    );
}

#[test]
fn the_loudness_columns_spread_over_the_pane_the_reference_is_headed_ref_and_the_legend_is_centred()
{
    let slot = fed_slot(true);
    let mut view = view_of(&slot, true, TonalMode::default());
    view.reference.as_mut().unwrap().name = "A reference track with a very long name".repeat(4);
    let (texts, fills) = drawn(&view, Some(egui::vec2(800.0, 900.0)));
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
            .filter(|t| t.0.parse::<f32>().is_ok() && (t.1.right() - c.right()).abs() < 0.5)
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
    let pill_around = |text: &str| smallest_around(&fills, rects(text)[0].center());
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
    let pill = smallest_around(&fills, rect("Reset").center());
    let pane = smallest_around(&fills, rect("LOUDNESS").min + egui::vec2(2.0, 2.0));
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
    for (name, view) in [("none", none), ("one", one), ("both", both)] {
        let (titles, fills) = drawn(&view, None);
        let pane_at = |title: &str| {
            let at = titles.iter().find(|t| t.0 == title).unwrap().1.min + egui::vec2(2.0, 2.0);
            smallest_around(&fills, at)
        };
        let (loudness, stereo) = (pane_at("LOUDNESS"), pane_at("STEREO"));
        let floor = loudness.bottom() - crate::ui::widgets::PANE_MARGIN;
        // The numbers end at the last row (the Stereo pane may be the taller one).
        let last = titles.iter().find(|t| t.0 == "Low-end crest dB").unwrap().1;
        assert!(last.bottom() <= floor, "{name}: {last:?} {floor}");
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

#[test]
fn song_ref_and_meters_are_equally_wide_and_evenly_spaced_and_reset_never_covers_ref() {
    let slot = fed_slot(true);
    let mut view = view_of(&slot, true, TonalMode::default());
    let worst = crate::meter_bridge::SideReadings {
        momentary: Some(-100.0),
        short_term: Some(-100.0),
        integrated: Some(-100.0),
        lra: Some(-100.0),
        true_peak: Some(-100.0),
        plr: Some(-100.0),
        psr: Some(-100.0),
        low_crest: Some(-100.0),
    };
    view.loudness.song = worst;
    view.loudness.reference = worst;
    // The narrowest the window goes: the panel's width, each pane half of it.
    let (texts, fills) = drawn(&view, Some(egui::vec2(PANEL_WIDTH, 900.0)));
    let last = |name: &str| texts.iter().rfind(|t| t.0 == name).map(|t| t.1).unwrap();
    let (song, reference, reset) = (last("Song"), last("Ref"), last("Reset"));
    let pill = smallest_around(&fills, reset.center());
    let label = texts
        .iter()
        .find(|t| t.0 == "Low-end crest dB")
        .map(|t| t.1)
        .unwrap();
    let values: Vec<_> = texts.iter().filter(|t| t.0 == "-100.0").collect();
    assert_eq!(values.len(), 16);
    for (_, rect) in values {
        assert!(rect.right() < pill.left(), "{rect:?} {pill:?}");
    }
    let column = pill.width();
    let gaps = [
        song.right() - column - label.right(),
        reference.right() - column - song.right(),
        pill.left() - reference.right(),
    ];
    for gap in gaps {
        assert!((gap - gaps[0]).abs() < 0.5, "{gaps:?}");
    }
    assert!(gaps[0] >= 4.0, "the columns fit the pane: {gaps:?}");
    assert!(reference.right() < pill.left(), "{reference:?} {pill:?}");
    assert!(
        (reset.center().y - song.center().y).abs() < 0.5,
        "Reset sits on the headings' line: {reset:?} {song:?}"
    );
}
