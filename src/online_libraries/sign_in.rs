//! Telling whether a tab is signed in, and what follows from it (plan section 7.7). The
//! sites draw their pages after the load has finished and move between pages without one,
//! so a small script in its own JavaScript world (`watch_script`; the page cannot see or
//! forge it) checks the recipe's selectors twice a second and reports each change as a
//! `Report`. `TabSignIn` turns reports into the tab's state, the pages to load and the
//! mismatches to tell the app about. Pure: the web child only carries the messages.

use serde::Deserialize;

use super::recipe::{Matches, Recipe, SignInState};

/// The JavaScript world the watcher and the fix-up scripts run in.
pub(crate) const WORLD: &str = "slimphonic";
/// The script message handler the watcher posts to.
pub(crate) const HANDLER: &str = "slimphonicPage";
/// How long a page may take to show any of the recipe's selectors before it counts as
/// changed (the canary's and the app's "page changed" line).
pub(crate) const DEADLINE_MS: u32 = 8000;
/// How often the watcher looks.
const POLL_MS: u32 = 500;

/// What the watcher saw on a page: one message per change.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Report {
    pub url: String,
    pub ready: bool,
    pub signed_in: bool,
    pub signed_out: bool,
    /// None of the selectors appeared within `DEADLINE_MS` of the page's arrival.
    pub timed_out: bool,
}

/// What the child does after a report.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Step {
    Load(String),
    /// The page shows none of these selectors.
    Mismatch(Vec<String>),
}

/// One tab's sign-in, for the life of the child.
#[derive(Debug, Default)]
pub(crate) struct TabSignIn {
    /// The state on the tab's last judged page; `None` where it is not judged.
    pub state: Option<SignInState>,
    /// A toggle from the bar, which wins over the state for the rest of the session.
    pub manual_compact: Option<bool>,
    redirected_to_login: bool,
    seen_signed_out: bool,
    sent_home_after_sign_in: bool,
}

impl TabSignIn {
    pub(crate) fn on_report(&mut self, recipe: &Recipe, report: &Report) -> Vec<Step> {
        if !recipe.checks_sign_in_on(&report.url) {
            self.state = None;
            return Vec::new();
        }
        let matches = Matches {
            ready: report.ready,
            signed_in: report.signed_in,
            signed_out: report.signed_out,
        };
        let state = recipe.sign_in_state(matches);
        self.state = Some(state);
        let mut steps = Vec::new();
        match state {
            SignInState::SignedOut => {
                self.seen_signed_out = true;
                if !self.redirected_to_login {
                    if let Some(login) = recipe.redirects_to_login_from(&report.url) {
                        self.redirected_to_login = true;
                        steps.push(Step::Load(login.to_string()));
                    }
                }
            }
            SignInState::SignedIn => {
                if self.seen_signed_out && !self.sent_home_after_sign_in {
                    self.sent_home_after_sign_in = true;
                    if !report.url.starts_with(&recipe.home) {
                        steps.push(Step::Load(recipe.home.clone()));
                    }
                }
            }
            SignInState::Unknown if report.timed_out => {
                let missing = [&recipe.ready, &recipe.signed_out, &recipe.signed_in]
                    .into_iter()
                    .flatten()
                    .cloned()
                    .collect();
                steps.push(Step::Mismatch(missing));
            }
            SignInState::Unknown => {}
        }
        steps
    }

    /// Whether the compact view is on: the bar's toggle if used, else signed in.
    pub(crate) fn compact(&self) -> bool {
        self.manual_compact
            .unwrap_or(self.state == Some(SignInState::SignedIn))
    }
}

/// The watcher for `recipe`, run at the end of every page load in `WORLD`.
pub(crate) fn watch_script(recipe: &Recipe) -> String {
    let selectors = serde_json::json!({
        "ready": recipe.ready,
        "signed_in": recipe.signed_in,
        "signed_out": recipe.signed_out,
    });
    format!(
        r#"(() => {{
  const sel = {selectors};
  let href = null, deadline = 0, last = null;
  const has = s => {{
    if (!s) return false;
    try {{ return document.querySelector(s) !== null; }} catch (e) {{ return false; }}
  }};
  const tick = () => {{
    if (location.href !== href) {{ href = location.href; deadline = Date.now() + {DEADLINE_MS}; last = null; }}
    const m = {{ url: href, ready: has(sel.ready), signed_in: has(sel.signed_in),
                signed_out: has(sel.signed_out), timed_out: false }};
    m.timed_out = !(m.ready || m.signed_in || m.signed_out) && Date.now() > deadline;
    if (!(m.ready || m.signed_in || m.signed_out || m.timed_out)) return;
    const key = JSON.stringify(m);
    if (key === last) return;
    last = key;
    window.webkit.messageHandlers.{HANDLER}.postMessage(key);
  }};
  setInterval(tick, {POLL_MS});
}})();"#
    )
}
