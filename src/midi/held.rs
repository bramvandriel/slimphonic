//! Which notes are down, per device and channel, and the tracks each went
//! to with the source each copy was routed with. A note-off follows its
//! note-on to those tracks, recorded where the on was, even when the live
//! targets changed in between, and a vanished device ends exactly its own
//! notes. Lives under the `LiveTargets` lock, on the MIDI thread, which may
//! allocate.

use std::collections::HashMap;
use std::sync::Arc;

use crate::audio::TrackHandle;
use crate::live_events::LiveSource;

type Key = (u16, u8, u8);

/// One track a note-on reached, with the source it was routed with: every later event of
/// that note goes there tagged the same (`LiveSource::for_held_note`).
pub(crate) type HeldCopy = (Arc<TrackHandle>, LiveSource);

/// A note to end, with the copies it is sounding as.
pub(crate) struct Released {
    pub note: u8,
    /// The channel the instrument received the note-on on.
    pub instrument_channel: u8,
    pub copies: Vec<HeldCopy>,
    /// Ended by a key press that replaces it (Latch), so its off is timed with that press.
    pub latch_release: bool,
}

/// One held note: where it went, and whether its key is still down.
struct Held {
    instrument_channel: u8,
    copies: Vec<HeldCopy>,
    /// The key is physically down. The computer keyboard lifts it before
    /// its note-off, which waits out the release grace.
    down: bool,
    /// Its key is up and Latch keeps it sounding until the device's next
    /// press from no key down.
    latched: bool,
}

#[derive(Default)]
pub(crate) struct HeldNotes {
    held: HashMap<Key, Held>,
    /// The Play helpers' Latch: a key let go leaves its note sounding.
    latch: bool,
}

impl HeldNotes {
    /// Records a note-on that went to `copies`; a repeated note-on adds the
    /// tracks it reached this time and retags the ones it reached again.
    /// `instrument_channel` is the channel the instrument received it on,
    /// which the note-off must reuse. Returns the
    /// latched notes this press replaces, whose offs go before its on: all of
    /// the device's when none of its keys is down, else this key's own. They
    /// are marked `latch_release`, so the live hold times them with the on.
    pub(crate) fn note_on(
        &mut self,
        device: u16,
        channel: u8,
        note: u8,
        instrument_channel: u8,
        copies: &[HeldCopy],
    ) -> Vec<Released> {
        let key = (device, channel, note);
        let mut replaced = if self.keys_down(device) == 0 {
            self.take_where(|k, held| k.0 == device && held.latched)
        } else {
            self.take_where(|k, held| *k == key && held.latched)
        };
        for released in &mut replaced {
            released.latch_release = true;
        }
        let entry = self.held.entry(key).or_insert_with(|| Held {
            instrument_channel,
            copies: Vec::new(),
            down: true,
            latched: false,
        });
        entry.instrument_channel = instrument_channel;
        entry.down = true;
        for (handle, source) in copies {
            match entry
                .copies
                .iter_mut()
                .find(|(h, _)| Arc::ptr_eq(h, handle))
            {
                Some(copy) => copy.1 = *source,
                None => entry.copies.push((handle.clone(), *source)),
            }
        }
        replaced
    }

    /// The key went up: the note to end now, or `None` when it was not held
    /// or Latch keeps it sounding.
    pub(crate) fn note_off(&mut self, device: u16, channel: u8, note: u8) -> Option<Released> {
        let key = (device, channel, note);
        self.key_up(device, channel, note);
        if self.held.get(&key)?.latched {
            return None;
        }
        self.take_where(|k, _| *k == key).pop()
    }

    /// The key went up before its note-off is due (the computer keyboard's
    /// release grace): it no longer counts as down, and Latch marks it now.
    pub(crate) fn key_up(&mut self, device: u16, channel: u8, note: u8) {
        if let Some(held) = self.held.get_mut(&(device, channel, note)) {
            if held.down {
                held.down = false;
                held.latched = self.latch;
            }
        }
    }

    /// The key went down again inside its release grace (an auto-repeat
    /// release+press pair): it counts as down and is no longer latched.
    pub(crate) fn key_down_again(&mut self, device: u16, channel: u8, note: u8) {
        if let Some(held) = self.held.get_mut(&(device, channel, note)) {
            held.down = true;
            held.latched = false;
        }
    }

    /// Switches Latch; switching it off returns the latched notes to end
    /// (a key still down keeps sounding).
    pub(crate) fn set_latch(&mut self, on: bool) -> Vec<Released> {
        self.latch = on;
        if on {
            Vec::new()
        } else {
            self.take_where(|_, held| held.latched)
        }
    }

    /// The device's keys physically down, over every channel: an MPE
    /// controller's key counts once, on its own member channel.
    fn keys_down(&self, device: u16) -> usize {
        self.held
            .iter()
            .filter(|(key, held)| key.0 == device && held.down)
            .count()
    }

    /// The instrument channel and copies of a held note, leaving it held
    /// (none if it is not held).
    pub(crate) fn copies_of(
        &self,
        device: u16,
        channel: u8,
        note: u8,
    ) -> Option<(u8, Vec<HeldCopy>)> {
        self.held
            .get(&(device, channel, note))
            .map(|held| (held.instrument_channel, held.copies.clone()))
    }

    /// Takes every note `device` holds, on any channel, latched or not; its
    /// keys then count as up.
    pub(crate) fn release_device(&mut self, device: u16) -> Vec<Released> {
        self.release_where(|key| key.0 == device)
    }

    pub(crate) fn release_all(&mut self) -> Vec<Released> {
        self.release_where(|_| true)
    }

    pub(crate) fn release_where(&mut self, pick: impl Fn(&Key) -> bool) -> Vec<Released> {
        self.take_where(|key, _| pick(key))
    }

    /// The one way a note leaves the table: removed and returned to end.
    fn take_where(&mut self, pick: impl Fn(&Key, &Held) -> bool) -> Vec<Released> {
        let mut keys: Vec<Key> = self
            .held
            .iter()
            .filter(|(k, held)| pick(k, held))
            .map(|(k, _)| *k)
            .collect();
        // Lowest key first, whatever the map's order: a chord ends the same way every time.
        keys.sort_unstable();
        keys.into_iter()
            .filter_map(|key| {
                self.held.remove(&key).map(|held| Released {
                    note: key.2,
                    instrument_channel: held.instrument_channel,
                    copies: held.copies,
                    latch_release: false,
                })
            })
            .collect()
    }

    #[cfg(test)]
    pub(crate) fn latch(&self) -> bool {
        self.latch
    }

    #[cfg(test)]
    pub(crate) fn is_empty(&self) -> bool {
        self.held.is_empty()
    }
}

#[cfg(test)]
mod tests;
