//! The Status bar's one notice and how long it lives: an Info fades after `INFO_SECS`, a
//! Warn or an Error stays until replaced or clicked away, and so does a notice that carries a
//! `StatusAction` (a one-click offer). `post` is the one rule for what shows when notices
//! arrive close together.

/// How long an Info stays, in `ui_time` seconds; it fades out over the last `FADE_SECS`.
pub(crate) const INFO_SECS: f64 = 4.0;
pub(crate) const FADE_SECS: f64 = 0.5;
/// A notice is safe from a less severe newcomer for this long.
pub(crate) const HOLD_SECS: f64 = 1.0;

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) enum Severity {
    /// A confirmation or progress line.
    Info,
    /// Degraded but working, or an action refused.
    Warn,
    /// A failure the user has to act on.
    Error,
}

/// A one-click offer a notice carries; the Status bar draws it as a pill and hands it back
/// when clicked, and the app applies it (`SlimphonicApp::apply_status_action`). A new offer is
/// a new variant here, its `label`, and one arm in `apply_status_action`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum StatusAction {
    /// Make this tempo the project's start tempo.
    AdoptTempo(f32),
    /// Write to a song another session may still have open.
    OpenAnyway,
    /// Ask whether to take over a piece another holds or a save left unwritten.
    TakeOver(crate::project::pieces::PieceName),
    /// Open About, whose report has the crash the start found in it.
    Report,
}

impl StatusAction {
    pub(crate) fn label(self) -> String {
        match self {
            Self::AdoptTempo(bpm) => format!("Use {} BPM", crate::app_tempo_menu::trimmed_bpm(bpm)),
            Self::OpenAnyway => "Open anyway".to_string(),
            Self::TakeOver(_) => "Take over…".to_string(),
            Self::Report => "Report…".to_string(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Notice {
    pub(crate) severity: Severity,
    pub(crate) text: String,
    pub(crate) action: Option<StatusAction>,
    /// `ui_time` it was posted at.
    pub(crate) posted: f64,
}

impl Notice {
    fn same_content_as(
        &self,
        severity: Severity,
        text: &str,
        action: Option<StatusAction>,
    ) -> bool {
        self.severity == severity && self.text == text && self.action == action
    }

    fn same_content(&self, other: &Notice) -> bool {
        self.same_content_as(other.severity, &other.text, other.action)
    }
}

#[derive(Debug, Default)]
pub(crate) struct StatusLine {
    /// `ui_time` of this frame, set by `tick`, so a writer needs no clock.
    now: f64,
    notice: Option<Notice>,
    /// Notices of a state, one per source key, in pin order.
    pinned: Vec<(&'static str, Notice)>,
    /// The pinned notices the user clicked away, one per key: pinned again only with other
    /// text.
    dismissed: Vec<(&'static str, String)>,
    /// For `post_limited`: per source key, when and at what severity it last posted.
    limited: Vec<(&'static str, f64, Severity)>,
}

impl StatusLine {
    /// A line already showing `text` (start-up problems), as a Warn.
    pub(crate) fn starting_with(text: Option<String>) -> Self {
        let mut line = Self::default();
        line.set(Severity::Warn, text);
        line
    }

    pub(crate) fn info(&mut self, text: impl Into<String>) {
        self.post(Severity::Info, text.into());
    }

    pub(crate) fn warn(&mut self, text: impl Into<String>) {
        self.post(Severity::Warn, text.into());
    }

    pub(crate) fn error(&mut self, text: impl Into<String>) {
        self.post(Severity::Error, text.into());
    }

    /// The one rule: the same notice again only restarts its time; otherwise a newcomer
    /// replaces the showing one unless that is more severe and younger than `HOLD_SECS`.
    pub(crate) fn post(&mut self, severity: Severity, text: String) {
        self.post_with(severity, text, None);
    }

    /// `post` for a notice that offers `action`; it stays until replaced, clicked or acted on.
    pub(crate) fn offer(&mut self, text: String, action: StatusAction) {
        self.post_with(Severity::Info, text, Some(action));
    }

    pub(crate) fn post_with(
        &mut self,
        severity: Severity,
        text: String,
        action: Option<StatusAction>,
    ) {
        if let Some(shown) = &mut self.notice {
            if shown.same_content_as(severity, &text, action) {
                shown.posted = self.now;
                return;
            }
            if shown.severity > severity && self.now - shown.posted < HOLD_SECS {
                return;
            }
        }
        self.notice = Some(Notice {
            severity,
            text,
            action,
            posted: self.now,
        });
    }

    /// `post` for a source that may repeat every frame: at most once per `min_secs` under
    /// `key`, except a notice more severe than that source's last, which goes through.
    pub(crate) fn post_limited(
        &mut self,
        key: &'static str,
        min_secs: f64,
        severity: Severity,
        text: String,
    ) {
        match self.limited.iter_mut().find(|(k, ..)| *k == key) {
            Some((_, at, last)) => {
                if self.now - *at < min_secs && severity <= *last {
                    return;
                }
                (*at, *last) = (self.now, severity);
            }
            None => self.limited.push((key, self.now, severity)),
        }
        self.post(severity, text);
    }

    /// Posts `text`, or clears the line when there is none: for a step that may or may not
    /// have something to say.
    pub(crate) fn set(&mut self, severity: Severity, text: Option<String>) {
        match text {
            Some(text) => self.post(severity, text),
            None => self.notice = None,
        }
    }

    /// Rewrites the showing notice's text (a note added to it), keeping its severity and age.
    pub(crate) fn amend(&mut self, with: impl FnOnce(&str) -> String) {
        if let Some(notice) = &mut self.notice {
            notice.text = with(&notice.text);
        }
    }

    pub(crate) fn clear(&mut self) {
        self.notice = None;
    }

    /// Pins a notice under `key`, replacing that key's notice in place. A notice the user
    /// dismissed does not come back with the same text.
    pub(crate) fn pin(
        &mut self,
        key: &'static str,
        severity: Severity,
        text: String,
        action: Option<StatusAction>,
    ) {
        if self.dismissed.iter().any(|(k, t)| *k == key && *t == text) {
            // The state is back at the dismissed text: what showed meanwhile is out of date.
            self.pinned.retain(|(k, _)| *k != key);
            return;
        }
        let notice = Notice {
            severity,
            text,
            action,
            posted: self.now,
        };
        match self.pinned.iter_mut().find(|(k, _)| *k == key) {
            Some((_, shown)) if shown.same_content(&notice) => {}
            Some((_, shown)) => *shown = notice,
            None => self.pinned.push((key, notice)),
        }
    }

    /// The state behind `key` ended: its notice goes, and no dismissal is remembered.
    pub(crate) fn unpin(&mut self, key: &'static str) {
        self.pinned.retain(|(k, _)| *k != key);
        self.dismissed.retain(|(k, _)| *k != key);
    }

    /// The user clicked `key`'s notice away: it goes and stays away while its text is unchanged.
    pub(crate) fn dismiss(&mut self, key: &'static str) {
        let text = self
            .pinned
            .iter()
            .find(|(k, _)| *k == key)
            .map(|(_, n)| n.text.clone());
        self.unpin(key);
        self.dismissed.extend(text.map(|text| (key, text)));
    }

    pub(crate) fn pinned(&self) -> impl Iterator<Item = (&'static str, &Notice)> {
        self.pinned.iter().map(|(key, notice)| (*key, notice))
    }

    #[cfg(test)]
    pub(crate) fn take(&mut self) -> Option<Notice> {
        self.notice.take()
    }

    /// Once a frame, with `ui_time`: an Info past its time goes.
    pub(crate) fn tick(&mut self, now: f64) {
        self.now = now;
        if self.notice.as_ref().is_some_and(|n| self.opacity(n) <= 0.0) {
            self.notice = None;
        }
    }

    pub(crate) fn notice(&self) -> Option<&Notice> {
        self.notice.as_ref()
    }

    pub(crate) fn text(&self) -> Option<&str> {
        self.notice.as_ref().map(|n| n.text.as_str())
    }

    /// How much of the notice shows: 1 for a Warn, an Error or an offer, ramping to 0 over an
    /// Info's last `FADE_SECS`.
    pub(crate) fn opacity(&self, notice: &Notice) -> f32 {
        if notice.severity != Severity::Info || notice.action.is_some() {
            return 1.0;
        }
        let left = notice.posted + INFO_SECS - self.now;
        (left / FADE_SECS).clamp(0.0, 1.0) as f32
    }
}
