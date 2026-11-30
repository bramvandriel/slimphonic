//! Two primitives for loading foreign/untrusted content (a sample, a
//! MIDI file, an SFZ/IDF drum kit, a project) safely — see
//! `plans/20260924.UntrustedInputHardening.md` for the full reasoning.
//! Deliberately different in purpose and priority, and deliberately
//! used together at the same call sites:
//!
//! - [`LoadWarnings`] is the *primary* mechanism. It collects the
//!   non-fatal problems a lenient parse runs into (a malformed MIDI
//!   event skipped, an unresolvable project reference dropped, ...) so
//!   they can be reported to the user as one combined message, instead
//!   of either being silently dropped or — the bug this was built to
//!   fix — overwriting each other one at a time when a naive caller
//!   sets `status` fresh on every failure inside a loop. One
//!   instance per top-level operation (one per `open_project` call, one
//!   per MIDI import, ...), threaded through every sub-step of that
//!   operation, flushed exactly once at the end.
//! - [`load_guarded`] is the *backstop*, not the headline: it catches a
//!   genuinely unexpected panic during a load and turns it into a clean
//!   `Err` instead of taking the whole process down (this app has no
//!   process isolation). `catch_unwind` belongs at a boundary where a
//!   panic would otherwise unwind into foreign code or take down a
//!   thread the app cannot restart: the audio callback, plugin calls
//!   and loads of untrusted content. Its own wording is deliberately different
//!   from a validated rejection, so a real internal bug doesn't read to
//!   the user as if their file were simply invalid. It should never be
//!   what a user actually sees for a known-malformed file — that's what
//!   `LoadWarnings`, and each format's own validation, are for.

/// `rel` (read from a file) inside the project folder `dir`: only plain path parts, so
/// neither `..` nor an absolute path can name a file outside it.
pub(crate) fn plain_project_path(dir: &std::path::Path, rel: &str) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(rel);
    let plain = !rel.is_empty()
        && path
            .components()
            .all(|c| matches!(c, std::path::Component::Normal(_)));
    plain.then(|| dir.join(path))
}

/// The file a project file's path names, or one warning (naming `owner` and the path) and
/// `None`. An absolute path is read as it is only when `allow_absolute`: a sample outside the
/// project folder is written absolute on purpose, because an autosave does not copy media.
pub(crate) fn project_file_path(
    dir: &std::path::Path,
    rel: &str,
    allow_absolute: bool,
    owner: &str,
    warnings: &mut LoadWarnings,
) -> Option<std::path::PathBuf> {
    let path = std::path::Path::new(rel);
    let found = if allow_absolute && path.is_absolute() {
        Some(path.to_path_buf())
    } else {
        plain_project_path(dir, rel)
    };
    if found.is_none() {
        warnings.push(format!(
            "{owner}: the path {rel:?} leaves the project folder and was not read"
        ));
    }
    found
}

/// Non-fatal problems collected during one lenient load/import
/// operation. See the module's own doc comment for why this exists and
/// the one-instance-per-operation rule.
#[derive(Default)]
pub(crate) struct LoadWarnings(Vec<String>);

impl LoadWarnings {
    pub(crate) fn push(&mut self, reason: impl Into<String>) {
        self.0.push(reason.into());
    }

    /// Folds a nested `LoadWarnings` (e.g. one file's own partial-load
    /// warnings, inside a project load's own collector) into this one,
    /// tagging each with `prefix` so it's traceable back to what
    /// produced it once everything is flushed into one combined
    /// message.
    pub(crate) fn extend_from(&mut self, other: LoadWarnings, prefix: &str) {
        for reason in other.0 {
            self.0.push(format!("{prefix}: {reason}"));
        }
    }

    /// The recorded reasons, one per warning, for a panel that lists them itself.
    pub(crate) fn into_list(self) -> Vec<String> {
        self.0
    }

    /// `None` if nothing was recorded (the common case — don't show the
    /// user an empty success banner). Otherwise every warning joined
    /// into one message, `context` naming the operation ("Project
    /// loaded" style prefix) so the message reads as a whole sentence.
    pub(crate) fn into_status_message(self, context: &str) -> Option<String> {
        if self.0.is_empty() {
            None
        } else {
            Some(format!("{context}: {}", self.0.join("; ")))
        }
    }
}

/// Runs `op`, catching a panic and converting it into a plain `Err`
/// instead of unwinding through the caller and taking the whole
/// process down. `AssertUnwindSafe` inside, not on the caller: a load
/// operation closure routinely captures `&mut self`/other `!UnwindSafe`
/// references, and requiring every call site to reason about unwind
/// safety itself would defeat the point of a wrapper meant to make the
/// safe thing the easy thing. Mirrors `audio::render_in_blocks`'s own
/// `catch_unwind(AssertUnwindSafe(...))` shape for the real-time
/// callback — same technique, same reasoning, a different thread.
pub(crate) fn load_guarded<T>(op: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    match std::panic::catch_unwind(std::panic::AssertUnwindSafe(op)) {
        Ok(result) => result,
        Err(_) => Err(
            "Something unexpected happened while loading this -- please report it as a bug."
                .to_string(),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn empty_warnings_produce_no_status_message() {
        let warnings = LoadWarnings::default();
        assert_eq!(warnings.into_status_message("Project loaded"), None);
    }

    #[test]
    fn multiple_warnings_combine_into_one_message() {
        let mut warnings = LoadWarnings::default();
        warnings.push("clip A: truncated");
        warnings.push("clip B: missing file");
        let msg = warnings.into_status_message("Project loaded").unwrap();
        assert!(msg.contains("clip A: truncated"));
        assert!(msg.contains("clip B: missing file"));
        // Both warnings visible in one message is the entire point --
        // this is the scenario the overwrite bug this module fixes
        // would have lost the first of.
    }

    #[test]
    fn extend_from_tags_each_nested_warning_with_its_prefix() {
        let mut project_warnings = LoadWarnings::default();
        let mut file_warnings = LoadWarnings::default();
        file_warnings.push("track 2 was truncated");
        project_warnings.extend_from(file_warnings, "clip_a.mid");
        let msg = project_warnings
            .into_status_message("Project loaded with issues")
            .unwrap();
        assert!(msg.contains("clip_a.mid: track 2 was truncated"));
    }

    #[test]
    fn load_guarded_converts_a_panic_into_a_clean_err() {
        let result: Result<i32, String> = load_guarded(|| panic!("boom"));
        assert!(result.is_err());
    }

    #[test]
    fn load_guarded_passes_a_normal_result_through_unchanged() {
        let ok: Result<i32, String> = load_guarded(|| Ok(42));
        assert_eq!(ok, Ok(42));
        let err: Result<i32, String> = load_guarded(|| Err("nope".to_string()));
        assert_eq!(err, Err("nope".to_string()));
    }
}
