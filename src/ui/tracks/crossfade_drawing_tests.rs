use super::*;
use crate::clip_mix::{resolve_clips, ClipFade, ClipInput, MixSettings};

fn pair(top_start: f64) -> Vec<crate::clip_mix::ResolvedClip> {
    let input = |id, start_beat, length_beats| ClipInput {
        id,
        start_beat,
        length_beats,
        trim_beats: 0.0,
        source_secs: 100.0,
        fade_in: ClipFade::default(),
        fade_out: ClipFade::default(),
        gain_db: 0.0,
    };
    resolve_clips(
        &[input(1, 0.0, 8.0), input(2, top_start, 8.0)],
        &MixSettings {
            map: &crate::tempo_map::TempoMap::flat(120.0),
            rate: 44_100,
            declick: true,
        },
    )
}

#[test]
fn a_partial_overlap_draws_the_lower_clips_complement_over_the_top_clips_fade_in() {
    let r = pair(4.0);
    let curves = crossfade_complements(&r[0], &r);
    assert_eq!(curves.len(), 1, "one crossfade: {curves:?}");
    let curve = &curves[0];
    assert!(r[1].fade_in_crosses);
    // The mirror of the top clip's automatic sine: a cosine, so equal power, over the capped
    // fade: a quarter of the shorter clip (8 beats), two beats.
    for (beat, level) in curve.iter() {
        let t = ((beat - 4.0) / 2.0) as f32;
        let want = (std::f32::consts::FRAC_PI_2 * t).cos();
        assert!((level - want).abs() < 2e-3, "{beat}: {level} vs {want}");
    }
    // From full level where the clip above starts to silence where it has settled.
    assert!((curve[0].0 - 4.0).abs() < 1e-6 && (curve[0].1 - 1.0).abs() < 1e-4);
    let last = curve.last().unwrap();
    assert!((last.0 - 6.0).abs() < 1e-6 && last.1 < 1e-3, "{last:?}");
    assert!(curve.windows(2).all(|w| w[1].1 <= w[0].1 + 1e-6), "falls");
    // The clip above has nothing below its fade-out edge.
    assert!(crossfade_complements(&r[1], &r).is_empty());
}

#[test]
fn clips_that_do_not_overlap_draw_no_complement() {
    let r = pair(9.0);
    assert!(crossfade_complements(&r[0], &r).is_empty());
}
