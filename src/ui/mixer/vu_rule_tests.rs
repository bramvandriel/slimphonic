use super::*;

#[test]
fn the_mixers_vu_clips_only_at_exactly_full_scale_whatever_the_inputs_threshold() {
    let hue = egui::Color32::LIGHT_BLUE;
    let just_under = -1e-6;
    assert!(!vu_fill_and_clip(just_under, hue, metering::VU_FULL_AT_DBFS).1);
    assert!(vu_fill_and_clip(0.0, hue, metering::VU_FULL_AT_DBFS).1);
    assert!(vu_fill_and_clip(just_under, hue, metering::INPUT_FULL_SCALE_DBFS).1);
}
