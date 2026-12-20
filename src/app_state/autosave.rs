//! What is on disk and when the next automatic write is due: the pair `(edit revision, plugin
//! hash)` each tier last wrote, the quiet/cap timers, the state files the last Full or Manual
//! write produced, and the last failure. Memory only. The scheduler is `app_autosave.rs`; `due` is pure so the tests call it directly.

use std::collections::HashMap;

/// A write is due this long after the last change.
pub(crate) const AUTOSAVE_QUIET_SECS: f64 = 5.0;
/// A write is due this long after the last write however steadily the project changes.
pub(crate) const AUTOSAVE_CAP_SECS: f64 = 60.0;

/// An autosave version is due after this much editing.
pub(crate) const AUTOSAVE_VERSION_SECS: f64 = 900.0;

/// `(edit revision, plugin hash)`: one number pair for "what the session looks like".
pub(crate) type ChangePair = (u64, u64);

/// How much of the project a write covers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum SaveTier {
    /// Ctrl+S, Save As, the questions: media copied in, frozen files moved, recent entry.
    Manual,
    /// Autosave with the transport stopped: model, `.mid` files and every plugin's state.
    Full,
    /// Autosave while it plays: model and `.mid` files, no plugin asked, no fsync.
    Model,
}

/// The plugin a state file belongs to.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub(crate) enum StateOwner {
    Instrument(u64),
    Effect(u64),
}

/// The state file (relative path) each plugin got, beside the plugin it was made for.
pub(crate) type StatePaths = HashMap<StateOwner, (crate::plugin_source::PluginSource, String)>;

#[derive(Default)]
pub(crate) struct AutosaveState {
    /// The pair at the last Manual or Full write, New or Open: the title asterisk's basis.
    pub(super) last_full: Option<ChangePair>,
    /// The pair at the last write of any tier: the basis while the transport plays.
    pub(crate) last_model: Option<ChangePair>,
    /// The pair `note_change` saw last.
    last_seen: Option<ChangePair>,
    /// When the pair last moved.
    last_change_at: f64,
    /// The last write, or the start of a run of changes that began after a quiet spell, so
    /// the cap counts editing time and not the idle time before it.
    last_write_at: f64,
    /// The state file each plugin got in the last Full or Manual write (relative path).
    pub(crate) state_paths: StatePaths,
    /// The last autosave failure shown; the same message is not shown again until a write
    /// succeeds.
    pub(crate) failed: Option<String>,
    /// The Sound, Lane and Clip pieces the session has on disk and holds in the song: filled
    /// on open from what joined and by every save, so a save tombstones only what the session
    /// had and removed, never a piece it did not load.
    pub(crate) live: std::collections::HashSet<crate::project::pieces::PieceName>,
    /// The `order` keys those pieces hold: a track or clip that did not move keeps its key.
    pub(crate) order_keys: std::collections::HashMap<u64, String>,
    /// The state files (relative to the song) the open's pieces, each Full or Manual save and
    /// each version dropped since named: the only ones a sweep may delete, so another computer's newer file stays.
    pub(crate) known_state: std::collections::HashSet<std::path::PathBuf>,
    /// The session's first write has already kept the project as it was opened.
    pub(crate) versioned_open: bool,
    /// Seconds of editing since the last version, counted as the cap counts: a change adds the
    /// time since the one before it, at most the quiet time.
    pub(crate) editing_secs: f64,
    /// Hashes of the files the last write wrote: an unchanged one is not written again.
    pub(crate) written: super::WrittenFiles,
}

/// See `AutosaveState::take_files`.
pub(crate) struct KnownFiles {
    state_paths: StatePaths,
    written: super::WrittenFiles,
    live: std::collections::HashSet<crate::project::pieces::PieceName>,
    order_keys: std::collections::HashMap<u64, String>,
    known_state: std::collections::HashSet<std::path::PathBuf>,
    failed: Option<String>,
}

impl AutosaveState {
    /// A pair that is now on disk (a Manual or Full write, or the baseline of a fresh or
    /// opened project). `now` restarts the timers.
    pub(crate) fn mark_full(&mut self, now: f64, pair: ChangePair) {
        self.last_full = Some(pair);
        self.last_model = Some(pair);
        self.last_seen = Some(pair);
        self.last_change_at = now;
        self.last_write_at = now;
    }

    /// Both pairs a Manual or Full write set, for a Save As that fails after its write (the pack).
    pub(crate) fn written_pairs(&self) -> (Option<ChangePair>, Option<ChangePair>) {
        (self.last_full, self.last_model)
    }

    pub(crate) fn restore_written_pairs(
        &mut self,
        pairs: (Option<ChangePair>, Option<ChangePair>),
    ) {
        (self.last_full, self.last_model) = pairs;
    }

    /// Whether a write holds a state newer than edit revision `revision`.
    pub(crate) fn written_past(&self, revision: u64) -> bool {
        [self.last_full, self.last_model]
            .into_iter()
            .flatten()
            .any(|(written, _)| written > revision)
    }

    /// A Model write: plugin state on disk is older than the model.
    pub(crate) fn mark_model(&mut self, now: f64, pair: ChangePair) {
        self.last_model = Some(pair);
        self.last_write_at = now;
    }

    /// Called every poll with the current pair: remembers when it last moved.
    pub(crate) fn note_change(&mut self, now: f64, pair: ChangePair) {
        if self.last_seen == Some(pair) {
            return;
        }
        if now - self.last_change_at >= AUTOSAVE_QUIET_SECS {
            self.last_write_at = now;
        }
        self.editing_secs += (now - self.last_change_at).clamp(0.0, AUTOSAVE_QUIET_SECS);
        self.last_seen = Some(pair);
        self.last_change_at = now;
    }

    /// 15 minutes of editing have passed since the last version of any kind.
    pub(crate) fn timed_version_due(&self) -> bool {
        self.editing_secs >= AUTOSAVE_VERSION_SECS
    }

    /// A version was written: the editing time starts over.
    pub(crate) fn version_written(&mut self) {
        self.editing_secs = 0.0;
    }

    /// The tier to write now, if any. Nothing while `blocked`; otherwise the pair is compared
    /// with the one the tier that would run last wrote.
    pub(crate) fn due(
        &self,
        now: f64,
        pair: ChangePair,
        playing: bool,
        blocked: bool,
    ) -> Option<SaveTier> {
        if blocked {
            return None;
        }
        let basis = if playing {
            self.last_model
        } else {
            self.last_full
        };
        if basis == Some(pair) {
            return None;
        }
        let waited = now - self.last_change_at >= AUTOSAVE_QUIET_SECS
            || now - self.last_write_at >= AUTOSAVE_CAP_SECS;
        waited.then_some(if playing {
            SaveTier::Model
        } else {
            SaveTier::Full
        })
    }

    /// A write failed: retry after the quiet time, and say whether this message is new.
    pub(crate) fn note_failure(&mut self, now: f64, message: &str) -> bool {
        self.last_change_at = now;
        let is_new = self.failed.as_deref() != Some(message);
        self.failed = Some(message.to_string());
        is_new
    }

    /// The folder is another one or no longer what the last write left: until an open learns
    /// what it holds, a save writes every piece.
    pub(crate) fn forget_disk(&mut self) {
        self.written.clear();
        self.live.clear();
        self.order_keys = Default::default();
        self.known_state.clear();
    }

    /// What the autosave knows of the folder's files, taken out (a Save As into another folder
    /// starts knowing nothing); `restore_files` puts it back if that save fails.
    pub(crate) fn take_files(&mut self) -> KnownFiles {
        KnownFiles {
            state_paths: std::mem::take(&mut self.state_paths),
            written: std::mem::take(&mut self.written),
            live: std::mem::take(&mut self.live),
            order_keys: std::mem::take(&mut self.order_keys),
            known_state: std::mem::take(&mut self.known_state),
            failed: self.failed.take(),
        }
    }

    pub(crate) fn restore_files(&mut self, files: KnownFiles) {
        self.state_paths = files.state_paths;
        self.written = files.written;
        self.live = files.live;
        self.order_keys = files.order_keys;
        self.known_state = files.known_state;
        self.failed = files.failed;
    }

    /// New or Open: nothing of the previous project's files is known.
    pub(crate) fn forget_files(&mut self) {
        self.forget_disk();
        self.state_paths.clear();
        self.failed = None;
    }
}

#[cfg(test)]
thread_local! {
    static STATE_FETCHES: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test counter: a plugin was asked for its state on this thread (the GUI thread saves).
#[cfg(test)]
pub(crate) fn count_state_fetch() {
    STATE_FETCHES.with(|n| n.set(n.get() + 1));
}

#[cfg(test)]
thread_local! {
    /// Test counter: the looks the piece watch took on this thread.
    pub(crate) static LOOKS: std::cell::Cell<usize> = const { std::cell::Cell::new(0) };
}

/// Test counter: how many plugins were asked for their state on this thread so far.
#[cfg(test)]
pub(crate) fn state_fetches() -> usize {
    STATE_FETCHES.with(std::cell::Cell::get)
}
