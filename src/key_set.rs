//! A set of (channel, key) pairs, one bit each: 16 channels of 128 keys. `Copy`, fixed size,
//! no allocation and no lock, so the audio thread may own one (`plugin_sleep::HeldNotes`) and a
//! sender thread another (`midi::note_sender`). Channel and key are masked to 4 and 7 bits.
//! `AtomicKeySet` is the same set as atomics, for a set one thread writes and others read (the
//! MIDI stage's `StageKeys`).

use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub(crate) struct KeySet([u128; 16]);

impl KeySet {
    #[inline]
    pub(crate) fn insert(&mut self, channel: u8, key: u8) {
        self.0[usize::from(channel & 0x0F)] |= 1u128 << (key & 0x7F);
    }

    #[inline]
    pub(crate) fn remove(&mut self, channel: u8, key: u8) {
        self.0[usize::from(channel & 0x0F)] &= !(1u128 << (key & 0x7F));
    }

    #[inline]
    pub(crate) fn contains(&self, channel: u8, key: u8) -> bool {
        self.0[usize::from(channel & 0x0F)] & (1u128 << (key & 0x7F)) != 0
    }

    /// Every key of one channel gone.
    #[inline]
    pub(crate) fn clear_channel(&mut self, channel: u8) {
        self.0[usize::from(channel & 0x0F)] = 0;
    }

    #[inline]
    pub(crate) fn clear(&mut self) {
        self.0 = [0; 16];
    }

    #[inline]
    pub(crate) fn any(&self) -> bool {
        self.0.iter().any(|&keys| keys != 0)
    }

    /// Every channel's keys in one mask, bit `k` for key `k`.
    #[inline]
    pub(crate) fn keys_mask(&self) -> u128 {
        self.0.iter().fold(0, |all, keys| all | keys)
    }

    /// Calls `f(channel, key)` for every member, channels then keys ascending, and empties the
    /// set.
    pub(crate) fn drain(&mut self, mut f: impl FnMut(u8, u8)) {
        for (channel, keys) in self.0.iter_mut().enumerate() {
            for key in 0..128u8 {
                if *keys & (1u128 << key) != 0 {
                    f(channel as u8, key);
                }
            }
            *keys = 0;
        }
    }
}

/// A set of (channel, key) pairs the audio thread writes and the GUI or another worker reads:
/// 32 words of 64 bits, a key's bit at `slot` (channel * 128 + key). One writer, so `set` is a
/// load and a store, never a locked read-modify-write. Every access is `Relaxed`: the sets
/// are ordered by the block's own hand-offs (the track's lock, the graph's task hand-out), not
/// by these atomics.
pub(crate) struct AtomicKeySet {
    words: [AtomicU64; Self::WORDS],
    /// Some bit may be set (false: none is), so a block with nothing held checks one flag.
    any: AtomicBool,
}

impl AtomicKeySet {
    pub(crate) const WORDS: usize = 16 * 128 / 64;

    pub(crate) fn new() -> Self {
        Self {
            words: std::array::from_fn(|_| AtomicU64::new(0)),
            any: AtomicBool::new(false),
        }
    }

    /// The (channel, key) index the sets and the per-key arrays beside them share.
    #[inline]
    pub(crate) fn slot(channel: u8, key: u8) -> usize {
        usize::from(channel & 0x0F) * 128 + usize::from(key & 0x7F)
    }

    /// Puts the key in or takes it out; putting one in raises `any`.
    #[inline]
    pub(crate) fn set(&self, channel: u8, key: u8, on: bool) {
        let slot = Self::slot(channel, key);
        let (word, bit) = (&self.words[slot / 64], 1u64 << (slot % 64));
        let held = word.load(Ordering::Relaxed);
        word.store(if on { held | bit } else { held & !bit }, Ordering::Relaxed);
        if on {
            self.any.store(true, Ordering::Relaxed);
        }
    }

    #[inline]
    pub(crate) fn contains(&self, channel: u8, key: u8) -> bool {
        let slot = Self::slot(channel, key);
        self.words[slot / 64].load(Ordering::Relaxed) & (1u64 << (slot % 64)) != 0
    }

    /// Whether some key may be in the set.
    #[inline]
    pub(crate) fn any(&self) -> bool {
        self.any.load(Ordering::Relaxed)
    }

    /// Word `index` (keys `index * 64..`, bit `n` = slot `index * 64 + n`), for a join with
    /// another set's word.
    #[inline]
    pub(crate) fn word(&self, index: usize) -> u64 {
        self.words[index].load(Ordering::Relaxed)
    }

    /// Word `index`, emptied. Leaves `any` as it is.
    #[inline]
    pub(crate) fn take_word(&self, index: usize) -> u64 {
        self.words[index].swap(0, Ordering::Relaxed)
    }

    /// Empties the set (a set with nothing in it costs one load).
    #[inline]
    pub(crate) fn clear(&self) {
        // A load first: `stage_stops` clears an idle track's sets every block, and a swap is a
        // locked read-modify-write. One writer, so load and store are enough.
        if self.any.load(Ordering::Relaxed) {
            self.any.store(false, Ordering::Relaxed);
            for word in &self.words {
                word.store(0, Ordering::Relaxed);
            }
        }
    }

    /// Calls `f(word index, the word's keys)` for every word, emptying the set, unless it holds
    /// nothing.
    #[inline]
    pub(crate) fn take_all(&self, mut f: impl FnMut(usize, u64)) {
        if !self.any.load(Ordering::Relaxed) {
            return;
        }
        self.any.store(false, Ordering::Relaxed);
        for index in 0..Self::WORDS {
            f(index, self.take_word(index));
        }
    }
}

#[cfg(test)]
mod tests;
