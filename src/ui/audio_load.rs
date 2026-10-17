//! Whether the audio engine is busy, from the CPU load the Top menu's CPU
//! light shows (its peak-held percentage of the block's time), for
//! anything on screen that should ease off then: the Triadic Synth
//! panel's chaos scopes drop from 30 to 10 frames a second. Published once
//! a frame by the light into the context's memory, so any viewport of the
//! app reads it, with hysteresis so a load near the line doesn't flicker
//! between rates.

use eframe::egui;

/// At or above this load (the light's yellow) the engine counts as busy.
pub(crate) const BUSY_PERCENT: f32 = 70.0;
/// Busy until the load falls below this (the light's green).
pub(crate) const CALM_PERCENT: f32 = 50.0;

/// The busy flag with its hysteresis.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) struct LoadPressure {
    busy: bool,
}

impl LoadPressure {
    /// Feeds one reading (percent of the block); returns whether it is busy
    /// now. A reading that isn't a number changes nothing.
    pub(crate) fn update(&mut self, percent: f32) -> bool {
        if self.busy {
            if percent < CALM_PERCENT {
                self.busy = false;
            }
        } else if percent >= BUSY_PERCENT {
            self.busy = true;
        }
        self.busy
    }

    pub(crate) fn is_busy(&self) -> bool {
        self.busy
    }
}

fn id() -> egui::Id {
    egui::Id::new("audio_load_pressure")
}

/// The CPU light's reading for this frame. Never call it inside another
/// `ctx` closure.
pub(crate) fn publish(ctx: &egui::Context, percent: f32) {
    ctx.data_mut(|d| {
        d.get_temp_mut_or_default::<LoadPressure>(id())
            .update(percent);
    });
}

/// Whether the audio engine is busy (false until the light has published).
/// Never call it inside another `ctx` closure.
pub(crate) fn is_busy(ctx: &egui::Context) -> bool {
    ctx.data(|d| d.get_temp::<LoadPressure>(id()))
        .is_some_and(|p| p.is_busy())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_from_seventy_percent_until_below_fifty() {
        let mut p = LoadPressure::default();
        assert!(!p.update(69.9));
        assert!(p.update(70.0));
        // Between the lines it stays as it was, either way.
        assert!(p.update(55.0));
        assert!(p.update(50.0));
        assert!(!p.update(49.9));
        assert!(!p.update(65.0));
        assert!(!p.update(f32::NAN));
        assert!(p.update(120.0));
        assert!(p.update(f32::NAN));
    }

    #[test]
    fn a_published_reading_is_read_back_in_the_same_context() {
        let ctx = egui::Context::default();
        assert!(!is_busy(&ctx));
        publish(&ctx, 95.0);
        assert!(is_busy(&ctx));
        publish(&ctx, 60.0);
        assert!(is_busy(&ctx));
        publish(&ctx, 10.0);
        assert!(!is_busy(&ctx));
        assert!(!is_busy(&egui::Context::default()), "per context");
    }
}
