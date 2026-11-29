//! The one id source: every track, library clip, clip instance and effect slot takes its id
//! here. An id is random and below 2^53 (`app_project_io::MAX_SAVED_ID`), never 0, never one
//! this process already handed out or loaded, so two machines adding to one project do not
//! collide and an id, once made, is never renumbered. Saved ids load unchanged (`claim`).
//!
//! The source is process-wide (effect slots are made far from the app). Tests get a
//! per-thread counter from 0 instead, so a test reads its ids; `use_random_ids_on_this_thread`
//! switches a test to the real thing.

use crate::ClipKind;
use std::collections::{hash_map::RandomState, HashSet};
use std::hash::{BuildHasher, Hasher};

/// Ids stay exact in an `f64` and `+ 1` never wraps.
const ID_BITS: u32 = 53;

/// What an id names: a separate id space per kind, so a test's first track and first clip
/// are both 0 and the saved file keeps its per-kind shape.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum IdKind {
    Track,
    /// A library clip.
    Clip(ClipKind),
    /// One placement on a lane.
    Instance(ClipKind),
    /// A slot in an audio or MIDI effects chain.
    Effect,
}

impl IdKind {
    const COUNT: usize = 8;

    fn index(self) -> usize {
        let clip = |k: ClipKind| match k {
            ClipKind::Midi => 0,
            ClipKind::Sample => 1,
            ClipKind::Automation => 2,
        };
        match self {
            IdKind::Track => 0,
            IdKind::Clip(k) => 1 + clip(k),
            IdKind::Instance(k) => 4 + clip(k),
            IdKind::Effect => 7,
        }
    }
}

struct Source {
    /// `None`: ids count up from 0 (tests).
    random: Option<RandomState>,
    draws: u64,
    counters: [u64; IdKind::COUNT],
    /// Every id handed out or loaded, per kind.
    seen: [HashSet<u64>; IdKind::COUNT],
    /// The id `peek` promised: the next `fresh` of that kind returns it.
    pending: [Option<u64>; IdKind::COUNT],
}

impl Source {
    fn new(random: bool) -> Self {
        Self {
            random: random.then(RandomState::new),
            draws: 0,
            counters: [0; IdKind::COUNT],
            seen: Default::default(),
            pending: [None; IdKind::COUNT],
        }
    }

    fn draw(&mut self, kind: IdKind) -> u64 {
        let i = kind.index();
        loop {
            let id = match &self.random {
                Some(state) => {
                    let mut hasher = state.build_hasher();
                    hasher.write_u64(self.draws);
                    self.draws += 1;
                    hasher.finish() & ((1 << ID_BITS) - 1)
                }
                None => {
                    self.counters[i] += 1;
                    self.counters[i] - 1
                }
            };
            let wanted = id != 0 || self.random.is_none();
            if wanted && self.seen[i].insert(id) {
                return id;
            }
        }
    }

    fn fresh(&mut self, kind: IdKind) -> u64 {
        match self.pending[kind.index()].take() {
            Some(id) => id,
            None => self.draw(kind),
        }
    }

    fn peek(&mut self, kind: IdKind) -> u64 {
        let id = self.fresh(kind);
        self.pending[kind.index()] = Some(id);
        id
    }

    fn claim(&mut self, kind: IdKind, id: u64) {
        let i = kind.index();
        self.seen[i].insert(id);
        if self.pending[i] == Some(id) {
            self.pending[i] = None;
        }
    }
}

#[cfg(not(test))]
fn with_source<R>(f: impl FnOnce(&mut Source) -> R) -> R {
    use crate::lock::LockIgnorePoison;
    static SOURCE: std::sync::LazyLock<std::sync::Mutex<Source>> =
        std::sync::LazyLock::new(|| std::sync::Mutex::new(Source::new(true)));
    f(&mut SOURCE.lock_ignore_poison())
}

#[cfg(test)]
fn with_source<R>(f: impl FnOnce(&mut Source) -> R) -> R {
    thread_local! {
        static SOURCE: std::cell::RefCell<Source> = std::cell::RefCell::new(Source::new(false));
    }
    SOURCE.with(|s| f(&mut s.borrow_mut()))
}

/// A test that wants the production source (random ids) on its thread.
#[cfg(test)]
pub(crate) fn use_random_ids_on_this_thread() {
    with_source(|s| *s = Source::new(true));
}

/// A fresh id for `kind`, for code with no app at hand (an effect slot).
pub(crate) fn fresh_id(kind: IdKind) -> u64 {
    with_source(|s| s.fresh(kind))
}

/// The id source's handle on the app: the group `SlimphonicApp::ids`.
pub(crate) struct IdCounters;

impl IdCounters {
    pub(crate) fn new() -> Self {
        Self
    }

    /// A new project starts over: nothing is handed out or loaded.
    pub(crate) fn reset(&mut self) {
        with_source(|s| *s = Source::new(s.random.is_some()));
    }

    pub(crate) fn fresh(&self, kind: IdKind) -> u64 {
        fresh_id(kind)
    }

    /// How many ids of `kind` exist: handed out or loaded, not counting a `peek`'s promise.
    #[cfg(test)]
    pub(crate) fn made(&self, kind: IdKind) -> u64 {
        with_source(|s| {
            (s.seen[kind.index()].len() - usize::from(s.pending[kind.index()].is_some())) as u64
        })
    }

    /// The id the next `fresh` of `kind` returns, for code that must name it before the row
    /// loop borrows the tracks; `claim` it when the object is made.
    pub(crate) fn peek(&self, kind: IdKind) -> u64 {
        with_source(|s| s.peek(kind))
    }

    /// `id` is in use (loaded from a file, or made from a `peek`): never hand it out.
    pub(crate) fn claim(&self, kind: IdKind, id: u64) {
        with_source(|s| s.claim(kind, id));
    }
}

/// The ids one project load has kept so far: a second object with the same saved id (a
/// hand-edited file) gets a fresh one and a warning.
#[derive(Default)]
pub(crate) struct LoadedIds(HashSet<(IdKind, u64)>);

impl LoadedIds {
    /// The id the loaded object keeps: its saved id, or a fresh one when the file has none or
    /// an earlier object of the same kind took it. `what` names the object for the warning.
    pub(crate) fn adopt(
        &mut self,
        ids: &IdCounters,
        kind: IdKind,
        saved: Option<u64>,
        what: &str,
        warnings: &mut crate::load_safety::LoadWarnings,
    ) -> u64 {
        match saved {
            Some(id) if self.0.insert((kind, id)) => {
                ids.claim(kind, id);
                id
            }
            Some(id) => {
                warnings.push(format!(
                    "{what}: its id {id} was already taken by another one of the same kind; \
                     it got a new id"
                ));
                self.fresh(ids, kind)
            }
            None => self.fresh(ids, kind),
        }
    }

    fn fresh(&mut self, ids: &IdCounters, kind: IdKind) -> u64 {
        let id = ids.fresh(kind);
        self.0.insert((kind, id));
        id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_test_source_counts_from_zero_per_kind_and_skips_claimed_ids() {
        let mut ids = IdCounters::new();
        assert_eq!(ids.fresh(IdKind::Track), 0);
        assert_eq!(ids.fresh(IdKind::Track), 1);
        assert_eq!(ids.fresh(IdKind::Effect), 0, "each kind counts alone");
        ids.claim(IdKind::Track, 2);
        assert_eq!(
            ids.fresh(IdKind::Track),
            3,
            "a loaded id is never handed out"
        );
        ids.reset();
        assert_eq!(ids.fresh(IdKind::Track), 0);
    }

    #[test]
    fn a_peeked_id_is_the_next_fresh_one_until_it_is_claimed() {
        let ids = IdCounters::new();
        let peeked = ids.peek(IdKind::Instance(ClipKind::Midi));
        assert_eq!(ids.peek(IdKind::Instance(ClipKind::Midi)), peeked);
        assert_eq!(ids.fresh(IdKind::Instance(ClipKind::Midi)), peeked);
        assert_ne!(ids.peek(IdKind::Instance(ClipKind::Midi)), peeked);
    }

    #[test]
    fn random_ids_are_below_two_to_the_53rd_never_zero_and_never_repeat() {
        use_random_ids_on_this_thread();
        let ids = IdCounters::new();
        let mut made = HashSet::new();
        for _ in 0..5000 {
            let id = ids.fresh(IdKind::Track);
            assert!(id != 0 && id < 1 << 53, "{id}");
            assert!(made.insert(id), "{id} handed out twice");
        }
    }

    #[test]
    fn two_random_sources_do_not_hand_out_the_same_ids() {
        let (mut a, mut b) = (Source::new(true), Source::new(true));
        let a: HashSet<u64> = (0..1000).map(|_| a.fresh(IdKind::Track)).collect();
        let b: HashSet<u64> = (0..1000).map(|_| b.fresh(IdKind::Track)).collect();
        assert!(a.is_disjoint(&b));
    }

    #[test]
    fn a_second_object_with_a_taken_saved_id_gets_a_new_one_and_a_warning() {
        let ids = IdCounters::new();
        let mut loaded = LoadedIds::default();
        let mut warnings = crate::load_safety::LoadWarnings::default();
        let kind = IdKind::Track;
        let first = loaded.adopt(&ids, kind, Some(5), "track 1", &mut warnings);
        let second = loaded.adopt(&ids, kind, Some(5), "track 2", &mut warnings);
        let absent = loaded.adopt(&ids, kind, None, "track 3", &mut warnings);
        assert_eq!(first, 5);
        assert!(second != 5 && absent != 5 && second != absent);
        assert_eq!(warnings.into_list().len(), 1, "only the clash is reported");
    }
}
