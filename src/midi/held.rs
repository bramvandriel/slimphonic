//! Which notes are down, per device and channel, and the tracks each went
//! to. A note-off follows its note-on to those tracks even when the live
//! targets changed in between, and a vanished device ends exactly its own
//! notes. Lives under the `LiveTargets` lock, on the MIDI thread, which may
//! allocate.

use std::collections::HashMap;
use std::sync::Arc;

use crate::audio::TrackHandle;

type Key = (u16, u8, u8);

/// A note to end, with the tracks it is sounding on.
pub(crate) struct Released {
    pub device: u16,
    pub channel: u8,
    pub note: u8,
    /// The channel the instrument received the note-on on.
    pub instrument_channel: u8,
    pub handles: Vec<Arc<TrackHandle>>,
}

#[derive(Default)]
pub(crate) struct HeldNotes {
    held: HashMap<Key, (u8, Vec<Arc<TrackHandle>>)>,
}

impl HeldNotes {
    /// Records a note-on that went to `handles`; a repeated note-on adds the
    /// tracks it reached this time. `instrument_channel` is the channel the
    /// instrument received it on, which the note-off must reuse.
    pub(crate) fn note_on(
        &mut self,
        device: u16,
        channel: u8,
        note: u8,
        instrument_channel: u8,
        handles: &[Arc<TrackHandle>],
    ) {
        let entry = self.held.entry((device, channel, note)).or_default();
        entry.0 = instrument_channel;
        for handle in handles {
            if !entry.1.iter().any(|h| Arc::ptr_eq(h, handle)) {
                entry.1.push(handle.clone());
            }
        }
    }

    /// The instrument channel and tracks the matching note-on went to (none
    /// if it was not held).
    pub(crate) fn note_off(
        &mut self,
        device: u16,
        channel: u8,
        note: u8,
    ) -> (u8, Vec<Arc<TrackHandle>>) {
        self.held
            .remove(&(device, channel, note))
            .unwrap_or_default()
    }

    /// The instrument channel and tracks a held note went to, leaving it held
    /// (none if it is not held).
    pub(crate) fn tracks_of(
        &self,
        device: u16,
        channel: u8,
        note: u8,
    ) -> Option<(u8, Vec<Arc<TrackHandle>>)> {
        self.held.get(&(device, channel, note)).cloned()
    }

    /// Takes every note `device` holds, on any channel.
    pub(crate) fn release_device(&mut self, device: u16) -> Vec<Released> {
        self.release_where(|key| key.0 == device)
    }

    pub(crate) fn release_all(&mut self) -> Vec<Released> {
        self.release_where(|_| true)
    }

    pub(crate) fn release_where(&mut self, pick: impl Fn(&Key) -> bool) -> Vec<Released> {
        let keys: Vec<Key> = self.held.keys().filter(|k| pick(k)).copied().collect();
        keys.into_iter()
            .filter_map(|key| {
                self.held
                    .remove(&key)
                    .map(|(instrument_channel, handles)| Released {
                        device: key.0,
                        channel: key.1,
                        note: key.2,
                        instrument_channel,
                        handles,
                    })
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.held.is_empty()
    }
}

#[cfg(test)]
mod tests;
