use super::*;
use crate::ui::panel_probe::{probe_frame, walk, MEASURED_SIZE_SAFETY_MARGIN};
use crate::ui::widgets::{amplitude_columns, AmplitudeColumns, DYNAMICS_TOP_ROW_HEIGHT};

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

#[test]
fn every_pill_is_borderless() {
    let slot = slot();
    crate::ui::panel_probe::assert_pills_are_borderless(5, |ui| {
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

/// A deterministic signal whose level changes slowly, by absolute frame.
fn signal(at: u64) -> f32 {
    let level = 0.1 + 0.4 * ((at as f32) * 0.00002).sin().abs();
    level * (at as f32 * 0.05).sin()
}

fn slice_ending_at(end: u64, len: usize) -> effects::SpectrumSlice {
    let post: Vec<f32> = (end - len as u64..end).map(signal).collect();
    effects::SpectrumSlice {
        pre: post.clone(),
        post,
        sidechain: Vec::new(),
        stereo: None,
        newest_stamp: end,
    }
}

fn lufs_columns(end: u64) -> AmplitudeColumns {
    let (window, width) = (15 * 8192, 300);
    let slice = slice_ending_at(end, 131_000);
    let mut columns = amplitude_columns(&slice, window, 0, width, None);
    columns.add_lufs(&slice, RATE);
    columns
}

/// The same absolute frames give a column the same LUFS whatever the
/// scroll: read again some frames later (not a column's multiple), every
/// complete column both reads hold agrees, and the LUFS columns are the
/// level columns' ones.
#[test]
fn the_lufs_trace_scrolls_with_the_waveform_columns() {
    let a = lufs_columns(400_000);
    let b = lufs_columns(400_000 + 1_234);
    assert_eq!(a.frames, b.frames);
    assert_ne!(a.end % a.frames, b.end % b.frames, "a different scroll");
    assert!(!a.lufs_db.is_empty());
    assert_eq!(a.lufs_from + a.lufs_db.len(), a.post_db.len());
    // Columns lacking the full 400 ms behind them are the leftmost ones.
    assert!(a.lufs_from > 0 && a.lufs_from < a.post_db.len() / 4);
    // Each read's newest column may still be filling.
    let complete = |c: &AmplitudeColumns| {
        let first = c.first + c.lufs_from as u64;
        first..c.first + c.post_db.len() as u64 - 1
    };
    let shared: Vec<u64> = complete(&a).filter(|k| complete(&b).contains(k)).collect();
    assert!(shared.len() > 150, "{}", shared.len());
    for k in shared {
        let x = a.lufs_db[(k - a.first) as usize - a.lufs_from];
        let y = b.lufs_db[(k - b.first) as usize - b.lufs_from];
        assert!((x - y).abs() < 0.01, "column {k}: {x} vs {y}");
    }
}

/// A steady sine of amplitude `a` reads -0.691 + 10 log10(a^2 / 2) LUFS
/// near 1 kHz (the K-weighting is about flat there, +0.7 dB).
#[test]
fn the_lufs_columns_read_a_sine_at_its_loudness() {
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
    let last = *columns.lufs_db.last().unwrap();
    assert!((last - expected).abs() < 0.5, "{last} vs {expected}");
}

/// The LUFS line's newest value after `seconds` of a 1 kHz tone at -23 LUFS
/// by `loudness`'s own definition (every channel the same), fed through a
/// real Stereo tap as `channels`-channel blocks, the second channel times `right_sign`.
fn tone_lufs_line(channels: usize, seconds: f64, right_sign: f32) -> f32 {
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
    *columns.lufs_db.last().unwrap()
}

#[test]
fn a_minus_23_lufs_stereo_tone_reads_minus_23() {
    let last = tone_lufs_line(2, 2.0, 1.0);
    assert!((last + 23.0).abs() < 0.1, "{last}");
}

/// The channels' powers add: a mono downmix of L = -R would read silence.
#[test]
fn an_anti_phase_stereo_tone_reads_its_true_loudness() {
    let last = tone_lufs_line(2, 2.0, -1.0);
    assert!((last + 23.0).abs() < 0.1, "{last}");
}

/// One channel counts once: the same -23 LUFS by `loudness`, no doubled power.
#[test]
fn a_mono_track_is_not_doubled() {
    let last = tone_lufs_line(1, 2.0, 1.0);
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
            draw_dither_pane(ui, &controls, 2, height).height(),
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
            draw_dither_pane(&mut probe, &controls, 3, 0.0),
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
            &[DITHER_ON_LABEL, BIT_DEPTH_LABELS[0], BIT_DEPTH_LABELS[1]],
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
