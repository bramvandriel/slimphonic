//! A recipe: everything that is specific to one website, as data. Code never names a site;
//! a redesign is fixed by editing `sites/<id>.json` (and its stylesheet or script), with
//! the page outline from the signed-in check as the guide.
//!
//! The recipes ship inside the binary and are checked by `validate` in a test, so a bad one
//! fails the build's tests, never a user's session. Whether a selector parses is checked by
//! the web child's fixture test (`document.querySelector` throws on a bad one): there is no
//! CSS parser on this side.

use serde::Deserialize;

/// The recipes, in the order the Samples tab and the window's tabs show them:
/// (`sites/<id>.json`, its compact stylesheet, its fix-up script).
const EMBEDDED: [(&str, Option<&str>, Option<&str>); 3] = [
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
];

const MAX_URL: usize = 512;
const MAX_SELECTOR: usize = 300;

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
    /// The site's own sign-in page, shown once when a page says "signed out". Without
    /// one the signed-out page stays, showing the site's own "Log in".
    #[serde(default)]
    pub login: Option<String>,
    /// Present once the page has drawn its content (a sound list).
    pub ready: String,
    /// Present only when nobody is signed in (the site's "Log in" link).
    pub signed_out: String,
    /// Present only when someone is signed in. Without it, signed in is `ready` without
    /// `signed_out` (`sign_in_state`).
    #[serde(default)]
    pub signed_in: Option<String>,
    /// URL prefixes on which the sign-in state is judged; anywhere else it is unknown and
    /// nothing is redirected or reported. Empty means `home` alone.
    #[serde(default)]
    pub check_on: Vec<String>,
    /// What the weekly check expects on the public page.
    pub probe: Probe,
    #[serde(skip)]
    pub compact_css: Option<&'static str>,
    #[serde(skip)]
    pub fixups_js: Option<&'static str>,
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
        if m.signed_out {
            SignInState::SignedOut
        } else if self.signed_in.is_some() {
            if m.signed_in {
                SignInState::SignedIn
            } else {
                SignInState::Unknown
            }
        } else if m.ready {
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

/// The recipe whose site `url` belongs to.
pub(crate) fn site_of<'a>(recipes: &'a [Recipe], url: &str) -> Option<&'a Recipe> {
    recipes.iter().find(|r| r.owns(url))
}

/// Every rule a recipe must keep; the first one broken, named.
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
        let mut urls: Vec<&str> = vec![&r.home, &r.probe.url];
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
        let mut selectors: Vec<&str> = vec![&r.ready, &r.signed_out];
        selectors.extend(r.signed_in.as_deref());
        selectors.extend(r.probe.selectors.iter().map(String::as_str));
        if r.probe.selectors.is_empty() {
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
