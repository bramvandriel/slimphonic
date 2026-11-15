//! The Play helpers, DAW-wide and set in the MIDI dialog (`ui/play_helpers_ui.rs`): Grid
//! assist, the record Strength and Latch. Grid assist and Strength are this machine's, kept in
//! `settings.json`; Latch starts off at every launch.

use crate::settings;

pub(crate) struct PlayHelpers {
    /// Holds a key played just early for a grid line until that line; follows the Top menu's
    /// grid (`grid_assist.rs`).
    grid_assist: bool,
    /// How far a recorded note moves towards its grid target, 0..=1.
    strength: f32,
    /// Notes stay held after the keys are let go, until the next ones are played.
    latch: bool,
}

impl PlayHelpers {
    /// The saved Grid assist and Strength, Latch off.
    pub(crate) fn load() -> Self {
        let (grid_assist, strength) = settings::load_play_helpers();
        Self {
            grid_assist,
            strength,
            latch: false,
        }
    }

    pub(crate) fn grid_assist(&self) -> bool {
        self.grid_assist
    }

    pub(crate) fn strength(&self) -> f32 {
        self.strength
    }

    pub(crate) fn latch(&self) -> bool {
        self.latch
    }

    /// Switches Grid assist and saves it with the Strength.
    pub(crate) fn set_grid_assist(&mut self, on: bool) -> Result<(), String> {
        self.grid_assist = on;
        self.save()
    }

    /// Sets the Strength, clamped to 0..=1; saved only when `save` (a gesture's end).
    pub(crate) fn set_strength(&mut self, strength: f32, save: bool) -> Result<(), String> {
        self.strength = strength.clamp(0.0, 1.0);
        if save {
            self.save()
        } else {
            Ok(())
        }
    }

    /// Switches Latch; never saved.
    pub(crate) fn set_latch(&mut self, on: bool) {
        self.latch = on;
    }

    fn save(&self) -> Result<(), String> {
        settings::save_play_helpers(self.grid_assist, self.strength)
    }
}
