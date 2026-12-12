//! The one place that says how often what moves on screen is redrawn: 60 times a second, 20
//! while the audio load is high. Nothing else loops on `request_repaint()`.

use std::time::Duration;

use eframe::egui;

/// What a moving thing is.
#[derive(Clone, Copy)]
pub(crate) enum Pace {
    /// What the eye follows (a playhead, a drag, a pulse): 60 a second, 20 under high load.
    Motion,
    /// A readout of sound: 20 a second always.
    Live,
}

/// The delay that makes the next frame land `wait` from now: egui brings a delayed repaint
/// forward by `predicted_dt` (about 17 ms), so a bare 16 ms is "right now".
pub(crate) fn repaint_delay_for(wait: Duration, predicted_dt: f32) -> Duration {
    wait + Duration::try_from_secs_f32(predicted_dt).unwrap_or_default()
}

/// Asks for the next frame of something that is moving. Never call it inside another `ctx`
/// closure.
pub(crate) fn keep_moving(ctx: &egui::Context, pace: Pace) {
    let wait = match pace {
        Pace::Motion if !super::audio_load::is_busy(ctx) => Duration::from_millis(16),
        _ => Duration::from_millis(50),
    };
    let predicted_dt = ctx.input(|i| i.predicted_dt);
    ctx.request_repaint_after(repaint_delay_for(wait, predicted_dt));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_steps_motion_down_to_live() {
        let ctx = egui::Context::default();
        let delay = |pace| {
            let out = crate::headless_frame::run_frame(&ctx, egui::RawInput::default(), |_| {
                keep_moving(&ctx, pace)
            });
            out.viewport_output[&egui::ViewportId::ROOT].repaint_delay
        };
        delay(Pace::Motion); // a fresh context's first frame asks for another at once
        let calm = delay(Pace::Motion);
        crate::ui::audio_load::publish(&ctx, 95.0);
        let busy = delay(Pace::Motion);
        assert!(calm > Duration::ZERO && calm < busy, "{calm:?} {busy:?}");
        assert_eq!(busy, delay(Pace::Live));
    }
}
