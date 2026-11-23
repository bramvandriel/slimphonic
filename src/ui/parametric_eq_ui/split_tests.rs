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
    let input = egui::RawInput {
        events,
        ..Default::default()
    };
    let mut height = 0.0;
    let out = crate::headless_frame::run_frame(ctx, input, |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            ui.set_width(PANEL_WIDTH);
            height = draw_panel(ui, slot, controls, SR, tap);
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
    for (index, (members, gain)) in [(vec![1, 2, 4, 5], 2.0), (vec![1, 3, 5], -3.0)]
        .into_iter()
        .enumerate()
    {
        let lane = GraphLane::half(&bands, &controls, index);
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
fn a_stereo_band_has_a_token_in_both_halves_and_dragging_either_moves_one_band_in_one_undo_step() {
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
    assert!(has_token_at(
        &tokens_in(&shapes, right),
        freq_to_x(1000.0, right)
    ));

    // Drag the Side half's token to the right.
    let start = egui::pos2(freq_to_x(1000.0, right), db_to_y(0.0, right));
    let scope = crate::param_undo::EditScope::enter();
    let button = |pressed| egui::Event::PointerButton {
        pos: start,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::NONE,
    };
    panel_frame(
        &ctx,
        9_104,
        &controls,
        None,
        vec![egui::Event::PointerMoved(start)],
    );
    panel_frame(&ctx, 9_104, &controls, None, vec![button(true)]);
    for step in 1..=4 {
        let to = start + egui::vec2(20.0 * step as f32, 0.0);
        panel_frame(
            &ctx,
            9_104,
            &controls,
            None,
            vec![egui::Event::PointerMoved(to)],
        );
    }
    panel_frame(&ctx, 9_104, &controls, None, vec![button(false)]);
    let edits = scope.finish();
    let moved: Vec<_> = edits.iter().filter(|e| e.changed()).collect();
    assert!(!moved.is_empty(), "the drag edited");
    assert!(
        moved.iter().all(|e| Arc::ptr_eq(e.cell(), &freq.value)),
        "only that band's Freq changed"
    );
    assert!(freq.value.get() > 1000.0);
    let (shapes, _) = panel_frame(&ctx, 9_104, &controls, None, vec![]);
    let x = freq.value.get();
    assert!(
        has_token_at(&tokens_in(&shapes, left), freq_to_x(x, left)),
        "Mid token followed"
    );
    assert!(
        has_token_at(&tokens_in(&shapes, right), freq_to_x(x, right)),
        "Side token followed"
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

#[test]
fn axis_labels_do_not_overlap_at_half_width() {
    let ctx = crate::fonts::context();
    let controls = probe_controls();
    set_channel(&controls, 2, 1.0);
    let (shapes, _) = panel_frame(&ctx, 9_110, &controls, None, vec![]);
    let [left, right] = halves_of(&shapes);
    let axis = [
        "20", "50", "100", "200", "500", "1k", "2k", "5k", "10k", "20k",
    ];
    for half in [left, right] {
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
        assert!(rects.len() >= 5, "labels remain: {}", rects.len());
        for pair in rects.windows(2) {
            assert!(
                pair[0].right() < pair[1].left(),
                "{:?} touches {:?}",
                pair[0],
                pair[1]
            );
        }
    }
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
