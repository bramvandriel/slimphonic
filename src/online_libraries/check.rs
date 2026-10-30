//! The online check (plan section 3.6, layers 3 and 4): load each recipe's page and judge
//! whether the site still shows what its recipe expects. Pure: the web child's `check.rs`
//! loads the pages and hands back what a script found; this decides what that means.
//!
//! Signed out (the weekly canary, no logins anywhere near CI) it loads the recipe's public
//! `probe.url` and expects every `probe.selectors`; signed in (Bram's own check, with his
//! cookies) it loads `home` and expects `ready` and no `signed_out`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use super::recipe::Recipe;

/// How long a checked page gets to draw before its selectors are read.
pub(crate) const SETTLE_MS: u32 = 10_000;
/// The script message handler the check posts to.
pub(crate) const HANDLER: &str = "slimphonicCheck";
/// What the outline script is (the prototype's `page_outline.js`): an expression giving the
/// page's landmarks as text.
pub(crate) const OUTLINE_JS: &str = include_str!("sites/outline.js");
/// Page titles of the bot checks that stand in front of a site instead of its page.
const CHALLENGE_TITLES: [&str; 3] = ["just a moment", "attention required", "access denied"];

/// What the page script found: each selector's presence (`None`: the selector does not
/// parse), the page's title and URL, and its outline when asked.
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub(crate) struct Found {
    pub url: String,
    pub title: String,
    pub found: BTreeMap<String, Option<bool>>,
    #[serde(default)]
    pub outline: Option<String>,
}

/// One site's verdict, printed as one `{"check": ...}` line.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub(crate) struct CheckReport {
    pub site: String,
    pub url: String,
    pub title: String,
    /// A bot check stood in front of the page: nothing about the recipe is known.
    pub blocked: bool,
    /// Expected selectors the page does not show.
    pub missing: Vec<String>,
    /// Selectors that should be absent but are there (signed in: the "Log in" link).
    pub unexpected: Vec<String>,
    /// Selectors the browser could not parse: a recipe bug.
    pub bad: Vec<String>,
}

impl CheckReport {
    pub(crate) fn ok(&self) -> bool {
        !self.blocked
            && self.missing.is_empty()
            && self.unexpected.is_empty()
            && self.bad.is_empty()
    }

    /// The report for a page that never answered.
    pub(crate) fn no_answer(recipe: &Recipe, signed_in: bool) -> Self {
        CheckReport {
            site: recipe.id.clone(),
            url: page_url(recipe, signed_in).to_string(),
            title: String::new(),
            blocked: false,
            missing: expected(recipe, signed_in),
            unexpected: Vec::new(),
            bad: Vec::new(),
        }
    }
}

/// The page a check loads.
pub(crate) fn page_url(recipe: &Recipe, signed_in: bool) -> &str {
    match (&recipe.probe, signed_in) {
        (Some(probe), false) => &probe.url,
        _ => &recipe.home,
    }
}

/// The selectors that must be on the page.
pub(crate) fn expected(recipe: &Recipe, signed_in: bool) -> Vec<String> {
    if signed_in {
        let mut wanted: Vec<String> = recipe.ready.iter().cloned().collect();
        wanted.extend(recipe.signed_in.clone());
        wanted
    } else {
        recipe
            .probe
            .as_ref()
            .map_or_else(Vec::new, |p| p.selectors.clone())
    }
}

/// The selectors that must not be on the page.
fn forbidden(recipe: &Recipe, signed_in: bool) -> Vec<String> {
    if signed_in {
        recipe.signed_out.iter().cloned().collect()
    } else {
        Vec::new()
    }
}

/// Every selector the page script looks for.
pub(crate) fn looked_for(recipe: &Recipe, signed_in: bool) -> Vec<String> {
    let mut all = expected(recipe, signed_in);
    all.extend(forbidden(recipe, signed_in));
    all
}

/// The verdict on what the page script found.
pub(crate) fn judge(recipe: &Recipe, signed_in: bool, found: &Found) -> CheckReport {
    let title = found.title.to_lowercase();
    let blocked = CHALLENGE_TITLES.iter().any(|t| title.contains(t));
    let state = |s: &String| found.found.get(s).copied().flatten();
    let bad = looked_for(recipe, signed_in)
        .into_iter()
        .filter(|s| found.found.get(s).is_some_and(Option::is_none))
        .collect();
    CheckReport {
        site: recipe.id.clone(),
        url: found.url.clone(),
        title: found.title.clone(),
        blocked,
        missing: expected(recipe, signed_in)
            .into_iter()
            .filter(|s| state(s) == Some(false) || !found.found.contains_key(s))
            .collect(),
        unexpected: forbidden(recipe, signed_in)
            .into_iter()
            .filter(|s| state(s) == Some(true))
            .collect(),
        bad,
    }
}

/// The page script: after `SETTLE_MS`, posts what it found (and the outline when asked).
pub(crate) fn check_script(recipe: &Recipe, signed_in: bool, outline: bool) -> String {
    let selectors = serde_json::to_string(&looked_for(recipe, signed_in)).expect("serializes");
    let outline = if outline {
        format!("({OUTLINE_JS}\n)")
    } else {
        "null".to_string()
    };
    format!(
        r#"setTimeout(() => {{
  const found = {{}};
  for (const s of {selectors}) {{
    try {{ found[s] = document.querySelector(s) !== null; }} catch (e) {{ found[s] = null; }}
  }}
  const outline = {outline};
  window.webkit.messageHandlers.{HANDLER}.postMessage(JSON.stringify({{
    url: location.href, title: document.title, found, outline }}));
}}, {SETTLE_MS});"#
    )
}
