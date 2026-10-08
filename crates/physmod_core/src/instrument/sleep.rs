//! Sleep and wake (plan 26): a silent instance stops all work until an
//! event or a parameter wakes it.

use super::*;

impl Instrument {
    /// Leaves sleep: the smoothers jump to their targets (nothing was
    /// sounding for them to glide under).
    pub(super) fn wake(&mut self) {
        if self.asleep {
            self.asleep = false;
            self.snap_smoothing();
            // As after `reset`: the waking block's own events land before
            // its first sub-block, which snaps to them, on a sub-block
            // grid starting afresh (checkpoint review).
            self.snap_pending = true;
            self.sub_phase = 0;
        }
    }

    /// Whether the instance is asleep (plan 26).
    pub fn is_asleep(&self) -> bool {
        self.asleep
    }

    /// Plan 26: once no voice, fade, burst or background sounds, no
    /// sympathetic string glides (its placement must not freeze halfway)
    /// and the block sat 60 dB under the output's peak since waking
    /// (Bram's amendment), the network's leftover ringing is zeroed and
    /// the instance sleeps.
    pub(super) fn maybe_sleep(&mut self, block_peak: f64) {
        self.peak_since_wake = self.peak_since_wake.max(block_peak);
        let quiet = self.engine.is_idle()
            && self.background.is_asleep()
            && !self.thump.is_active()
            && self.scraping == 0
            && self.knocking == 0
            && !self.follow_pending
            && !self.sym.iter().any(|g| g.is_gliding())
            && (0..params::MAX_RATTLES)
                .all(|s| self.rattles_live & (1 << s) == 0 || self.rattles[s].is_resting())
            && self.creak.is_quiet()
            && block_peak <= 1e-3 * self.peak_since_wake;
        if quiet {
            self.engine.silence();
            self.body.reset();
            // Asleep, the rattles and the creak sleep too: set down on
            // their rests, costing nothing until the instance wakes.
            for r in self.rattles.iter_mut() {
                r.settle();
            }
            self.creak.rest();
            self.mics.reset();
            self.direct_lp = 0.0;
            self.phantom_env = 0.0;
            self.phantom_dc = 0.0;
            self.phantom_gate = 1.0;
            // As a fresh instance: the next note's place along the bridge
            // (where the directs come from) glides in from the A4 spot.
            self.last_x = 0.0;
            self.asleep = true;
            self.peak_since_wake = 0.0;
            self.govern_skip = true;
        }
    }
}
