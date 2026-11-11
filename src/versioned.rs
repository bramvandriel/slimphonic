//! A value that numbers its own changes, so a per-frame pass can ask "did this change?" with
//! one integer compare instead of walking the value (`MidiClip::notes`, read by
//! `SlimphonicApp::publish_midi_notes`).

use std::sync::atomic::{AtomicU64, Ordering};

/// Handed out to every new value and every `DerefMut`, so two values never share a number
/// unless one is a clone of the other (and unchanged since).
static NEXT_GENERATION: AtomicU64 = AtomicU64::new(1);

fn next_generation() -> u64 {
    NEXT_GENERATION.fetch_add(1, Ordering::Relaxed)
}

/// `T` plus the generation of its last possible change. Reading derefs without a bump;
/// every `&mut` access bumps it, even one that ends up writing nothing (a missed bump would
/// be an edit not heard; a spare one costs one comparison of the result).
#[derive(Clone, Debug)]
pub(crate) struct Versioned<T> {
    value: T,
    generation: u64,
}

impl<T> Versioned<T> {
    pub(crate) fn new(value: T) -> Self {
        Self {
            value,
            generation: next_generation(),
        }
    }

    /// Names this value's current content: equal generations mean no `&mut` access between.
    pub(crate) fn generation(&self) -> u64 {
        self.generation
    }
}

impl<T: Default> Default for Versioned<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> From<T> for Versioned<T> {
    fn from(value: T) -> Self {
        Self::new(value)
    }
}

impl<T: PartialEq> PartialEq for Versioned<T> {
    fn eq(&self, other: &Self) -> bool {
        self.value == other.value
    }
}

impl<T> std::ops::Deref for Versioned<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.value
    }
}

impl<T> std::ops::DerefMut for Versioned<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.generation = next_generation();
        &mut self.value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reading_keeps_the_generation_and_writing_changes_it() {
        let mut v = Versioned::new(vec![1, 2]);
        let before = v.generation();
        assert_eq!(v.len(), 2);
        assert_eq!(v.generation(), before, "a read is no change");
        v.push(3);
        assert_ne!(v.generation(), before);
    }

    #[test]
    fn a_clone_shares_the_generation_until_either_changes() {
        let mut a = Versioned::new(vec![1]);
        let mut b = a.clone();
        assert_eq!(a.generation(), b.generation());
        a.push(2);
        b.push(3);
        assert_ne!(
            a.generation(),
            b.generation(),
            "diverged copies never match"
        );
    }
}
