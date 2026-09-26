//! The fret-buzz barrier (plan 19.13, Bilbao & Torin 2015): a rigid fret
//! a small gap below the string near the nut. A loud low note swings far
//! enough to slap it; a soft one never reaches it. The same one-sided
//! collision as the hammer and the damper, against something that does not
//! move.

use super::{Collision, ContactPort};

/// The fret's contact: metal on a wound string, stiff and nearly lossless.
const FRET_STIFFNESS: f64 = 1e10;
const FRET_ALPHA: f64 = 1.5;
const FRET_HUNT_CROSSLEY: f64 = 0.05;

#[derive(Clone, Copy, Debug)]
pub struct Barrier {
    contact: Collision,
    /// How far below the string's rest the fret sits (m).
    gap: f64,
    contacts: u32,
    touching: bool,
}

impl Barrier {
    pub fn new(gap: f64) -> Self {
        let gap = gap.max(1e-5);
        let mut contact = Collision::new(FRET_STIFFNESS, FRET_ALPHA, FRET_HUNT_CROSSLEY);
        contact.start(-gap, -gap);
        Self {
            contact,
            gap,
            contacts: 0,
            touching: false,
        }
    }

    /// One sample against the string's point over the fret; returns the
    /// force on the string (N, upward: the fret pushes it back).
    pub fn step(&mut self, port: &ContactPort, k: f64) -> f64 {
        // Compression: the string sinking below the fret's top.
        let f = self
            .contact
            .step(-self.gap - port.u_free, port.zeta_u, 1.0, k, port.centred);
        let touching = f > 0.0;
        if touching && !self.touching {
            self.contacts += 1;
        }
        self.touching = touching;
        f
    }

    /// Separate slaps against the fret so far.
    pub fn contacts(&self) -> u32 {
        self.contacts
    }
}
