//! Running counts of the voices that count against a limit, so a note-on reads them instead of
//! scanning the voice array for each. A voice counts while it is active and not stolen, under
//! its role: a note (the polyphony), a blend pair's far voice (the pairs) or a unison voice
//! (the unison cap). The engine updates them wherever a voice starts, is stolen or ends, and
//! `recount` is the check a debug build holds them to.

use crate::voice::{Role, Voice};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Tally {
    /// Notes counted against the polyphony (a pair's second voice is part of its note).
    pub notes: usize,
    /// Blend pairs with both voices still sounding.
    pub pairs: usize,
    pub unisons: usize,
}

impl Tally {
    fn count_mut(&mut self, role: Role) -> &mut usize {
        match role {
            Role::Main => &mut self.notes,
            Role::Far => &mut self.pairs,
            Role::Unison => &mut self.unisons,
        }
    }

    /// Counts `voice` in, as it stands now (nothing for an idle or stolen one).
    pub(crate) fn add(&mut self, voice: &Voice) {
        if let Some(role) = voice.counted_role() {
            *self.count_mut(role) += 1;
        }
    }

    /// Counts `voice` out, as it stands now: call before it changes state.
    pub(crate) fn remove(&mut self, voice: &Voice) {
        if let Some(role) = voice.counted_role() {
            *self.count_mut(role) -= 1;
        }
    }

    /// The counts worked out from the voices themselves.
    pub(crate) fn recount(voices: &[Voice]) -> Self {
        let mut tally = Self::default();
        voices.iter().for_each(|v| tally.add(v));
        tally
    }
}
