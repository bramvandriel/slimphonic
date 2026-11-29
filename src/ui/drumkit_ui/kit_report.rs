//! What a Drum Kit or Groovebox window says about a load, in two parts: the outcome (what was
//! done) goes to the app's Status bar, the plugin's own warnings and failures wait behind the
//! warning mark beside "Browse" until the user has read them. The window shows no message text.

use super::*;
use crate::app_state::Severity;
use crate::ui::widgets::{callout, CalloutKind};

/// The result of one kit import, file drop or pad load.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct KitOutcome {
    /// What was done, as a sentence: "Loaded 16 pad(s), 32 layer(s) from kit.sfz."
    pub(crate) info: Option<String>,
    /// The plugin's warnings and failures, one per entry.
    pub(crate) problems: Vec<String>,
}

impl KitOutcome {
    pub(crate) fn info(text: impl Into<String>) -> Self {
        Self {
            info: Some(text.into()),
            problems: Vec::new(),
        }
    }

    pub(crate) fn problem(text: impl Into<String>) -> Self {
        Self {
            info: None,
            problems: vec![text.into()],
        }
    }

    /// Both parts as one line, for a caller with a single message slot.
    pub(crate) fn message(&self) -> String {
        let problems = &self.problems;
        match &self.info {
            Some(info) if problems.is_empty() => info.clone(),
            Some(info) => format!("{}: {}", info.trim_end_matches('.'), problems.join("; ")),
            None => problems.join(" "),
        }
    }

    /// The line the Status bar gets: the outcome as an Info (with a pointer when problems
    /// came with it), or, for problems alone, a short Warn so a covered window still reports.
    fn status_line(&self, window: &str) -> Option<(Severity, String)> {
        let n = self.problems.len();
        let problems = if n == 1 {
            "1 problem".to_string()
        } else {
            format!("{n} problems")
        };
        match &self.info {
            Some(info) if n == 0 => Some((Severity::Info, info.clone())),
            Some(info) => Some((
                Severity::Info,
                format!("{info} {problems}: see the mark beside Browse."),
            )),
            None if n == 0 => None,
            None => Some((
                Severity::Warn,
                format!("{window}: {problems}, see the mark beside Browse in its window."),
            )),
        }
    }
}

/// One window's report store, found from its instrument handle: the panel, the file drop and
/// the deferred kit job all reach it.
#[derive(Clone)]
pub(crate) struct KitWindow {
    id: egui::Id,
    name: String,
}

pub(crate) fn kit_window(handle: &Arc<InstrumentHandle>) -> KitWindow {
    KitWindow {
        id: egui::Id::new(("kit_report", Arc::as_ptr(handle) as usize)),
        name: handle.display_name.clone(),
    }
}

impl KitWindow {
    /// Files `outcome`: its problems replace the unread ones (the mark stays), its line waits
    /// for the window to hand it to the Status bar (`take_status`).
    pub(crate) fn post(&self, ctx: &egui::Context, outcome: KitOutcome) {
        let line = outcome.status_line(&self.name);
        ctx.memory_mut(|m| {
            if !outcome.problems.is_empty() {
                m.data
                    .insert_temp(self.id.with("problems"), outcome.problems);
            }
            if let Some(line) = line {
                m.data.insert_temp(self.id.with("status"), Some(line));
            }
        });
    }

    /// The line `post` left for the Status bar, once.
    pub(crate) fn take_status(&self, ctx: &egui::Context) -> Option<(Severity, String)> {
        ctx.memory_mut(|m| {
            m.data
                .remove_temp::<Option<(Severity, String)>>(self.id.with("status"))
        })
        .flatten()
    }

    /// Init: nothing from an earlier kit stays behind.
    pub(crate) fn clear(&self, ctx: &egui::Context) {
        ctx.memory_mut(|m| {
            m.data.remove_temp::<Vec<String>>(self.id.with("problems"));
            m.data
                .remove_temp::<Option<(Severity, String)>>(self.id.with("status"));
        });
    }

    fn problems(&self, ctx: &egui::Context) -> Vec<String> {
        ctx.memory(|m| m.data.get_temp(self.id.with("problems")))
            .unwrap_or_default()
    }

    /// The warning mark, right after "Browse", while a problem is unread; closing its popup
    /// drops the message.
    pub(crate) fn problems_mark(&self, ui: &mut egui::Ui) {
        let problems = self.problems(ui.ctx());
        if problems.is_empty() {
            #[cfg(test)]
            ui.ctx()
                .data_mut(|d| d.remove::<egui::Rect>(self.id.with("mark")));
            return;
        }
        let closed = callout(
            ui,
            "kit_problems",
            CalloutKind::Warning,
            &problems.join("\n"),
        );
        if closed {
            ui.memory_mut(|m| m.data.remove_temp::<Vec<String>>(self.id.with("problems")));
        }
    }
}
