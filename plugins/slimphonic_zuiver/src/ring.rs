//! The correction the shifters look up: one entry per tracker estimate, in stamp order,
//! in a fixed array sized at activate.
//!
//! The shifters ask "what was the correction at input frame `x`", a pure function of `x`
//! (the crates' contract): an estimate covers the frames after the previous stamp up to its
//! own, so a frame between two stamps takes the NEWER estimate (the stamps are not evenly
//! spaced, so no slot-per-hop table would be exact). A frame no estimate covers reads
//! `(1.0, 0.0, false)`: past the newest stamp, before the first, or older than the
//! window the array keeps. Staleness is by construction: `count` is the absolute number of
//! estimates ever pushed, the live window is the last `capacity` of them, and a frame
//! before that window's first stamp is refused instead of read from a slot of an earlier lap.

pub fn lookup_default() -> (f32, f32, bool) {
    (1.0, 0.0, false)
}

#[derive(Clone, Copy, Default)]
struct Entry {
    frame: u64,
    ratio: f32,
    f0_hz: f32,
    /// The shifter makes voiced grains here.
    voiced: bool,
    /// The detector heard a voice here.
    detected: bool,
    /// A voice with a note to be pulled to: what the panel's output pitch shows.
    targeted: bool,
}

pub struct EstimateRing {
    entries: Box<[Entry]>,
    mask: usize,
    count: u64,
}

impl EstimateRing {
    /// Room for at least `min_entries` estimates (rounded up to a power of two). The size
    /// rule is the caller's: see `ring_entries`.
    pub fn new(min_entries: usize) -> Self {
        let n = min_entries.max(2).next_power_of_two();
        Self {
            entries: vec![Entry::default(); n].into_boxed_slice(),
            mask: n - 1,
            count: 0,
        }
    }

    pub fn clear(&mut self) {
        self.count = 0;
    }

    #[cfg(test)]
    pub fn capacity(&self) -> usize {
        self.entries.len()
    }

    /// Every live entry, oldest first: `(frame, ratio, f0_hz, voiced, detected)`.
    #[cfg(test)]
    pub fn live_entries(&self) -> Vec<(u64, f32, f32, bool, bool)> {
        (0..self.live_len())
            .map(|i| {
                let e = self.live(i);
                (e.frame, e.ratio, e.f0_hz, e.voiced, e.detected)
            })
            .collect()
    }

    /// Appends the estimate stamped `frame` (strictly after the previous one's): the ratio
    /// applied, the pitch, `voiced` (the shifter's voiced grains), `detected` (a voice) and
    /// `targeted` (a voice with a note to pull to).
    pub fn push(
        &mut self,
        frame: u64,
        ratio: f32,
        f0_hz: f32,
        voiced: bool,
        detected: bool,
        targeted: bool,
    ) {
        let slot = self.count as usize & self.mask;
        self.entries[slot] = Entry {
            frame,
            ratio,
            f0_hz,
            voiced,
            detected,
            targeted,
        };
        self.count += 1;
    }

    /// The `i`th live entry, oldest first.
    fn live(&self, i: usize) -> &Entry {
        let first = self.count.saturating_sub(self.entries.len() as u64);
        &self.entries[(first + i as u64) as usize & self.mask]
    }

    fn live_len(&self) -> usize {
        (self.count as usize).min(self.entries.len())
    }

    /// The correction at input frame `frame`: `(ratio, f0_hz, voiced)`.
    pub fn lookup(&self, frame: u64) -> (f32, f32, bool) {
        self.entry_at(frame)
            .map_or_else(lookup_default, |e| (e.ratio, e.f0_hz, e.voiced))
    }

    /// What the panel shows for input frame `frame`: the pitch of the voice heard (`None`
    /// while no voice) and, when it has a note to be pulled to, the pitch it is moved to.
    pub fn shown(&self, frame: u64) -> Option<(f32, Option<f32>)> {
        let e = self.entry_at(frame).filter(|e| e.detected)?;
        Some((e.f0_hz, e.targeted.then_some(e.f0_hz * e.ratio)))
    }

    fn entry_at(&self, frame: u64) -> Option<&Entry> {
        let (mut lo, mut hi) = (0, self.live_len());
        // The first live entry stamped at or after `frame`.
        while lo < hi {
            let mid = (lo + hi) / 2;
            if self.live(mid).frame < frame {
                lo = mid + 1;
            } else {
                hi = mid;
            }
        }
        if lo == self.live_len() {
            return None;
        }
        let entry = self.live(lo);
        // Nothing is known before the oldest live stamp, except that stamp's own frame.
        (lo != 0 || entry.frame == frame).then_some(entry)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ring_fills_every_slot_between_stamps() {
        let mut ring = EstimateRing::new(8);
        ring.push(1000, 1.1, 200.0, true, true, true);
        ring.push(1130, 1.2, 210.0, true, true, true);
        ring.push(1500, 1.3, 220.0, false, true, false);
        // Before the first stamp: nothing. At it: itself.
        assert_eq!(ring.lookup(999), lookup_default());
        assert_eq!(ring.lookup(1000), (1.1, 200.0, true));
        // Every frame after a stamp up to the next one takes the newer estimate.
        for frame in 1001..=1130 {
            assert_eq!(ring.lookup(frame), (1.2, 210.0, true), "frame {frame}");
        }
        for frame in 1131..=1500 {
            assert_eq!(ring.lookup(frame), (1.3, 220.0, false), "frame {frame}");
        }
        // Past the newest stamp: no estimate yet.
        assert_eq!(ring.lookup(1501), lookup_default());
    }

    #[test]
    fn a_lapped_ring_never_answers_from_an_earlier_lap() {
        let mut ring = EstimateRing::new(4);
        assert_eq!(ring.capacity(), 4);
        for i in 0..11u64 {
            ring.push(100 * (i + 1), 1.0 + i as f32, 100.0, true, true, true);
        }
        // The live window is the last four: stamps 800..=1100.
        assert_eq!(ring.lookup(1100), (11.0, 100.0, true));
        assert_eq!(ring.lookup(950), (10.0, 100.0, true));
        assert_eq!(ring.lookup(801), (9.0, 100.0, true));
        // 800 is the oldest live stamp itself; anything before it is gone, not read from a
        // slot that has since been rewritten.
        assert_eq!(ring.lookup(800), (8.0, 100.0, true));
        for frame in [799, 700, 101, 0] {
            assert_eq!(ring.lookup(frame), lookup_default(), "frame {frame}");
        }
        ring.clear();
        assert_eq!(ring.lookup(1100), lookup_default());
    }
}
