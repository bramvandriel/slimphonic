//! The split graph: when it appears, what each half draws, its tokens, spectra and size.

use super::*;

const SR: u32 = 48_000;

fn flatten(out: &egui::FullOutput) -> Vec<egui::Shape> {
    let mut flat = Vec::new();
    for s in &out.shapes {
        crate::ui::panel_probe::walk(&s.shape, &mut |shape| flat.push(shape.clone()));
    }
    flat
}

/// One frame of the whole panel for slot `slot`; returns what it painted and its height.
fn panel_frame(
    ctx: &egui::Context,
    slot: u64,
    controls: &[EffectControl],
    tap: Option<&Arc<SpectrumTap>>,
    events: Vec<egui::Event>,
) -> (Vec<egui::Shape>, f32) {
    panel_frame_in(ctx, slot, controls, tap, events, f32::INFINITY)
}

/// `panel_frame` with the panel no wider than `max_width` (a window's width, as the user
/// sets it).
fn panel_frame_in(
    ctx: &egui::Context,
    slot: u64,
    controls: &[EffectControl],
    tap: Option<&Arc<SpectrumTap>>,
    events: Vec<egui::Event>,
    max_width: f32,
) -> (Vec<egui::Shape>, f32) {
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    let mut height = 0.0;
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.set_width(PANEL_WIDTH);
            let room = egui::vec2(max_width.min(ui.available_width()), ui.available_height());
            let area = egui::Rect::from_min_size(ui.cursor().min, room);
            ui.scope_builder(egui::UiBuilder::new().max_rect(area), |ui| {
                height = draw_panel(ui, slot, controls, SR, tap);
            });
        });
    });
    (flatten(&out), height)
}

fn set_channel(controls: &[EffectControl], band: usize, channel: f32) {
    band_control(controls, band, SLOT_CHANNEL)
        .value
        .set(channel);
}

/// The pills along a graph's top edge (the zone pills' height and fill), left to right, each
/// with the text drawn inside it.
fn top_pills(shapes: &[egui::Shape]) -> Vec<(egui::Rect, String)> {
    let mut pills: Vec<egui::Rect> = shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Rect(r)
                if r.fill == crate::theme::wrapper_bar_fill()
                    && (r.rect.height() - ZONE_PILL_HEIGHT).abs() < 0.01 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .collect();
    pills.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
    pills.dedup();
    pills
        .into_iter()
        .map(|pill| {
            let text = shapes.iter().find_map(|s| match s {
                egui::Shape::Text(t) if pill.contains(t.visual_bounding_rect().center()) => {
                    Some(t.galley.text().to_string())
                }
                _ => None,
            });
            (pill, text.unwrap_or_default())
        })
        .collect()
}

/// The graph's rect and its two halves' rects, found from the heading pills of a split panel.
fn halves_of(shapes: &[egui::Shape]) -> [egui::Rect; 2] {
    let pills = top_pills(shapes);
    assert_eq!(pills.len(), 2, "two headings");
    let half = |pill: egui::Rect| {
        let top = pill.top() - 4.0;
        egui::Rect::from_min_max(
            egui::pos2(pill.left() - ZONE_PILL_GAP, top),
            egui::pos2(pill.right() + ZONE_PILL_GAP, top + 360.0),
        )
    };
    [half(pills[0].0), half(pills[1].0)]
}

/// The centres of the filled band-token circles inside `rect`.
fn tokens_in(shapes: &[egui::Shape], rect: egui::Rect) -> Vec<egui::Pos2> {
    shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Circle(c)
                if c.fill != egui::Color32::TRANSPARENT
                    && (c.radius - TOKEN_SIZE / 2.0)
                        .abs()
                        .min((c.radius - SELECTED_TOKEN_SIZE / 2.0).abs())
                        < 0.01
                    && rect.contains(c.center) =>
            {
                Some(c.center)
            }
            _ => None,
        })
        .collect()
}

fn has_token_at(tokens: &[egui::Pos2], x: f32) -> bool {
    tokens.iter().any(|t| (t.x - x).abs() < 1.0)
}

#[test]
fn the_graph_splits_when_the_rule_says_so_and_only_then() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    let (shapes, _) = panel_frame(&ctx, 9_101, &controls, None, vec![]);
    assert_eq!(
        top_pills(&shapes).len(),
        FREQ_ZONES.len(),
        "one graph, zone pills"
    );

    set_channel(&controls, 3, 1.0);
    let (shapes, _) = panel_frame(&ctx, 9_101, &controls, None, vec![]);
    let pills = top_pills(&shapes);
    let texts: Vec<&str> = pills.iter().map(|(_, t)| t.as_str()).collect();
    assert_eq!(
        texts,
        ["Mid", "Side"],
        "two halves, each with one heading pill"
    );
    let single_y = {
        set_channel(&controls, 3, 0.0);
        let (single, _) = panel_frame(&ctx, 9_101, &controls, None, vec![]);
        top_pills(&single)[0].0
    };
    for (pill, _) in &pills {
        assert_eq!(pill.top(), single_y.top(), "the zone pills' y");
        assert_eq!(pill.height(), single_y.height(), "the zone pills' height");
    }
    assert!(pills[0].0.right() < pills[1].0.left());
}

#[test]
fn an_absolute_lane_and_an_add_lane_do_not_flip_it_during_play() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    let channel = band_control(&controls, 4, SLOT_CHANNEL);
    channel.heard.set_lanes(crate::atomic_value::LANE_ADJUST);
    channel.heard.stamp(&channel.value, 7, 2.0);
    controls[PARAM_MID_GAIN_INDEX]
        .heard
        .set_lanes(crate::atomic_value::LANE_ADJUST);
    let (shapes, _) = panel_frame(&ctx, 9_102, &controls, None, vec![]);
    assert_eq!(
        top_pills(&shapes).len(),
        FREQ_ZONES.len(),
        "Add lanes: still one graph"
    );

    controls[PARAM_SIDE_GAIN_INDEX]
        .heard
        .set_lanes(crate::atomic_value::LANE_ABSOLUTE);
    let (shapes, _) = panel_frame(&ctx, 9_102, &controls, None, vec![]);
    assert_eq!(top_pills(&shapes).len(), 2, "an Absolute lane: split");
}

#[test]
fn zone_pills_show_in_the_single_graph_and_not_in_the_split() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    let names = ["Sub", "Bass", "Low mid", "High mid", "Treble"];
    let (shapes, _) = panel_frame(&ctx, 9_103, &controls, None, vec![]);
    let texts: Vec<String> = top_pills(&shapes).into_iter().map(|(_, t)| t).collect();
    for name in names {
        assert!(
            texts.iter().any(|t| t == name),
            "{name} in the single graph"
        );
    }
    set_channel(&controls, 2, 2.0);
    let (shapes, _) = panel_frame(&ctx, 9_103, &controls, None, vec![]);
    let texts: Vec<String> = top_pills(&shapes).into_iter().map(|(_, t)| t).collect();
    for name in names {
        assert!(!texts.iter().any(|t| t == name), "no {name} in the split");
    }
}

/// The 480-point response path of one graph drawn into `rect`.
fn response_points(
    controls: &[EffectControl],
    lane: &GraphLane,
    rect: egui::Rect,
) -> Vec<egui::Pos2> {
    let ctx = crate::fonts::context();
    let mut selected = 0;
    let out = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            draw_graph(
                ui,
                rect,
                lane,
                SR as f32,
                &mut selected,
                controls,
                DisplayMode::Curve,
                1.0,
                &GraphStyle::panel(),
            );
        });
    });
    flatten(&out)
        .into_iter()
        .find_map(|s| match s {
            egui::Shape::Path(p) if p.points.len() == 480 => Some(p.points),
            _ => None,
        })
        .expect("the response curve")
}

#[test]
fn each_halfs_curve_is_the_eq_curve_of_its_bands_plus_its_gain() {
    let controls = probe_controls();
    // Band 1 Off/Stereo, 2 Stereo, 3 Mid, 4 Side, 5 Mid, 6 Stereo, 7 Off/Side.
    let channels = [0.0, 0.0, 1.0, 2.0, 1.0, 0.0, 2.0];
    for (band, channel) in channels.into_iter().enumerate() {
        set_channel(&controls, band, channel);
        band_control(&controls, band, SLOT_GAIN)
            .value
            .set(3.0 - band as f32);
    }
    controls[PARAM_MID_GAIN_INDEX].value.set(2.0);
    controls[PARAM_SIDE_GAIN_INDEX].value.set(-3.0);
    let bands: [BandValues; BAND_COUNT] = std::array::from_fn(|i| read_band(&controls, i));
    let rect = egui::Rect::from_min_size(egui::pos2(10.0, 30.0), egui::vec2(377.0, 300.0));
    for (lane, (members, gain)) in [
        (Lane::Mid, (vec![1, 2, 4, 5], 2.0)),
        (Lane::Side, (vec![1, 3, 5], -3.0)),
    ] {
        let index = lane.index();
        let lane = GraphLane::new(lane, &bands, &controls, Default::default());
        let drawn = response_points(&controls, &lane, rect);
        // Bands 1 and 7 are Off: absent from both curves whatever their Channel.
        let expected: Vec<biquad::EqCurveBand> = curve_bands(&std::array::from_fn(|i| {
            let mut b = bands[i];
            if !members.contains(&i) {
                b.kind = BandType::Off;
            }
            b
        }));
        let freqs: Vec<f32> = drawn.iter().map(|p| x_to_freq(p.x, rect)).collect();
        let mut db = vec![0.0; freqs.len()];
        biquad::eq_curve_db(&expected, SR as f32, &freqs, &mut db);
        for (p, db) in drawn.iter().zip(&db) {
            let want = (db + gain).clamp(GAIN_MIN_DB - 4.0, GAIN_MAX_DB + 4.0);
            assert!(
                (p.y - db_to_y(want, rect)).abs() < 1e-3,
                "half {index} at x {}: {} vs {}",
                p.x,
                p.y,
                db_to_y(want, rect)
            );
        }
    }
}

#[test]
fn a_band_above_the_threshold_puts_the_other_half_on_the_2x_path_too() {
    let controls = probe_controls();
    for band in 0..BAND_COUNT {
        band_control(&controls, band, SLOT_TYPE)
            .value
            .set(BandType::Off.to_param_value());
    }
    // The plugin runs every band at 2x once the Mid half's 14 kHz bell is there, so the Side
    // half's low bell is drawn from 2x coefficients as well.
    for (band, freq, channel) in [(2, 14_000.0, 1.0), (3, 1_000.0, 2.0)] {
        let kind = BandType::Filter(FilterKind::Peaking).to_param_value();
        band_control(&controls, band, SLOT_TYPE).value.set(kind);
        band_control(&controls, band, SLOT_FREQ).value.set(freq);
        band_control(&controls, band, SLOT_GAIN).value.set(6.0);
        set_channel(&controls, band, channel);
    }
    let bands: [BandValues; BAND_COUNT] = std::array::from_fn(|i| read_band(&controls, i));
    let rect = egui::Rect::from_min_size(egui::pos2(10.0, 30.0), egui::vec2(377.0, 300.0));
    let side = GraphLane::new(Lane::Side, &bands, &controls, Default::default());
    let drawn = response_points(&controls, &side, rect);
    let mut only_side = bands;
    only_side[2].kind = BandType::Off;
    let freqs: Vec<f32> = drawn.iter().map(|p| x_to_freq(p.x, rect)).collect();
    let mut db = vec![0.0; freqs.len()];
    biquad::eq_curve_db(&curve_bands(&only_side), 2.0 * SR as f32, &freqs, &mut db);
    for (p, db) in drawn.iter().zip(&db) {
        let want = db.clamp(GAIN_MIN_DB - 4.0, GAIN_MAX_DB + 4.0);
        assert!((p.y - db_to_y(want, rect)).abs() < 1e-3, "at x {}", p.x);
    }
}

/// A left-button drag of `dx` pixels from `start`, one frame per step, each inside the
/// undo history's scope as the editor window runs it.
fn drag_through_undo(
    ctx: &egui::Context,
    slot: u64,
    controls: &[EffectControl],
    undo: &mut crate::param_undo::ParamUndo,
    start: egui::Pos2,
    by: egui::Vec2,
) {
    use crate::param_undo::GestureInput;
    let button = |pressed| egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    let mut frames = vec![
        (vec![egui::Event::PointerMoved(start)], false),
        (vec![button(true)], true),
    ];
    for step in 1..=4 {
        let to = start + by * (step as f32 / 4.0);
        frames.push((vec![egui::Event::PointerMoved(to)], true));
    }
    frames.push((vec![button(false)], false));
    frames.push((Vec::new(), false));
    for (now, (events, pointer_down)) in frames.into_iter().enumerate() {
        let input = GestureInput {
            pointer_down,
            now: now as f64,
            ..Default::default()
        };
        undo.frame(controls, input, || {
            panel_frame(ctx, slot, controls, None, events);
        });
    }
}

#[test]
fn a_stereo_band_has_its_one_token_in_the_mid_half_and_dragging_it_moves_one_band_in_one_undo_step()
{
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    set_channel(&controls, 2, 1.0);
    let band = 3; // Stereo, 1 kHz
    let freq = band_control(&controls, band, SLOT_FREQ);
    let (shapes, _) = panel_frame(&ctx, 9_104, &controls, None, vec![]);
    let [left, right] = halves_of(&shapes);
    assert!(has_token_at(
        &tokens_in(&shapes, left),
        freq_to_x(1000.0, left)
    ));
    assert!(
        !has_token_at(&tokens_in(&shapes, right), freq_to_x(1000.0, right)),
        "a Stereo band's token is drawn once"
    );

    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(&controls);
    let start = egui::pos2(freq_to_x(1000.0, left), db_to_y(0.0, left));
    drag_through_undo(
        &ctx,
        9_104,
        &controls,
        &mut undo,
        start,
        egui::vec2(80.0, 0.0),
    );
    assert_eq!(undo.pushed(), 1, "the drag is one undo step");
    assert!(freq.value.get() > 1000.0);
    let (shapes, _) = panel_frame(&ctx, 9_104, &controls, None, vec![]);
    let x = freq.value.get();
    assert!(
        has_token_at(&tokens_in(&shapes, left), freq_to_x(x, left)),
        "the token followed"
    );
    assert!(undo.undo(&controls, None));
    assert_eq!(freq.value.get(), 1000.0, "undo steps back the drag");
}

#[test]
fn a_right_click_on_a_token_selects_its_band() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    set_channel(&controls, 2, 1.0); // splits the graph, as the drag test above
    let band = 3; // 1 kHz
    let selected = || ctx.memory(|m| m.data.get_temp::<usize>(selected_band_id(9_105)));
    let (shapes, _) = panel_frame(&ctx, 9_105, &controls, None, vec![]);
    let [left, _] = halves_of(&shapes);
    let at = egui::pos2(freq_to_x(1000.0, left), db_to_y(0.0, left));
    assert_ne!(selected(), Some(band));
    let button = |pressed| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Secondary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    for events in [
        vec![egui::Event::PointerMoved(at)],
        vec![button(true)],
        vec![button(false)],
    ] {
        panel_frame(&ctx, 9_105, &controls, None, events);
    }
    assert_eq!(
        selected(),
        Some(band),
        "the band is selected by the right-click"
    );
}

#[test]
fn a_mid_band_has_no_token_in_the_side_half_and_the_reverse() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    set_channel(&controls, 2, 1.0); // 350 Hz: Mid
    set_channel(&controls, 4, 2.0); // 3 kHz: Side
    let (shapes, _) = panel_frame(&ctx, 9_105, &controls, None, vec![]);
    let [left, right] = halves_of(&shapes);
    let (in_left, in_right) = (tokens_in(&shapes, left), tokens_in(&shapes, right));
    assert!(has_token_at(&in_left, freq_to_x(350.0, left)));
    assert!(
        !has_token_at(&in_right, freq_to_x(350.0, right)),
        "Mid band, Side half"
    );
    assert!(has_token_at(&in_right, freq_to_x(3000.0, right)));
    assert!(
        !has_token_at(&in_left, freq_to_x(3000.0, left)),
        "Side band, Mid half"
    );
}

/// A tap fed `frames` of a two-channel signal, drained as the audio thread's blocks arrive.
fn fed_tap(frames: usize, signal: impl Fn(usize) -> (f32, f32)) -> Arc<SpectrumTap> {
    let tap = SpectrumTap::new(TapLayout::Stereo);
    let mut at = 0;
    while at < frames {
        let block: Vec<f32> = (at..at + 512)
            .flat_map(|f| {
                let (l, r) = signal(f);
                [l, r]
            })
            .collect();
        tap.capture_pre(&block, 2);
        tap.push_post(&block, 2);
        tap.read_since(0, 0);
        at += 512;
    }
    tap
}

/// The smoothed Post spectra of lanes 0 and 1 after one split frame fed by `tap`.
fn lane_spectra(slot: u64, tap: &Arc<SpectrumTap>) -> [Vec<f32>; 2] {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    set_channel(&controls, 2, 1.0);
    ctx.memory_mut(|m| {
        m.data.insert_temp(
            analyzer_toggles_id(slot),
            AnalyzerToggles {
                pre: false,
                post: true,
            },
        )
    });
    panel_frame(&ctx, slot, &controls, Some(tap), vec![]);
    [0, 1].map(|lane| {
        ctx.memory(|m| m.data.get_temp(smoothed_spectrum_id((slot, lane), false)))
            .expect("the lane's spectrum")
    })
}

fn silence_floor() -> Vec<f32> {
    compute_display_spectrum(
        &vec![0.0; SPECTRUM_LOW_FFT_SIZE],
        SPECTRUM_LOW_FFT_SIZE,
        SR as f32,
    )
    .unwrap()
}

fn tone(f: usize) -> f32 {
    (f as f32 * 2.0 * std::f32::consts::PI * 1000.0 / SR as f32).sin() * 0.5
}

/// The face and the panel draw one slot in one pass: the analyzer's ballistics advance once.
#[test]
fn a_second_drawing_of_a_slot_in_one_pass_does_not_advance_its_analyzer() {
    let frames = SPECTRUM_LOW_FFT_SIZE + 1024;
    let (loud, quiet) = (
        fed_tap(frames, |f| (tone(f), tone(f))),
        fed_tap(frames, |_| (0.0, 0.0)),
    );
    let slot = 9_108;
    // A loud pass, then a quiet one drawn `drawings` times: each advance lets the level fall.
    let smoothed_after = |drawings: usize| {
        let ctx = crate::fonts::context();
        for (tap, drawings) in [(&loud, 1), (&quiet, drawings)] {
            crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
                for _ in 0..drawings {
                    analyze_lanes(ui, slot, Some(tap), false, SR as f32, FACE_REPAINT);
                }
            });
        }
        ctx.memory(|m| {
            m.data
                .get_temp::<Vec<f32>>(smoothed_spectrum_id((slot, 0), false))
        })
        .expect("the spectrum")
    };
    assert_eq!(smoothed_after(2), smoothed_after(1));
}

#[test]
fn a_mono_signal_leaves_the_side_spectrum_at_the_floor() {
    let tap = fed_tap(SPECTRUM_LOW_FFT_SIZE + 1024, |f| (tone(f), tone(f)));
    let [mid, side] = lane_spectra(9_106, &tap);
    let floor = silence_floor();
    assert_eq!(side, floor, "Side is silence");
    assert!(
        mid.iter().cloned().fold(f32::MIN, f32::max) > floor[0] + 40.0,
        "Mid has the tone"
    );
}

#[test]
fn an_anti_phase_signal_leaves_the_mid_spectrum_at_the_floor() {
    let tap = fed_tap(SPECTRUM_LOW_FFT_SIZE + 1024, |f| (tone(f), -tone(f)));
    let [mid, side] = lane_spectra(9_107, &tap);
    let floor = silence_floor();
    assert_eq!(mid, floor, "Mid is silence");
    assert!(
        side.iter().cloned().fold(f32::MIN, f32::max) > floor[0] + 40.0,
        "Side has the tone"
    );
}

#[test]
fn the_split_draws_in_all_three_display_modes_and_a_removed_slot_frees_both_lanes() {
    let ctx = crate::fonts::context();
    let slot = 9_108;
    let controls = probe_controls();
    set_channel(&controls, 2, 2.0);
    let tap = fed_tap(SPECTRUM_LOW_FFT_SIZE + 1024, |f| (tone(f), 0.5 * tone(f)));
    ctx.memory_mut(|m| {
        m.data.insert_temp(
            analyzer_toggles_id(slot),
            AnalyzerToggles {
                pre: true,
                post: true,
            },
        )
    });
    for mode in [
        DisplayMode::Curve,
        DisplayMode::Histogram,
        DisplayMode::Heatmap,
    ] {
        ctx.memory_mut(|m| m.data.insert_temp(display_mode_id(slot), mode));
        let (shapes, _) = panel_frame(&ctx, slot, &controls, Some(&tap), vec![]);
        assert_eq!(top_pills(&shapes).len(), 2, "{}", mode as u8);
    }
    let has = |lane| {
        ctx.memory(|m| {
            m.data
                .get_temp::<HeatmapHistory>(heatmap_history_id((slot, lane)))
        })
        .is_some()
    };
    assert!(has(0) && has(1));
    forget_slot(&ctx, slot);
    assert!(!has(0) && !has(1));
}

#[test]
fn the_panel_keeps_its_size_when_split() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    let (single, single_height) = panel_frame(&ctx, 9_109, &controls, None, vec![]);
    set_channel(&controls, 2, 1.0);
    let (split, split_height) = panel_frame(&ctx, 9_109, &controls, None, vec![]);
    assert_eq!(single_height, split_height);
    let whole = top_pills(&single);
    let halves = top_pills(&split);
    assert_eq!(halves[0].0.left(), whole[0].0.left(), "left edge");
    assert_eq!(
        halves[1].0.right(),
        whole.last().unwrap().0.right(),
        "right edge"
    );
}

/// The frequency axis labels along the bottom of `half`, left to right.
fn axis_labels(shapes: &[egui::Shape], half: egui::Rect) -> Vec<egui::Rect> {
    let axis = [
        "20", "50", "100", "200", "500", "1k", "2k", "5k", "10k", "20k",
    ];
    let mut rects: Vec<egui::Rect> = shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Text(t)
                if axis.contains(&t.galley.text())
                    && t.pos.y > half.bottom() - 20.0
                    && t.pos.y < half.bottom()
                    && half.contains(t.pos) =>
            {
                Some(t.visual_bounding_rect())
            }
            _ => None,
        })
        .collect();
    rects.sort_by(|a, b| a.min.x.total_cmp(&b.min.x));
    rects
}

#[test]
fn axis_labels_do_not_overlap_at_half_width_even_in_the_narrowest_window() {
    // The closest pair leaves 3.8 px at the default width (10k beside 20k); at the narrowest 10k gives way.
    const MIN_GAP: f32 = 3.0;
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    set_channel(&controls, 2, 1.0);
    // The window's content width: its default, and its narrowest (`MIN_WRAPPER_WIDTH`, 503 less the margins; 430 is stricter).
    let mut shown = vec![];
    for width in [PANEL_WIDTH, 430.0] {
        let (shapes, _) = panel_frame_in(&ctx, 9_110, &controls, None, vec![], width);
        let [left, right] = halves_of(&shapes);
        for half in [left, right] {
            let rects = axis_labels(&shapes, half);
            for pair in rects.windows(2) {
                assert!(
                    pair[1].left() - pair[0].right() >= MIN_GAP,
                    "{width}: {:?} nearly touches {:?}",
                    pair[0],
                    pair[1]
                );
            }
            eprintln!(
                "width {width}: {} labels, half {}",
                rects.len(),
                half.width()
            );
            shown.push(rects.len());
        }
    }
    // 10k gives way to 20k when the half is too narrow for both.
    assert!(shown.iter().all(|n| (9..=10).contains(n)), "{shown:?}");
}

/// The plot backgrounds: the tall filled rects (the two halves, or the single graph).
fn plot_rects(shapes: &[egui::Shape]) -> Vec<egui::Rect> {
    let mut plots: Vec<egui::Rect> = shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Rect(r)
                if (200.0..1_000.0).contains(&r.rect.height()) && r.rect.width() > 100.0 =>
            {
                Some(r.rect)
            }
            _ => None,
        })
        .collect();
    plots.dedup();
    plots
}

/// Every axis label (frequency and gain) whose anchor lies in `plot`, as its drawn rect.
fn all_axis_labels(shapes: &[egui::Shape], plot: egui::Rect) -> Vec<(String, egui::Rect)> {
    let freq = [
        "20", "50", "100", "200", "500", "1k", "2k", "5k", "10k", "20k",
    ];
    shapes
        .iter()
        .filter_map(|s| match s {
            egui::Shape::Text(t) => {
                let text = t.galley.text();
                let gain = text.len() <= 3
                    && (text.starts_with('+') || text.starts_with('-'))
                    && text[1..].chars().all(|c| c.is_ascii_digit());
                let anchored = t.visual_bounding_rect().center();
                ((freq.contains(&text) || gain) && plot.expand(1.0).contains(anchored))
                    .then(|| (text.to_string(), t.visual_bounding_rect()))
            }
            _ => None,
        })
        .collect()
}

#[test]
fn axis_labels_neither_overlap_nor_leave_the_plot_at_the_minimum_and_a_wide_size() {
    let ctx = crate::fonts::context();
    for (slot, split) in [(9_120, false), (9_121, true)] {
        let controls = probe_controls();
        if split {
            set_channel(&controls, 2, 1.0);
        }
        for width in [430.0, 900.0] {
            let (shapes, _) = panel_frame_in(&ctx, slot, &controls, None, vec![], width);
            let plots = plot_rects(&shapes);
            assert_eq!(plots.len(), if split { 2 } else { 1 }, "{width}: {plots:?}");
            for plot in plots {
                let labels = all_axis_labels(&shapes, plot);
                // Nine or ten frequency labels (10k gives way to 20k on a narrow plot), the
                // first and last always, and the gain labels of -8, 0 and +8 dB: neither the
                // top nor the bottom gain label is drawn.
                let has = |t: &str| labels.iter().any(|(l, _)| l == t);
                assert!(
                    has("20") && has("20k") && !has("-16"),
                    "{width}: {labels:?}"
                );
                assert!((12..=13).contains(&labels.len()), "{width}: {labels:?}");
                for (text, rect) in &labels {
                    assert!(
                        plot.contains_rect(*rect),
                        "{width}: {text} {rect:?} leaves {plot:?}"
                    );
                }
                for (i, (a, ra)) in labels.iter().enumerate() {
                    for (b, rb) in &labels[i + 1..] {
                        assert!(
                            !ra.intersects(*rb),
                            "{width}: {a} {ra:?} overlaps {b} {rb:?}"
                        );
                    }
                }
            }
        }
    }
}

/// One band alone on the graph: every other band Off, band `band` a Peaking bell.
fn only_a_bell(controls: &[EffectControl], band: usize, freq: f32, gain: f32) {
    for i in 0..BAND_COUNT {
        let kind = if i == band {
            BandType::Filter(FilterKind::Peaking)
        } else {
            BandType::Off
        };
        band_control(controls, i, SLOT_TYPE)
            .value
            .set(kind.to_param_value());
    }
    band_control(controls, band, SLOT_FREQ).value.set(freq);
    band_control(controls, band, SLOT_GAIN).value.set(gain);
}

#[test]
fn a_token_in_a_half_sits_on_its_curve_and_a_drag_sets_the_bands_own_gain() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    only_a_bell(&controls, 3, 1000.0, 3.0);
    controls[PARAM_MID_GAIN_INDEX].value.set(6.0);
    let slot = 9_111;
    let (shapes, _) = panel_frame(&ctx, slot, &controls, None, vec![]);
    let [left, _] = halves_of(&shapes);
    let token = *tokens_in(&shapes, left)
        .iter()
        .find(|t| (t.x - freq_to_x(1000.0, left)).abs() < 1.0)
        .expect("the Mid half's token");
    let curve = shapes
        .iter()
        .find_map(|s| match s {
            egui::Shape::Path(p) if p.points.len() == 480 && left.contains(p.points[0]) => {
                Some(p.points.clone())
            }
            _ => None,
        })
        .expect("the Mid curve");
    let on_curve = curve
        .iter()
        .min_by(|a, b| (a.x - token.x).abs().total_cmp(&(b.x - token.x).abs()))
        .unwrap();
    assert!(
        (token.y - on_curve.y).abs() < 0.5,
        "token {} against curve {}",
        token.y,
        on_curve.y
    );
    assert!(
        (token.y - db_to_y(9.0, left)).abs() < 0.5,
        "3 dB bell + 6 dB lane"
    );

    // Up by the pixels of 2 dB: the band's own Gain goes from 3 to about 5 (egui keeps the
    // first few pixels of a drag as a click's slack), not to 3 + 2 - 6 or 11.
    let mut undo = crate::param_undo::ParamUndo::default();
    undo.bind(&controls);
    let up = db_to_y(11.0, left) - db_to_y(9.0, left);
    drag_through_undo(&ctx, slot, &controls, &mut undo, token, egui::vec2(0.0, up));
    let gain = band_control(&controls, 3, SLOT_GAIN).value.get();
    assert!((gain - 5.0).abs() < 0.7, "Gain is {gain}");
}

#[test]
fn a_mid_tokens_readout_is_painted_after_the_side_half() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    // A Mid band at the top of the range: its token sits on the left half's right edge, so
    // its readout reaches into the Side half.
    only_a_bell(&controls, 6, 20_000.0, 0.0);
    set_channel(&controls, 6, 1.0);
    let slot = 9_112;
    let (shapes, _) = panel_frame(&ctx, slot, &controls, None, vec![]);
    let [left, right] = halves_of(&shapes);
    let token = tokens_in(&shapes, left)
        .into_iter()
        .max_by(|a, b| a.x.total_cmp(&b.x))
        .expect("the token");
    panel_frame(
        &ctx,
        slot,
        &controls,
        None,
        vec![egui::Event::PointerMoved(token)],
    );
    let (shapes, _) = panel_frame(&ctx, slot, &controls, None, vec![]);
    let bg = ctx.global_style().visuals.extreme_bg_color;
    let index_of = |fill: egui::Color32, wide: bool| {
        shapes.iter().rposition(|s| match s {
            egui::Shape::Rect(r) => {
                r.fill == fill && (r.rect.width() > 300.0) == wide && r.rect.intersects(right)
            }
            _ => false,
        })
    };
    let side_background = index_of(bg, true).expect("the Side half's background");
    let readout = index_of(bg.gamma_multiply(0.95), false).expect("the readout box");
    assert!(
        readout > side_background,
        "the readout is painted over the Side half"
    );
}

#[test]
fn a_side_spectrum_does_not_outlive_the_split() {
    let ctx = crate::fonts::context();
    let slot = 9_113;
    let controls = probe_controls();
    ctx.memory_mut(|m| {
        m.data.insert_temp(
            analyzer_toggles_id(slot),
            AnalyzerToggles {
                pre: false,
                post: true,
            },
        )
    });
    let side = || -> Vec<f32> {
        ctx.memory(|m| m.data.get_temp(smoothed_spectrum_id((slot, 1), false)))
            .unwrap_or_default()
    };
    let loud = fed_tap(SPECTRUM_LOW_FFT_SIZE + 1024, |f| (tone(f), -tone(f)));
    set_channel(&controls, 2, 1.0);
    panel_frame(&ctx, slot, &controls, Some(&loud), vec![]);
    let floor = silence_floor();
    assert!(side().iter().cloned().fold(f32::MIN, f32::max) > floor[0] + 40.0);
    // One frame as a single graph, then split again over silence.
    set_channel(&controls, 2, 0.0);
    panel_frame(&ctx, slot, &controls, Some(&loud), vec![]);
    assert!(side().is_empty(), "the Side half's memory is gone");
    set_channel(&controls, 2, 1.0);
    let silent = fed_tap(SPECTRUM_LOW_FFT_SIZE + 1024, |_| (0.0, 0.0));
    panel_frame(&ctx, slot, &controls, Some(&silent), vec![]);
    assert_eq!(side(), floor, "the new split starts at the floor");
}

/// Mean time of one panel frame, single graph against split, analyzer on in Curve mode.
/// `cargo test frame_time -- --ignored --nocapture`
#[test]
#[ignore = "benchmark"]
fn split_frame_time_bench() {
    let ctx = crate::fonts::context();
    let tap = fed_tap(SPECTRUM_LOW_FFT_SIZE + 1024, |f| (tone(f), 0.5 * tone(f)));
    let mut times = [0.0; 2];
    for (i, split) in [false, true].into_iter().enumerate() {
        let slot = 9_200 + i as u64;
        let controls = probe_controls();
        set_channel(&controls, 2, if split { 1.0 } else { 0.0 });
        ctx.memory_mut(|m| {
            m.data.insert_temp(
                analyzer_toggles_id(slot),
                AnalyzerToggles {
                    pre: true,
                    post: true,
                },
            )
        });
        panel_frame(&ctx, slot, &controls, Some(&tap), vec![]);
        let start = std::time::Instant::now();
        let frames = 100;
        for _ in 0..frames {
            panel_frame(&ctx, slot, &controls, Some(&tap), vec![]);
        }
        times[i] = start.elapsed().as_secs_f64() * 1e3 / frames as f64;
        println!("{}: {:.2} ms per frame", ["single", "split"][i], times[i]);
    }
    println!("split / single: {:.2}x", times[1] / times[0]);
}
