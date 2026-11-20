//! A set of (channel, key) pairs, one bit each: 16 channels of 128 keys. `Copy`, fixed size,
//! no allocation and no lock, so the audio thread may own one (`plugin_sleep::HeldNotes`) and a
//! sender thread another (`midi::note_sender`). Channel and key are masked to 4 and 7 bits.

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

#[cfg(test)]
mod tests;
