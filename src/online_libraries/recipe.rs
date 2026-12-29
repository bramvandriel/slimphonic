//! A recipe: everything that is specific to one website, as data. Code never names a site;
//! a redesign is fixed by editing `sites/<id>.json` (and its stylesheet or script), with
//! the page outline from the signed-in check as the guide.
//!
//! The recipes ship inside the binary and are checked by `validate` in a test, so a bad one
//! fails the build's tests, never a user's session. Whether a selector parses is checked by
//! the online check (`document.querySelector` throws on a bad one): there is no CSS parser
//! on this side.
//!
//! A library the user adds in the Settings tab (`UserLibrary`) is a recipe too, with only a
//! name, a search page and an optional login page: no selectors, so no sign-in detection,
//! compact view or weekly check. Which libraries are on is `OnlineLibrarySettings`, and
//! `active` is the one rule the app and the web child both read.

use serde::{Deserialize, Serialize};

/// Part of every compact view: animations and transitions finish at once (0.01 ms rather
/// than none, so a page waiting for `animationend` or `transitionend` still gets it). Bram
/// found the sites sluggish with them (prototype, 2026-10-29).
const CALM_CSS: &str = "*, *::before, *::after { animation-duration: 0.01ms !important; \
animation-delay: 0s !important; animation-iteration-count: 1 !important; \
transition-duration: 0.01ms !important; transition-delay: 0s !important; \
scroll-behavior: auto !important; }\n";

/// The recipes, in the order the Samples tab and the window's tabs show them:
/// (`sites/<id>.json`, its compact stylesheet, its fix-up script).
const EMBEDDED: [(&str, Option<&str>, Option<&str>); 5] = [
    (
        include_str!("sites/splice.json"),
        Some(include_str!("sites/splice.css")),
        None,
    ),
    (
        include_str!("sites/bandlab.json"),
        None,
        Some(include_str!("sites/keep_scroll.js")),
    ),
    (include_str!("sites/freesound.json"), None, None),
    (include_str!("sites/looperman.json"), None, None),
    (include_str!("sites/freepats.json"), None, None),
];

/// The longest name a user may give a library they add.
pub(crate) const MAX_USER_NAME: usize = 40;

#[cfg(test)]
const MAX_URL: usize = 512;
#[cfg(test)]
const MAX_SELECTOR: usize = 300;

/// What a site's downloads are, for the words of its row's link.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Offers {
    Samples,
    Soundfonts,
}

/// One website.
#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Recipe {
    /// Lowercase letters, digits and dashes: the tab key and the folder's stable name.
    pub id: String,
    /// What the user reads: the Samples tab row, the tab, the download folder.
    pub name: String,
    /// The hosts that belong to the site (a subdomain of one belongs too).
    pub hosts: Vec<String>,
    /// The search-and-download page shown when signed in.
    pub home: String,
    /// None for a library the user added.
    #[serde(default)]
    pub offers: Option<Offers>,
    /// The site's own sign-in page, shown once when a page says "signed out". Without
    /// one the signed-out page stays, showing the site's own "Log in".
    #[serde(default)]
    pub login: Option<String>,
    /// Present once the page has drawn its content (a sound list). Every shipped recipe
    /// has one; a library the user added has none.
    #[serde(default)]
    pub ready: Option<String>,
    /// Present only when nobody is signed in (the site's "Log in" link). None for a site
    /// without accounts (FreePats) or a library the user added.
    #[serde(default)]
    pub signed_out: Option<String>,
    /// Present only when someone is signed in. Without it, signed in is `ready` without
    /// `signed_out` (`sign_in_state`).
    #[serde(default)]
    pub signed_in: Option<String>,
    /// URL prefixes on which the sign-in state is judged; anywhere else it is unknown and
    /// nothing is redirected or reported. Empty means `home` alone.
    #[serde(default)]
    pub check_on: Vec<String>,
    /// What the weekly check expects on the public page; none for a library the user added.
    #[serde(default)]
    pub probe: Option<Probe>,
    #[serde(skip)]
    pub compact_css: Option<&'static str>,
    #[serde(skip)]
    pub fixups_js: Option<&'static str>,
    /// Added by the user in the Settings tab (removable there), not shipped.
    #[serde(skip)]
    pub user_added: bool,
}

/// A library the user added in the Settings tab.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct UserLibrary {
    pub name: String,
    /// The search-and-download page.
    pub home: String,
    /// The page to sign in on, if the site has accounts.
    #[serde(default)]
    pub login: Option<String>,
}

/// Which libraries are on, kept in the settings file.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct OnlineLibrarySettings {
    /// Ids of the libraries the user switched off (no Samples tab row, no tab).
    #[serde(default)]
    pub hidden: Vec<String>,
    /// Libraries the user added, in the order added.
    #[serde(default)]
    pub added: Vec<UserLibrary>,
}

#[derive(Debug, Clone, Deserialize, PartialEq)]
#[serde(deny_unknown_fields)]
pub(crate) struct Probe {
    pub url: String,
    pub selectors: Vec<String>,
}

/// What a page's selectors say about the sign-in, as the web child reports it.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum SignInState {
    SignedIn,
    SignedOut,
    /// Neither yet; at the child's deadline it means the page changed.
    Unknown,
}

/// Which of a recipe's selectors matched on a page.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct Matches {
    pub ready: bool,
    pub signed_in: bool,
    pub signed_out: bool,
}

impl Recipe {
    /// The sign-in state from what matched. `signed_out` wins: a page that shows "Log in"
    /// is signed out whatever else it shows.
    pub(crate) fn sign_in_state(&self, m: Matches) -> SignInState {
        if m.signed_out && self.signed_out.is_some() {
            SignInState::SignedOut
        } else if self.signed_in.is_some() {
            if m.signed_in {
                SignInState::SignedIn
            } else {
                SignInState::Unknown
            }
        } else if m.ready && self.ready.is_some() {
            SignInState::SignedIn
        } else {
            SignInState::Unknown
        }
    }

    /// Whether `url` is one of this site's pages.
    pub(crate) fn owns(&self, url: &str) -> bool {
        host_of(url).is_some_and(|host| {
            self.hosts
                .iter()
                .any(|h| host == *h || host.ends_with(&format!(".{h}")))
        })
    }

    /// Whether the sign-in state is judged on `url` (section 7.7 of the plan): only on
    /// this site's pages under a `check_on` prefix, `home` when none is given.
    pub(crate) fn checks_sign_in_on(&self, url: &str) -> bool {
        if !self.owns(url) {
            return false;
        }
        if self.check_on.is_empty() {
            url.starts_with(&self.home)
        } else {
            self.check_on.iter().any(|p| url.starts_with(p.as_str()))
        }
    }

    /// Whether a signed-out page at `url` should send the tab to `login`: only from a page
    /// the state is judged on, never from `login` itself (whose page shows "Log in" too).
    pub(crate) fn redirects_to_login_from(&self, url: &str) -> Option<&str> {
        let login = self.login.as_deref()?;
        (self.checks_sign_in_on(url) && !url.starts_with(login)).then_some(login)
    }

    /// Whether the page is watched for its sign-in state at all (a library the user added
    /// has nothing to watch for).
    pub(crate) fn watches_sign_in(&self) -> bool {
        self.ready.is_some() || self.signed_out.is_some() || self.signed_in.is_some()
    }

    /// The compact view's whole stylesheet.
    pub(crate) fn compact_sheet(&self) -> String {
        format!("{CALM_CSS}{}", self.compact_css.unwrap_or(""))
    }

    /// A library the user added, as a recipe: its id from its name, its site the search
    /// page's host (without "www.").
    pub(crate) fn from_user(lib: &UserLibrary) -> Recipe {
        let host = host_of(&lib.home).unwrap_or_default();
        let host = host.strip_prefix("www.").unwrap_or(&host).to_string();
        let slug: String = lib
            .name
            .to_lowercase()
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
            .collect();
        Recipe {
            id: format!("user-{slug}"),
            name: lib.name.clone(),
            hosts: vec![host],
            home: lib.home.clone(),
            offers: None,
            login: lib.login.clone(),
            ready: None,
            signed_out: None,
            signed_in: None,
            check_on: Vec::new(),
            probe: None,
            compact_css: None,
            fixups_js: None,
            user_added: true,
        }
    }
}

impl UserLibrary {
    /// Why this library cannot be added beside `existing` (every library, shown or not):
    /// a plain folder name not taken yet, https pages.
    pub(crate) fn check(&self, existing: &[Recipe]) -> Result<(), String> {
        let name = self.name.trim();
        if name.is_empty() || name.chars().count() > MAX_USER_NAME {
            return Err(format!(
                "Give it a name of 1 to {MAX_USER_NAME} characters."
            ));
        }
        if name.contains(['/', '\\']) || name.starts_with('.') || name.chars().any(char::is_control)
        {
            return Err("The name becomes a folder: no slashes, no leading dot.".into());
        }
        if existing.iter().any(|r| r.name.eq_ignore_ascii_case(name)) {
            return Err(format!("There is a library called {name} already."));
        }
        let https = |url: &str| url.starts_with("https://") && host_of(url).is_some();
        if !https(self.home.trim()) {
            return Err("The search page must be an https:// address.".into());
        }
        if self.login.as_deref().is_some_and(|l| !https(l.trim())) {
            return Err("The login page must be an https:// address, or empty.".into());
        }
        Ok(())
    }
}

/// Every library: the shipped ones, then the ones the user added.
pub(crate) fn every(settings: &OnlineLibrarySettings) -> Vec<Recipe> {
    let mut recipes = all();
    recipes.extend(settings.added.iter().map(Recipe::from_user));
    recipes
}

/// The libraries that are on: every one not hidden, and never none (the first stays, so
/// the Settings tab that turns them back on stays reachable from the Samples tab).
pub(crate) fn active(settings: &OnlineLibrarySettings) -> Vec<Recipe> {
    let every = every(settings);
    let on: Vec<Recipe> = every
        .iter()
        .filter(|r| !settings.hidden.contains(&r.id))
        .cloned()
        .collect();
    if on.is_empty() {
        every.into_iter().take(1).collect()
    } else {
        on
    }
}

/// The host of an `https://` or `http://` URL, lowercased; `None` for anything else.
pub(crate) fn host_of(url: &str) -> Option<String> {
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))?;
    let authority = rest.split(['/', '?', '#']).next()?;
    let host = authority.rsplit('@').next()?.split(':').next()?;
    (!host.is_empty()).then(|| host.to_ascii_lowercase())
}

/// Every shipped recipe, parsed. Panics only on a recipe that `validate` would refuse,
/// which `every_shipped_recipe_is_valid` rules out before a build is used.
pub(crate) fn all() -> Vec<Recipe> {
    EMBEDDED
        .iter()
        .map(|(json, css, js)| {
            let mut recipe: Recipe = serde_json::from_str(json).expect("shipped recipe parses");
            recipe.compact_css = *css;
            recipe.fixups_js = *js;
            recipe
        })
        .collect()
}

/// Every rule a recipe must keep; the first one broken, named. The recipes ship inside the
/// binary, so this runs in `every_shipped_recipe_is_valid` rather than at start-up.
#[cfg(test)]
pub(crate) fn validate(recipes: &[Recipe]) -> Result<(), String> {
    let mut ids = std::collections::HashSet::new();
    for r in recipes {
        let at = |what: &str| format!("recipe {:?}: {what}", r.id);
        if r.id.is_empty()
            || !r
                .id
                .chars()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        {
            return Err(at("id must be lowercase letters, digits and dashes"));
        }
        if !ids.insert(r.id.as_str()) {
            return Err(at("id used twice"));
        }
        if r.name.trim().is_empty() || r.name.contains(['/', '\\']) || r.name.starts_with('.') {
            return Err(at("name must be a plain folder name"));
        }
        if r.hosts.is_empty()
            || r.hosts.iter().any(|h| {
                h.is_empty()
                    || h != &h.to_ascii_lowercase()
                    || h.contains(['/', ':', '@'])
                    || !h.contains('.')
            })
        {
            return Err(at("hosts must be bare lowercase host names"));
        }
        let (Some(ready), Some(probe)) = (&r.ready, &r.probe) else {
            return Err(at("a shipped recipe needs ready and probe"));
        };
        let mut urls: Vec<&str> = vec![&r.home, &probe.url];
        urls.extend(r.login.as_deref());
        urls.extend(r.check_on.iter().map(String::as_str));
        for url in urls {
            if !url.starts_with("https://") || url.len() > MAX_URL {
                return Err(at(&format!("{url:?} must be an https URL")));
            }
            if !r.owns(url) {
                return Err(at(&format!("{url:?} is not on the recipe's hosts")));
            }
        }
        let mut selectors: Vec<&str> = vec![ready];
        selectors.extend(r.signed_out.as_deref());
        selectors.extend(r.signed_in.as_deref());
        selectors.extend(probe.selectors.iter().map(String::as_str));
        if probe.selectors.is_empty() {
            return Err(at("probe needs at least one selector"));
        }
        for s in selectors {
            if s.trim().is_empty() || s.len() > MAX_SELECTOR {
                return Err(at("a selector is empty or too long"));
            }
        }
    }
    Ok(())
}
