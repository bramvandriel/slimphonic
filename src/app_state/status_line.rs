//! The Status bar's one notice and how long it lives: an Info fades after `INFO_SECS`, a
//! Warn or an Error stays until replaced or clicked away.

/// How long an Info stays, in `ui_time` seconds; it fades out over the last `FADE_SECS`.
pub(crate) const INFO_SECS: f64 = 4.0;
pub(crate) const FADE_SECS: f64 = 0.5;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Severity {
    /// A confirmation or progress line.
    Info,
    /// Degraded but working, or an action refused.
    Warn,
    /// A failure the user has to act on.
    Error,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Notice {
    pub(crate) severity: Severity,
    pub(crate) text: String,
    /// `ui_time` it was posted at.
    pub(crate) posted: f64,
}

#[derive(Debug, Default)]
pub(crate) struct StatusLine {
    /// `ui_time` of this frame, set by `tick`, so a writer needs no clock.
    now: f64,
    notice: Option<Notice>,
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

    fn post(&mut self, severity: Severity, text: String) {
        self.set(severity, Some(text));
    }

    /// Posts `text`, or clears the line when there is none: for a step that may or may not
    /// have something to say.
    pub(crate) fn set(&mut self, severity: Severity, text: Option<String>) {
        self.notice = text.map(|text| Notice {
            severity,
            text,
            posted: self.now,
        });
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

    /// The notice out of the line, for a step that must not leave its own notice behind
    /// (`restore` puts it back).
    pub(crate) fn take(&mut self) -> Option<Notice> {
        self.notice.take()
    }

    pub(crate) fn restore(&mut self, notice: Option<Notice>) {
        self.notice = notice;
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

    /// How much of the notice shows: 1 for a Warn or Error, ramping to 0 over an Info's
    /// last `FADE_SECS`.
    pub(crate) fn opacity(&self, notice: &Notice) -> f32 {
        if notice.severity != Severity::Info {
            return 1.0;
        }
        let left = notice.posted + INFO_SECS - self.now;
        (left / FADE_SECS).clamp(0.0, 1.0) as f32
    }
}
