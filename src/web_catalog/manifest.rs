//! The catalogue manifest: its serde types, the one place every byte of it is checked
//! (`validate`), the archive-member glob (`glob_match`) and the VST3-to-CLAP id map
//! (`FormatAliases`). The manifest is data we ship, but it will one day be refreshed from
//! outside, so it is validated like any foreign content: nothing downstream sees a
//! `Catalog` that did not pass `validate`.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ops::Deref;

use serde::Deserialize;

use super::catalogue_on;
use crate::load_safety::{load_guarded, LoadWarnings};
use crate::platform::os::Os;
use crate::plugin_category::PluginCategory;
use crate::plugin_format::PluginFormat;
use crate::plugin_key::PluginKey;

/// The newest manifest schema this binary understands.
pub(crate) const SCHEMA_VERSION: u32 = 1;
pub(crate) const MAX_ENTRIES: usize = 500;
pub(crate) const MAX_PATHS_PER_FORMAT: usize = 16;
const MAX_NAME: usize = 80;
const MAX_DESCRIPTION: usize = 600;
const MAX_URL: usize = 512;
const MAX_PATH: usize = 256;
/// Any other free-text field (notes, versions, ids, hints).
const MAX_TEXT: usize = 300;
const MAX_ARCHIVE_BYTES: u64 = 4 * 1024 * 1024 * 1024;
/// The only hosts an installable asset may come from, and the only ones its download may be
/// redirected to, per install kind (`InstallKind::asset_hosts`); anything else is
/// `manual-link`. Exact names, no subdomains.
/// - GitHub (`github-release-asset`, `deb-asset`): the release page's own host and the two
///   storage hosts its download redirects to (`release-assets` since 2025; `objects` for
///   older assets). The live Dragonfly install test is what catches a new one.
pub(crate) const GITHUB_ASSET_HOSTS: [&str; 3] = [
    "github.com",
    "objects.githubusercontent.com",
    "release-assets.githubusercontent.com",
];
/// - GitLab (`gitlab-asset`): `gitlab.com` alone. A job artefact, a release's
///   `/-/releases/<tag>/downloads/` link, a package file and a generic package all answered
///   from `gitlab.com` itself when probed on 2026-11-14 (a release link to a file elsewhere
///   redirects off it, and is refused).
pub(crate) const GITLAB_ASSET_HOSTS: [&str; 1] = ["gitlab.com"];
/// - Free closed-source vendors with a direct download (`vendor-download`): TAL,
///   u-he, whose `dl.u-he.com` links redirect
///   through its CDN pull zone (`uhe-dl.b-cdn.net`) and, for some files, on to
///   `u-he.com/downloads/`; Auburn Sounds (Graillon), only under `www.` (the bare name
///   redirects there); BlauKraut (Charlatan 3).
pub(crate) const VENDOR_ASSET_HOSTS: [&str; 6] = [
    "tal-software.com",
    "dl.u-he.com",
    "uhe-dl.b-cdn.net",
    "u-he.com",
    "www.auburnsounds.com",
    "blaukraut.info",
];

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Catalog {
    #[allow(dead_code)] // parsed for `deny_unknown_fields`; the version gate reads it separately
    pub schema_version: u32,
    pub generated_at: String,
    pub min_app_version: String,
    pub plugins: Vec<Entry>,
    /// Plugins the Editor hides from the Browser's lists for everyone (a user can unhide).
    #[serde(default)]
    pub hidden: Vec<HiddenPlugin>,
    /// The curated plugin categories (the Instruments tab's groups). A runtime refresh (C13)
    /// must raise `min_app_version` before adding a field here: `Catalog` refuses unknown
    /// fields, so an older app would reject the whole manifest.
    #[serde(default)]
    pub categories: Vec<PluginCategoryRow>,
}

/// One curated category: which group a plugin is listed under.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct PluginCategoryRow {
    /// `PluginKey` syntax; a dual-format plugin is filed under its CLAP key.
    pub key: String,
    /// For a person reading the file.
    pub name: String,
    /// A `PluginCategory` id.
    pub category: String,
}

/// One plugin on the Editor-hidden list.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HiddenPlugin {
    /// `PluginKey` syntax (`ladspa:2601`).
    pub key: String,
    /// For a person reading the file; the app matches on `key` alone.
    pub name: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum PluginKind {
    Instrument,
    Effect,
    Both,
    /// `"midi-effect"`: notes in, notes out; in neither the Instruments nor the audio effects.
    MidiEffect,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Entry {
    pub catalog_id: String,
    pub name: String,
    pub vendor: String,
    pub kind: PluginKind,
    pub experimental: bool,
    /// The upstream release tag is overwritten in place, so the pinned sha256 may go stale.
    #[serde(default)]
    pub rolling_tag: bool,
    pub license: License,
    pub description: String,
    pub image: Option<Image>,
    pub homepage: String,
    /// The source code; `None` exactly when the licence is `FreeClosedSource`.
    pub source: Option<String>,
    pub github: Option<GitHub>,
    pub score: Score,
    pub formats: Formats,
    pub content: Option<Content>,
    /// Keyed by platform (`SystemCatalogue::platform`).
    pub install: BTreeMap<String, Install>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct License {
    /// An SPDX id for open source; the vendor's own name for its terms otherwise ("Freeware").
    pub spdx: String,
    pub url: String,
    pub kind: LicenseKind,
}

/// The catalogue lists open-source plugins and free closed-source ones (freeware,
/// donationware); the catalogue UI keeps the two apart and badges the second kind.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum LicenseKind {
    OpenSource,
    FreeClosedSource,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Image {
    pub url: String,
    /// Empty until the images unit pins it; otherwise 64 hex digits.
    pub sha256: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct GitHub {
    pub owner: String,
    pub repo: String,
    pub snapshot: Snapshot,
}

/// What GitHub said on `at`; shown as "as of <date>", never refreshed implicitly.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Snapshot {
    pub stars: Option<u32>,
    pub pushed_at: Option<String>,
    pub latest_release: String,
    pub at: String,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Score {
    pub editors_pick: bool,
    pub note: String,
    pub tested_with: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Formats {
    pub clap: Option<ClapFormat>,
    pub vst3: Option<Vst3Format>,
}

/// `plugin_ids` and `features` are what our own scan observed; `paths` are globs relative
/// to the archive root.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct ClapFormat {
    pub plugin_ids: Vec<String>,
    pub features: Vec<String>,
    pub paths: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Vst3Format {
    /// 32 hex digits each; when both formats list ids, the two lists are index-aligned
    /// (the i-th class id is the VST3 face of the i-th CLAP plugin id).
    pub class_ids: Vec<String>,
    pub bundles: Vec<String>,
}

/// Where a content pack (`Content`) or a plugin's data folder (`DataInstall`) is extracted.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[allow(clippy::enum_variant_names)] // the manifest's own words
pub(crate) enum InstallTo {
    /// `Surge XT` in the user's local data folder. Only a `Content` goes there.
    SurgeData,
    /// `~/.u-he/<Name>`, where a u-he plugin finds its presets and skins. Only a
    /// `DataInstall` goes there, never a `Content`.
    UHeData,
    /// `$XDG_DATA_HOME/<under>/<Name>` (`~/.local/share` without the variable), a plugin's
    /// own folder there (Charlatan 3: `~/.local/share/charlatan/presets`). Only a
    /// `DataInstall` goes there, never a `Content`.
    XdgData,
}

/// A plugin that needs a data folder of its own: the folder at `path` in the archive is
/// placed as `<root>/<Name>`, `<Name>` being its last path component and `<root>` the
/// `install_to` folder (`~/.u-he`, or `<data home>/<under>`), and the plugin's one library per
/// format, a `.so`, is placed as `<Product>.clap` (CLAP) or as the bundle `<Product>.vst3`
/// (VST3): copied, never linked, and the vendor's install script never run. `<Product>` is the
/// folder's `<Name>` for a library inside it (u-he's `TyrellN6/TyrellN6.64.so`), else the
/// library's own name less `.so` (`Charlatan3.so`).
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct DataInstall {
    pub install_to: InstallTo,
    /// A glob relative to the archive root that names one folder; its last component is a
    /// plain name (`plain_product_name`).
    pub path: String,
    /// `XdgData` only: the plugin's folder in the data home, a plain name.
    #[serde(default)]
    pub under: Option<String>,
}

impl DataInstall {
    /// `TripleCheese` for `*/TripleCheese`.
    pub(crate) fn product_name(&self) -> &str {
        self.path.rsplit('/').next().unwrap_or(&self.path)
    }

    /// The product name a library at `member` (its path in the archive, `data_folder` being
    /// the data folder's) is placed under: the folder's name for a library inside it, else
    /// the library's file name less `.so`.
    pub(crate) fn library_product(member: &str, data_folder: &str) -> String {
        let inside = member
            .strip_prefix(data_folder)
            .is_some_and(|rest| rest.starts_with('/'));
        let file = member.rsplit('/').next().unwrap_or(member);
        if inside {
            data_folder
                .rsplit('/')
                .next()
                .unwrap_or(data_folder)
                .to_string()
        } else {
            file.strip_suffix(".so").unwrap_or(file).to_string()
        }
    }
}

/// A folder name that can be placed under a fixed root as it is: letters, digits, space, `.`,
/// `_`, `-`, not starting with `.`, no `*`.
pub(crate) fn plain_product_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 64
        && !name.starts_with('.')
        && name
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-'))
}

/// A second download (factory content, a `.tar.gz`) the same Install fetches and places.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Content {
    pub note: String,
    pub url: String,
    pub sha256: String,
    pub size_bytes: u64,
    pub install_to: InstallTo,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub(crate) enum InstallKind {
    GithubReleaseAsset,
    DebAsset,
    /// A file on `gitlab.com` of an open-source plugin, pinned like a GitHub release asset:
    /// a release's asset link (`<project>/-/releases/<tag>/downloads/<file>`) or a CI job's
    /// artefact (`<project>/-/jobs/<id>/artifacts/raw/<file>`, LibreArp's only Linux build).
    /// GitLab expires job artefacts unless the project keeps them: an entry whose artefact
    /// expired fails its download until the catalogue pins a new URL.
    GitlabAsset,
    /// A direct download from the vendor's own site (a free closed-source plugin).
    VendorDownload,
    ManualLink,
}

impl InstallKind {
    /// The hosts this kind's asset may come from and be redirected to (none for a
    /// manual-link, which downloads nothing).
    pub(crate) fn asset_hosts(self) -> &'static [&'static str] {
        match self {
            InstallKind::GithubReleaseAsset | InstallKind::DebAsset => &GITHUB_ASSET_HOSTS,
            InstallKind::GitlabAsset => &GITLAB_ASSET_HOSTS,
            InstallKind::VendorDownload => &VENDOR_ASSET_HOSTS,
            InstallKind::ManualLink => &[],
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
pub(crate) enum Archive {
    #[serde(rename = "tar.gz")]
    TarGz,
    #[serde(rename = "tar.xz")]
    TarXz,
    #[serde(rename = "tgz")]
    Tgz,
    #[serde(rename = "zip")]
    Zip,
    #[serde(rename = "7z")]
    SevenZ,
    #[serde(rename = "deb")]
    Deb,
    #[serde(rename = "none")]
    None,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Install {
    pub kind: InstallKind,
    pub version: Option<String>,
    pub url: Option<String>,
    pub sha256: Option<String>,
    pub size_bytes: Option<u64>,
    pub archive: Archive,
    #[serde(default)]
    pub companions: Vec<String>,
    pub min_glibc: Option<String>,
    pub distro_hint: Option<String>,
    pub post_install_notes: Option<String>,
    /// `manual-link` only: the page the button opens.
    pub link_url: Option<String>,
    /// `manual-link` only: the button's label ("Open vital.audio").
    pub link_label: Option<String>,
    /// The plugin's data folder, for the few plugins that cannot work from their library
    /// alone; absent on every other entry.
    #[serde(default)]
    pub data: Option<DataInstall>,
}

impl Catalog {
    pub(crate) fn entry(&self, catalog_id: &str) -> Option<&Entry> {
        self.plugins.iter().find(|e| e.catalog_id == catalog_id)
    }

    fn empty() -> Self {
        Catalog {
            schema_version: SCHEMA_VERSION,
            generated_at: String::new(),
            min_app_version: "0.0.0".to_string(),
            plugins: Vec::new(),
            hidden: Vec::new(),
            categories: Vec::new(),
        }
    }

    /// The catalogue shipped in the binary. A bad file (a build mistake, not user input)
    /// is reported through `warnings` and yields an empty catalogue, never a panic.
    /// Empty, with no warning, on a system no catalogue ships for: another system's file is no
    /// stand-in (Linux's LADSPA keys are not plugin keys anywhere else).
    pub(crate) fn embedded(warnings: &mut LoadWarnings) -> Validated<Catalog> {
        match catalogue_on(Os::CURRENT) {
            Some(shipped) => Self::load(shipped.embedded, warnings),
            None => Validated(Catalog::empty()),
        }
    }

    fn load(text: &str, warnings: &mut LoadWarnings) -> Validated<Catalog> {
        match load_guarded(|| validate(text).map_err(|errors| errors.join("; "))) {
            Ok(catalog) => catalog,
            Err(reason) => {
                warnings.push(format!("the plugin catalogue is unusable: {reason}"));
                Validated(Catalog::empty())
            }
        }
    }
}

#[cfg(test)]
impl Catalog {
    /// The shipped catalogue with the entry `catalog_id` filed as a `midi-effect`, validated
    /// as a refresh would be.
    pub(crate) fn embedded_with_midi_effect(catalog_id: &str) -> Validated<Catalog> {
        let shipped = catalogue_on(Os::CURRENT).unwrap().embedded;
        let mut json: serde_json::Value = serde_json::from_str(shipped).unwrap();
        let entry = json["plugins"]
            .as_array_mut()
            .unwrap()
            .iter_mut()
            .find(|e| e["catalog_id"] == catalog_id)
            .expect("the embedded catalogue has the entry");
        entry["kind"] = serde_json::json!("midi-effect");
        validate(&json.to_string()).unwrap()
    }
}

impl Entry {
    /// Its build for the system this app runs on.
    pub(crate) fn host_install(&self) -> Option<&Install> {
        self.install.get(catalogue_on(Os::CURRENT)?.platform)
    }

    /// What this system's Install downloads: the build, and `with_pack` the content pack.
    pub(crate) fn download_bytes(&self, with_pack: bool) -> Option<u64> {
        let build = self.host_install()?.size_bytes?;
        let pack = self.content.as_ref().filter(|_| with_pack);
        Some(build + pack.map_or(0, |c| c.size_bytes))
    }

    pub(crate) fn is_closed_source(&self) -> bool {
        self.license.kind == LicenseKind::FreeClosedSource
    }

    /// Where the download comes from, for "downloaded from ...": the host of the install URL,
    /// or of the download page for a link-only entry.
    pub(crate) fn download_host(&self) -> Option<&str> {
        let install = self.host_install()?;
        let url = install.url.as_deref().or(install.link_url.as_deref())?;
        url.strip_prefix("https://")?.split(['/', '?', '#']).next()
    }
}

/// A value that has passed `validate`; the only way to get one outside this file.
#[derive(Debug, Clone)]
pub(crate) struct Validated<T>(T);

impl<T> Deref for Validated<T> {
    type Target = T;
    fn deref(&self) -> &T {
        &self.0
    }
}

/// Parses and checks a manifest, returning every problem found, not just the first.
pub(crate) fn validate(text: &str) -> Result<Validated<Catalog>, Vec<String>> {
    // The schema version is read first and alone: a newer schema may not parse as ours.
    #[derive(Deserialize)]
    struct VersionOnly {
        schema_version: u32,
    }
    let version: VersionOnly =
        serde_json::from_str(text).map_err(|e| vec![format!("not a catalogue manifest: {e}")])?;
    if version.schema_version > SCHEMA_VERSION {
        return Err(vec![format!(
            "schema_version {} is newer than this app understands ({SCHEMA_VERSION})",
            version.schema_version
        )]);
    }
    let catalog: Catalog =
        serde_json::from_str(text).map_err(|e| vec![format!("malformed catalogue: {e}")])?;
    let mut check = Checker::default();
    check.catalog(&catalog);
    if check.errors.is_empty() {
        Ok(Validated(catalog))
    } else {
        Err(check.errors)
    }
}

#[derive(Default)]
struct Checker {
    errors: Vec<String>,
    /// What the next message is about (the entry's id).
    context: String,
}

impl Checker {
    fn fail(&mut self, what: &str, why: impl std::fmt::Display) {
        let context = &self.context;
        self.errors.push(if context.is_empty() {
            format!("{what}: {why}")
        } else {
            format!("{context}: {what}: {why}")
        });
    }

    fn text(&mut self, what: &str, s: &str, max: usize) {
        if s.is_empty() {
            self.fail(what, "must not be empty");
        }
        self.bounded(what, s, max);
    }

    fn bounded(&mut self, what: &str, s: &str, max: usize) {
        if s.chars().count() > max {
            self.fail(what, format!("longer than {max} characters"));
        }
        if s.chars().any(|c| c.is_control() && c != '\n') {
            self.fail(what, "contains a control character");
        }
    }

    fn opt_text(&mut self, what: &str, s: &Option<String>, max: usize) {
        if let Some(s) = s {
            self.text(what, s, max);
        }
    }

    /// `https://host/...`; returns the host for the asset allow-list.
    fn https_url<'a>(&mut self, what: &str, url: &'a str) -> Option<&'a str> {
        self.bounded(what, url, MAX_URL);
        let Some(rest) = url.strip_prefix("https://") else {
            self.fail(what, "must start with https://");
            return None;
        };
        if url.chars().any(|c| c.is_whitespace() || c == '\\') {
            self.fail(what, "contains whitespace or a backslash");
        }
        let host = rest.split(['/', '?', '#']).next().unwrap_or("");
        if host.is_empty() || host.contains('@') || host.contains(':') {
            self.fail(what, "has no plain host name");
            return None;
        }
        if url.contains("..") {
            self.fail(what, "must not contain ..");
        }
        Some(host)
    }

    fn asset_url(&mut self, what: &str, url: &str, hosts: &[&str]) {
        if let Some(host) = self.https_url(what, url) {
            if !hosts.contains(&host) {
                self.fail(what, format!("host {host} is not an allowed download host"));
            }
        }
    }

    fn sha256(&mut self, what: &str, s: &str, may_be_empty: bool) {
        let ok = s.len() == 64 && s.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'));
        if !ok && !(may_be_empty && s.is_empty()) {
            self.fail(what, "must be 64 lowercase hex digits");
        }
    }

    fn date(&mut self, what: &str, s: &str) {
        let b = s.as_bytes();
        let ok = b.len() == 10
            && b.iter().enumerate().all(|(i, c)| {
                if i == 4 || i == 7 {
                    *c == b'-'
                } else {
                    c.is_ascii_digit()
                }
            });
        if !ok {
            self.fail(what, "must be a YYYY-MM-DD date");
        }
    }

    fn glob(&mut self, what: &str, glob: &str, extension: Option<&str>) {
        if let Err(why) = check_glob(glob) {
            self.fail(what, format!("bad path {glob:?}: {why}"));
        } else if let Some(ext) = extension {
            if !glob.ends_with(ext) {
                self.fail(what, format!("path {glob:?} must end with {ext}"));
            }
        }
    }

    fn paths(&mut self, what: &str, paths: &[String], extension: Option<&str>) {
        if paths.len() > MAX_PATHS_PER_FORMAT {
            self.fail(what, format!("more than {MAX_PATHS_PER_FORMAT} paths"));
        }
        for path in paths.iter().take(MAX_PATHS_PER_FORMAT) {
            self.glob(what, path, extension);
        }
    }

    fn catalog(&mut self, c: &Catalog) {
        self.date("generated_at", &c.generated_at);
        if parse_version(&c.min_app_version).is_none() {
            self.fail("min_app_version", "must look like 1.2.3");
        }
        if c.plugins.len() > MAX_ENTRIES {
            self.fail("plugins", format!("more than {MAX_ENTRIES} entries"));
            return;
        }
        self.hidden(&c.hidden);
        self.categories(&c.categories);
        let mut seen = BTreeSet::new();
        for entry in &c.plugins {
            if !seen.insert(entry.catalog_id.as_str()) {
                self.context.clear();
                self.fail(
                    "catalog_id",
                    format!("{:?} appears twice", entry.catalog_id),
                );
            }
            self.context = entry.catalog_id.clone();
            self.entry(entry);
        }
        self.context.clear();
    }

    fn hidden(&mut self, hidden: &[HiddenPlugin]) {
        self.context = "hidden".to_string();
        if hidden.len() > MAX_ENTRIES {
            self.fail("hidden", format!("more than {MAX_ENTRIES} entries"));
            self.context.clear();
            return;
        }
        let mut seen = BTreeSet::new();
        for h in hidden {
            if PluginKey::parse(&h.key).is_none() {
                self.fail("key", format!("{:?} is not a plugin key", h.key));
            } else if !seen.insert(h.key.as_str()) {
                self.fail("key", format!("{:?} appears twice", h.key));
            }
            self.text("name", &h.name, MAX_NAME);
        }
        self.context.clear();
    }

    fn categories(&mut self, rows: &[PluginCategoryRow]) {
        self.context = "categories".to_string();
        if rows.len() > MAX_ENTRIES {
            self.fail("categories", format!("more than {MAX_ENTRIES} entries"));
            self.context.clear();
            return;
        }
        let mut seen = BTreeSet::new();
        for row in rows {
            if PluginKey::parse(&row.key).is_none() {
                self.fail("key", format!("{:?} is not a plugin key", row.key));
            } else if !seen.insert(row.key.as_str()) {
                self.fail("key", format!("{:?} appears twice", row.key));
            }
            self.text("name", &row.name, MAX_NAME);
            if PluginCategory::from_id(&row.category).is_none() {
                self.fail(
                    "category",
                    format!("{:?} is not a known category", row.category),
                );
            }
        }
        self.context.clear();
    }

    fn entry(&mut self, e: &Entry) {
        let id = &e.catalog_id;
        let id_ok = !id.is_empty()
            && id.len() <= 64
            && id
                .bytes()
                .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-'));
        if !id_ok {
            self.fail("catalog_id", "must be 1-64 characters of [a-z0-9-]");
        }
        self.text("name", &e.name, MAX_NAME);
        self.text("vendor", &e.vendor, MAX_NAME);
        self.text("description", &e.description, MAX_DESCRIPTION);
        self.text("license.spdx", &e.license.spdx, MAX_TEXT);
        self.https_url("license.url", &e.license.url);
        self.https_url("homepage", &e.homepage);
        match (e.license.kind, &e.source) {
            (LicenseKind::OpenSource, Some(source)) => {
                self.https_url("source", source);
            }
            (LicenseKind::OpenSource, None) => self.fail("source", "open source needs one"),
            (LicenseKind::FreeClosedSource, Some(_)) => {
                self.fail("source", "a closed-source entry has none")
            }
            (LicenseKind::FreeClosedSource, None) => {}
        }
        self.bounded("score.note", &e.score.note, MAX_DESCRIPTION);
        self.opt_text("score.tested_with", &e.score.tested_with, MAX_TEXT);
        if let Some(image) = &e.image {
            self.https_url("image.url", &image.url);
            self.sha256("image.sha256", &image.sha256, true);
        }
        if let Some(gh) = &e.github {
            self.text("github.owner", &gh.owner, MAX_NAME);
            self.text("github.repo", &gh.repo, MAX_NAME);
            self.text(
                "github.snapshot.latest_release",
                &gh.snapshot.latest_release,
                MAX_TEXT,
            );
            self.date("github.snapshot.at", &gh.snapshot.at);
            if let Some(pushed) = &gh.snapshot.pushed_at {
                self.text("github.snapshot.pushed_at", pushed, 40);
            }
        }
        if let Some(content) = &e.content {
            self.text("content.note", &content.note, MAX_TEXT);
            // From where the entry's own kind of download is.
            if !content.url.ends_with(".tar.gz") {
                self.fail("content.url", "must be a .tar.gz");
            }
            let hosts = if e.is_closed_source() {
                InstallKind::VendorDownload
            } else {
                InstallKind::GithubReleaseAsset
            }
            .asset_hosts();
            self.asset_url("content.url", &content.url, hosts);
            self.sha256("content.sha256", &content.sha256, false);
            self.size("content.size_bytes", content.size_bytes);
            if matches!(content.install_to, InstallTo::UHeData | InstallTo::XdgData) {
                self.fail(
                    "content.install_to",
                    "UHeData and XdgData are only for install.data",
                );
            }
        }
        if e.install.is_empty() {
            self.fail("install", "needs at least one platform");
        }
        let mut installable = false;
        for (platform, install) in &e.install {
            let ok = !platform.is_empty()
                && platform.len() <= 32
                && platform
                    .bytes()
                    .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_'));
            if !ok {
                self.fail("install", format!("odd platform key {platform:?}"));
            }
            installable |= install.kind != InstallKind::ManualLink;
            self.install(platform, install);
            self.install_policy(platform, e.license.kind, install.kind);
        }
        if e.is_closed_source() && e.github.is_some() {
            self.fail("github", "a closed-source entry has none");
        }
        let data = e.install.values().find_map(|i| i.data.as_ref());
        self.formats(&e.formats, installable, data.is_some());
        if let Some(data) = data {
            self.data_layout(&e.formats, data);
        }
    }

    /// A data-folder entry's plugin globs: one per format, each a `.so`, inside the folder
    /// or else named plainly (its name less `.so` is the product it is placed as).
    fn data_layout(&mut self, f: &Formats, data: &DataInstall) {
        let globs = [
            f.clap.as_ref().map(|c| &c.paths),
            f.vst3.as_ref().map(|v| &v.bundles),
        ];
        for paths in globs.into_iter().flatten() {
            if paths.len() != 1 {
                self.fail(
                    "formats",
                    "a data-folder entry has one library path per format",
                );
            }
            for path in paths {
                let inside = path
                    .strip_prefix(data.path.as_str())
                    .is_some_and(|rest| rest.starts_with('/'));
                let product = DataInstall::library_product(path, &data.path);
                let named = !path.contains('*') && plain_product_name(&product);
                if !inside && !named {
                    self.fail(
                        "formats",
                        format!(
                            "{path:?} is neither inside the data folder {:?} nor a plainly \
                             named library",
                            data.path
                        ),
                    );
                }
            }
        }
    }

    fn size(&mut self, what: &str, bytes: u64) {
        if bytes == 0 || bytes > MAX_ARCHIVE_BYTES {
            self.fail(what, "must be between 1 byte and 4 GiB");
        }
    }

    /// `data_layout`: the paths name the library inside a data folder (`DataInstall`), a
    /// `.so` that installing renames, not a `.clap` or `.vst3` placed as it is.
    fn formats(&mut self, f: &Formats, installable: bool, data_layout: bool) {
        let (clap_ext, vst3_ext) = if data_layout {
            (".so", ".so")
        } else {
            (".clap", ".vst3")
        };
        if let Some(clap) = &f.clap {
            if clap.plugin_ids.len() > MAX_ENTRIES || clap.features.len() > MAX_ENTRIES {
                self.fail("formats.clap", "too many ids or features");
            }
            for id in clap.plugin_ids.iter().take(MAX_ENTRIES) {
                self.text("formats.clap.plugin_ids", id, MAX_TEXT);
            }
            for feature in clap.features.iter().take(MAX_ENTRIES) {
                self.text("formats.clap.features", feature, MAX_NAME);
            }
            self.paths("formats.clap.paths", &clap.paths, Some(clap_ext));
        }
        if let Some(vst3) = &f.vst3 {
            for id in vst3.class_ids.iter().take(MAX_ENTRIES) {
                let ok = id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit());
                if !ok {
                    self.fail(
                        "formats.vst3.class_ids",
                        format!("{id:?} is not 32 hex digits"),
                    );
                }
            }
            self.paths("formats.vst3.bundles", &vst3.bundles, Some(vst3_ext));
        }
        if let (Some(clap), Some(vst3)) = (&f.clap, &f.vst3) {
            let (c, v) = (clap.plugin_ids.len(), vst3.class_ids.len());
            if c > 0 && v > 0 && c != v {
                self.fail("formats", "plugin_ids and class_ids must be index-aligned");
            }
        }
        if installable {
            let clap = f.clap.as_ref().map(|c| c.paths.len());
            let vst3 = f.vst3.as_ref().map(|v| v.bundles.len());
            if clap.unwrap_or(0) + vst3.unwrap_or(0) == 0 {
                self.fail("formats", "an installable entry needs at least one path");
            }
            if clap == Some(0) || vst3 == Some(0) {
                self.fail("formats", "a listed format needs at least one path");
            }
        }
    }

    /// The listing policy for free closed-source plugins (Bram, 2026-10-12): one-click
    /// install only from the vendor's own direct download, otherwise the page; and a vendor
    /// download is only ever for a closed-source plugin. An open-source one installs from its
    /// GitHub release or, since Bram widened it on 2026-11-14, from `gitlab.com` under the
    /// same checks (`gitlab-asset`), or not at all.
    fn install_policy(&mut self, platform: &str, license: LicenseKind, kind: InstallKind) {
        let what = format!("install.{platform}.kind");
        match (license, kind) {
            (LicenseKind::OpenSource, InstallKind::VendorDownload) => {
                self.fail(&what, "a vendor download is only for a closed-source entry")
            }
            (
                LicenseKind::FreeClosedSource,
                InstallKind::GithubReleaseAsset | InstallKind::DebAsset | InstallKind::GitlabAsset,
            ) => self.fail(
                &what,
                "a closed-source entry installs by vendor-download or manual-link",
            ),
            _ => {}
        }
    }

    fn install(&mut self, platform: &str, i: &Install) {
        let what = format!("install.{platform}");
        let w = |field: &str| format!("{what}.{field}");
        self.opt_text(&w("version"), &i.version, 40);
        self.opt_text(&w("min_glibc"), &i.min_glibc, 16);
        self.opt_text(&w("distro_hint"), &i.distro_hint, MAX_TEXT);
        self.opt_text(
            &w("post_install_notes"),
            &i.post_install_notes,
            MAX_DESCRIPTION,
        );
        self.opt_text(&w("link_label"), &i.link_label, MAX_NAME);
        if i.companions.len() > MAX_PATHS_PER_FORMAT {
            self.fail(
                &w("companions"),
                format!("more than {MAX_PATHS_PER_FORMAT}"),
            );
        }
        for companion in i.companions.iter().take(MAX_PATHS_PER_FORMAT) {
            self.glob(&w("companions"), companion, None);
        }
        match i.kind {
            InstallKind::ManualLink => {
                match &i.link_url {
                    Some(url) => {
                        self.https_url(&w("link_url"), url);
                    }
                    None => self.fail(&w("link_url"), "a manual-link needs one"),
                }
                if i.url.is_some() || i.sha256.is_some() || i.size_bytes.is_some() {
                    self.fail(&what, "a manual-link has no url, sha256 or size_bytes");
                }
                if i.archive != Archive::None {
                    self.fail(&w("archive"), "a manual-link has archive \"none\"");
                }
                if i.data.is_some() {
                    self.fail(&w("data"), "a manual-link installs nothing");
                }
            }
            InstallKind::GithubReleaseAsset
            | InstallKind::DebAsset
            | InstallKind::GitlabAsset
            | InstallKind::VendorDownload => {
                if i.link_url.is_some() || i.link_label.is_some() {
                    self.fail(&what, "only a manual-link has link_url or link_label");
                }
                match &i.url {
                    Some(url) => {
                        self.asset_url(&w("url"), url, i.kind.asset_hosts());
                        if i.kind == InstallKind::GitlabAsset && !pinned_gitlab_file(url) {
                            self.fail(
                                &w("url"),
                                "a gitlab-asset is a release's downloads link or a job's \
                                 artifacts/raw file",
                            );
                        }
                    }
                    None => self.fail(&w("url"), "missing"),
                }
                match &i.sha256 {
                    Some(sha) => self.sha256(&w("sha256"), sha, false),
                    None => self.fail(&w("sha256"), "missing"),
                }
                match i.size_bytes {
                    Some(bytes) => self.size(&w("size_bytes"), bytes),
                    None => self.fail(&w("size_bytes"), "missing"),
                }
                if i.version.is_none() {
                    self.fail(&w("version"), "missing");
                }
                let archive_ok = match i.kind {
                    InstallKind::DebAsset => i.archive == Archive::Deb,
                    _ => !matches!(i.archive, Archive::Deb | Archive::None),
                };
                if !archive_ok {
                    self.fail(&w("archive"), "does not fit the install kind");
                }
            }
        }
        if let Some(data) = &i.data {
            match (data.install_to, &data.under) {
                (InstallTo::UHeData, None) => {}
                (InstallTo::XdgData, Some(under)) if plain_product_name(under) => {}
                (InstallTo::UHeData, Some(_)) => {
                    self.fail(&w("data.under"), "only XdgData takes a folder name");
                }
                (InstallTo::XdgData, _) => {
                    self.fail(&w("data.under"), "XdgData needs a plain folder name");
                }
                _ => self.fail(
                    &w("data.install_to"),
                    "only UHeData and XdgData take a data folder",
                ),
            }
            self.glob(&w("data.path"), &data.path, None);
            if !plain_product_name(data.product_name()) {
                self.fail(
                    &w("data.path"),
                    "must end in a plain folder name (letters, digits, space . _ -)",
                );
            }
        }
    }
}

/// A `gitlab-asset` URL names one fixed file of one project: `<group>/<project>/-/` then a
/// release's `releases/<tag>/downloads/<file>` or a numbered job's
/// `jobs/<id>/artifacts/raw/<file>`. A job URL by branch name (`jobs/artifacts/<ref>/...`)
/// moves with every pipeline, and a query could select another file: both refused.
fn pinned_gitlab_file(url: &str) -> bool {
    let Some(path) = url.strip_prefix("https://gitlab.com/") else {
        return false;
    };
    if path.contains(['?', '#']) {
        return false;
    }
    let Some((project, rest)) = path.split_once("/-/") else {
        return false;
    };
    let parts: Vec<&str> = rest.split('/').collect();
    let file_ok = |file: &[&str]| !file.is_empty() && file.iter().all(|c| !c.is_empty());
    let project_ok = project.split('/').count() >= 2 && project.split('/').all(|c| !c.is_empty());
    project_ok
        && match parts.as_slice() {
            ["jobs", id, "artifacts", "raw", file @ ..] => {
                !id.is_empty() && id.bytes().all(|b| b.is_ascii_digit()) && file_ok(file)
            }
            ["releases", tag, "downloads", file @ ..] => !tag.is_empty() && file_ok(file),
            _ => false,
        }
}

/// `1.2.3` with numeric parts.
pub(crate) fn parse_version(s: &str) -> Option<(u32, u32, u32)> {
    let mut parts = s.split('.').map(|p| p.parse::<u32>().ok());
    let v = (parts.next()??, parts.next()??, parts.next()??);
    parts.next().is_none().then_some(v)
}

/// The rules a manifest path or glob must meet: relative, canonical, `*` only inside one
/// path component.
fn check_glob(glob: &str) -> Result<(), &'static str> {
    if glob.is_empty() || glob.chars().count() > MAX_PATH {
        return Err("empty or too long");
    }
    if glob.chars().any(|c| c.is_control() || c == '\\') {
        return Err("control character or backslash");
    }
    if glob.starts_with('/') {
        return Err("must be relative");
    }
    if glob.contains("..") {
        return Err("must not contain ..");
    }
    if glob.contains("**") {
        return Err("** is not supported");
    }
    if glob.contains(['?', '[', ']', '{', '}']) {
        return Err("only * is a wildcard");
    }
    if glob.split('/').any(|c| c.is_empty() || c == ".") {
        return Err("empty or . path component");
    }
    Ok(())
}

/// Does archive member `path` match `pattern`? `*` matches any run of characters inside one
/// path component, never a `/`, so `dir/*.clap` does not reach into `dir/sub/`. A leading
/// `./` on the member (how `tar` often lists them) is ignored; an absolute path, an empty
/// component or `..` never matches.
pub(crate) fn glob_match(pattern: &str, path: &str) -> bool {
    fn strip(mut s: &str) -> &str {
        while let Some(rest) = s.strip_prefix("./") {
            s = rest;
        }
        s
    }
    let pattern: Vec<&str> = strip(pattern).split('/').collect();
    let path: Vec<&str> = strip(path).split('/').collect();
    pattern.len() == path.len()
        && path.iter().all(|c| !c.is_empty() && *c != "..")
        && pattern
            .iter()
            .zip(&path)
            .all(|(p, c)| component_match(p, c))
}

fn component_match(pattern: &str, text: &str) -> bool {
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0, 0);
    // Where the last `*` was and how much text it has swallowed so far.
    let mut star: Option<(usize, usize)> = None;
    while ti < t.len() {
        if pi < p.len() && p[pi] == '*' {
            star = Some((pi, ti));
            pi += 1;
        } else if pi < p.len() && p[pi] == t[ti] {
            pi += 1;
            ti += 1;
        } else if let Some((sp, st)) = star {
            pi = sp + 1;
            ti = st + 1;
            star = Some((sp, st + 1));
        } else {
            return false;
        }
    }
    p[pi..].iter().all(|c| *c == '*')
}

/// VST3 class id (lowercase hex) to the CLAP plugin id of the same plugin, so the Browser
/// can show a plugin installed in both formats once, and back, so a per-plugin setting made
/// on either face reaches the other (`alias`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct FormatAliases {
    to_clap: HashMap<String, String>,
    /// CLAP id to its one class id; an id paired with several class ids (DPF-Plugins reuses
    /// MVerb's) is left out rather than guessed.
    to_vst3: HashMap<String, String>,
}

impl FormatAliases {
    pub(crate) fn from_catalog(catalog: &Catalog) -> Self {
        let mut to_clap = HashMap::new();
        let mut pairs: HashMap<String, BTreeSet<String>> = HashMap::new();
        for entry in &catalog.plugins {
            let (Some(clap), Some(vst3)) = (&entry.formats.clap, &entry.formats.vst3) else {
                continue;
            };
            // `validate` guarantees equal lengths whenever both are non-empty.
            for (class_id, plugin_id) in vst3.class_ids.iter().zip(&clap.plugin_ids) {
                let class_id = class_id.to_ascii_lowercase();
                to_clap.insert(class_id.clone(), plugin_id.clone());
                pairs.entry(plugin_id.clone()).or_default().insert(class_id);
            }
        }
        let to_vst3 = pairs
            .into_iter()
            .filter(|(_, class_ids)| class_ids.len() == 1)
            .filter_map(|(id, class_ids)| Some((id, class_ids.into_iter().next()?)))
            .collect();
        FormatAliases { to_clap, to_vst3 }
    }

    pub(crate) fn clap_id_for(&self, class_id: &str) -> Option<&str> {
        self.to_clap
            .get(&class_id.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// The same plugin's key in its other format, if the catalogue pairs them.
    pub(crate) fn alias(&self, key: &PluginKey) -> Option<PluginKey> {
        // The manifest pairs exactly these two formats (`formats.clap`, `formats.vst3`).
        match key.format {
            PluginFormat::Vst3 => self
                .clap_id_for(&key.id)
                .map(|id| PluginKey::new(PluginFormat::Clap, id)),
            PluginFormat::Clap => self
                .to_vst3
                .get(&key.id)
                .map(|hex| PluginKey::new(PluginFormat::Vst3, hex.as_str())),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    const CLASS_A: &str = "0123456789abcdef0123456789abcdef";
    const CLASS_B: &str = "fedcba9876543210fedcba9876543210";

    fn entry(id: &str) -> Value {
        json!({
            "catalog_id": id, "name": "Test", "vendor": "Someone", "kind": "effect",
            "experimental": false,
            "license": {"spdx": "MIT", "url": "https://github.com/a/b", "kind": "open-source"},
            "description": "A plugin.",
            "image": {"url": "https://open-audio-stack.github.io/x.jpg", "sha256": ""},
            "homepage": "https://example.org/", "source": "https://github.com/a/b",
            "github": {"owner": "a", "repo": "b", "snapshot": {
                "stars": 10, "pushed_at": null, "latest_release": "1", "at": "2026-10-09"}},
            "score": {"editors_pick": true, "note": "", "tested_with": null},
            "formats": {
                "clap": {"plugin_ids": ["org.a.b"], "features": ["audio-effect"],
                    "paths": ["*/B.clap"]},
                "vst3": {"class_ids": [CLASS_A], "bundles": ["*/B.vst3"]}},
            "content": null,
            "install": {"linux-x86_64": {
                "kind": "github-release-asset", "version": "1",
                "url": "https://github.com/a/b/releases/download/1/b.zip",
                "sha256": "a".repeat(64), "size_bytes": 1000, "archive": "zip",
                "companions": [], "min_glibc": null, "distro_hint": null,
                "post_install_notes": null, "link_url": null, "link_label": null}}
        })
    }

    fn doc(plugins: Vec<Value>) -> Value {
        json!({"schema_version": 1, "generated_at": "2026-10-09",
               "min_app_version": "0.7.0", "plugins": plugins})
    }

    /// Validates a one-entry document after `edit` changed the entry.
    fn check(edit: impl FnOnce(&mut Value)) -> Result<Validated<Catalog>, Vec<String>> {
        let mut e = entry("test");
        edit(&mut e);
        let host = catalogue_on(Os::CURRENT).unwrap().platform;
        e["install"][host] = e["install"]["linux-x86_64"].clone();
        validate(&doc(vec![e]).to_string())
    }

    fn rejected(edit: impl FnOnce(&mut Value), needle: &str) {
        let errors = check(edit).expect_err("should be rejected");
        assert!(
            errors.iter().any(|e| e.contains(needle)),
            "no error mentions {needle:?}: {errors:?}"
        );
    }

    // Linux only, as the vendored-catalogue tests below: LADSPA keys and Linux's entries.
    #[cfg(target_os = "linux")]
    #[test]
    fn the_hidden_list_is_checked() {
        let with = |hidden: Value| {
            let mut d = doc(vec![entry("test")]);
            d["hidden"] = hidden;
            validate(&d.to_string())
        };
        let ok = with(json!([{"key": "ladspa:2601", "name": "C* CabinetIII"}])).unwrap();
        assert_eq!(ok.hidden.len(), 1);
        for bad in [
            json!([{"key": "ladspa:abc", "name": "x"}]),
            json!([{"key": "ladspa:1", "name": ""}]),
            json!([{"key": "ladspa:1", "name": "a"}, {"key": "ladspa:1", "name": "b"}]),
            json!([{"key": "ladspa:1", "name": "a", "extra": 1}]),
        ] {
            assert!(with(bad.clone()).is_err(), "{bad}");
        }
        let many: Vec<Value> = (0..=MAX_ENTRIES)
            .map(|i| json!({"key": format!("ladspa:{i}"), "name": "n"}))
            .collect();
        assert!(with(Value::Array(many)).is_err());
    }

    #[test]
    fn the_category_list_is_checked() {
        let with = |categories: Value| {
            let mut d = doc(vec![entry("test")]);
            d["categories"] = categories;
            validate(&d.to_string())
        };
        let ok = with(json!([{"key": "clap:org.a.b", "name": "B", "category": "fm"}])).unwrap();
        assert_eq!(ok.categories.len(), 1);
        for bad in [
            json!([{"key": "clap:", "name": "x", "category": "fm"}]),
            json!([{"key": "vst3:ABC", "name": "x", "category": "fm"}]),
            json!([{"key": "clap:a", "name": "x", "category": "chiptune"}]),
            json!([{"key": "clap:a", "name": "", "category": "fm"}]),
            json!([
                {"key": "clap:a", "name": "a", "category": "fm"},
                {"key": "clap:a", "name": "b", "category": "keys"}
            ]),
            json!([{"key": "clap:a", "name": "a", "category": "fm", "extra": 1}]),
        ] {
            assert!(with(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_vendored_catalogue_files_every_bundled_instrument() {
        let mut warnings = LoadWarnings::default();
        let catalog = Catalog::embedded(&mut warnings);
        let category = |key: &str| {
            catalog
                .categories
                .iter()
                .find(|r| r.key == key)
                .and_then(|r| PluginCategory::from_id(&r.category))
        };
        assert_eq!(
            category("clap:com.slimphonic.triadic_synth"),
            Some(PluginCategory::Subtractive)
        );
        assert_eq!(
            category("clap:com.slimphonic.luthier"),
            Some(PluginCategory::Physical)
        );
        assert_eq!(
            category("clap:com.slimphonic.sampler"),
            Some(PluginCategory::Sampler)
        );
        assert_eq!(
            category("clap:com.slimphonic.drumkit"),
            Some(PluginCategory::Drums)
        );
        // Every bundled instrument plugin's id has a row.
        for dir in std::fs::read_dir(concat!(env!("CARGO_MANIFEST_DIR"), "/plugins"))
            .unwrap()
            .flatten()
        {
            // Listed in the Browser but not yet filed in the catalogue's categories: the
            // catalogue repo's overlay needs `clap:com.slimphonic.piano` (category Keys/Piano)
            // and `clap:com.slimphonic.winds`,
            // then `catalog/linux.json` is regenerated; the skip leaves with that entry.
            if dir.file_name() == "slimphonic_piano" || dir.file_name() == "slimphonic_winds" {
                continue;
            }
            let lib = dir.path().join("src/lib.rs");
            let Ok(text) = std::fs::read_to_string(&lib) else {
                continue;
            };
            let is_instrument = text.contains("c\"instrument\"");
            let id = text
                .lines()
                .find_map(|l| l.split("const PLUGIN_ID: &CStr = c\"").nth(1))
                .and_then(|rest| rest.split('"').next());
            if let (true, Some(id)) = (is_instrument, id) {
                assert!(category(&format!("clap:{id}")).is_some(), "{id}");
            }
        }
    }

    #[test]
    fn aliases_go_both_ways_unless_ambiguous() {
        let mut a = entry("a");
        a["formats"]["clap"]["plugin_ids"] = json!(["org.a.b"]);
        a["formats"]["vst3"]["class_ids"] = json!([CLASS_A]);
        let mut b = entry("b");
        b["formats"]["clap"]["plugin_ids"] = json!(["org.dup", "org.dup"]);
        b["formats"]["clap"]["paths"] = json!(["*/B.clap", "*/C.clap"]);
        b["formats"]["vst3"]["class_ids"] = json!([CLASS_B, "00".repeat(16)]);
        b["formats"]["vst3"]["bundles"] = json!(["*/B.vst3", "*/C.vst3"]);
        let catalog = validate(&doc(vec![a, b]).to_string()).unwrap();
        let aliases = FormatAliases::from_catalog(&catalog);
        let clap = PluginKey::new(PluginFormat::Clap, "org.a.b");
        let vst3 = PluginKey::new(PluginFormat::Vst3, CLASS_A);
        assert_eq!(aliases.alias(&vst3), Some(clap.clone()));
        assert_eq!(aliases.alias(&clap), Some(vst3));
        assert_eq!(
            aliases.alias(&PluginKey::new(PluginFormat::Vst3, CLASS_B)),
            Some(PluginKey::new(PluginFormat::Clap, "org.dup"))
        );
        assert_eq!(
            aliases.alias(&PluginKey::new(PluginFormat::Clap, "org.dup")),
            None
        );
        assert_eq!(
            aliases.alias(&PluginKey::new(PluginFormat::Ladspa, "1")),
            None
        );
    }

    #[test]
    fn the_base_entry_is_valid() {
        check(|_| {}).unwrap();
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_vendored_catalogue_validates_with_no_warnings() {
        let mut warnings = LoadWarnings::default();
        let catalog = Catalog::embedded(&mut warnings);
        assert_eq!(warnings.into_status_message("catalogue"), None);
        assert_eq!(catalog.schema_version, SCHEMA_VERSION);
        assert_eq!(catalog.plugins.len(), 71);
        assert_eq!(catalog.hidden.len(), 33);
        let picks = catalog
            .plugins
            .iter()
            .filter(|e| e.score.editors_pick)
            .count();
        // LINUX-CHECK: the catalogue repo's branch picks-28 holds this linux.json unsigned: merge
        // it there, have Bram sign it (minisign -Sm linux.json), verify with the public key in
        // refresh.rs, and push linux.json and linux.json.minisig to main in one push; until then
        // the published catalogue still lists DPF-Plugins as a pick.
        assert_eq!(
            picks, 28,
            "the 12 of decision 1 less master_me, JC-303 and DPF-Plugins, plus Vital, Aeolus, \
             RipplerX, ChowKick, Terrain, BYOD, Chow Multi Tool, Chow Tape Model, Sunset \
             Circuits, the four u-he freeware synths, sforzando, KR-106, Charlatan 3, TeAr, \
             LibreArp and TAL-Vocoder"
        );
        let experimental: Vec<_> = catalog
            .plugins
            .iter()
            .filter(|e| e.experimental)
            .map(|e| &e.catalog_id)
            .collect();
        assert_eq!(experimental, ["shortcircuit-xt", "spectmorph"]);
        let vital = catalog.entry("vital").unwrap();
        let link = vital.host_install().unwrap();
        assert_eq!(link.kind, InstallKind::ManualLink);
        assert_eq!(link.link_url.as_deref(), Some("https://vital.audio"));
        assert_eq!(link.link_label.as_deref(), Some("Open vital.audio"));
        let rolling: Vec<_> = catalog
            .plugins
            .iter()
            .filter(|e| e.rolling_tag)
            .map(|e| &e.catalog_id)
            .collect();
        assert_eq!(
            rolling,
            [
                "odin2",
                "airwindows-consolidated",
                "shortcircuit-xt",
                "monique",
                "tal-noisemaker",
                "tal-filter-2",
                "tal-reverb-4",
                "tal-chorus-lx",
                "tal-vocoder",
                "tal-bitcrusher"
            ]
        );
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_vendored_closed_source_entries_are_marked_and_the_u_he_ones_carry_their_data() {
        let catalog = Catalog::embedded(&mut LoadWarnings::default());
        let closed: Vec<_> = catalog
            .plugins
            .iter()
            .filter(|e| e.is_closed_source())
            .map(|e| e.catalog_id.as_str())
            .collect();
        assert_eq!(
            closed,
            [
                "tal-noisemaker",
                "tal-filter-2",
                "tal-reverb-4",
                "tal-chorus-lx",
                "tal-vocoder",
                "tal-bitcrusher",
                "triplecheese",
                "zebralette3",
                "podolski",
                "graillon",
                "sforzando",
                "tyrelln6",
                "charlatan3",
                "moon-echo",
                "roughrider3",
                "shin-ronin",
                "jellycomet"
            ]
        );
        for e in catalog.plugins.iter().filter(|e| e.is_closed_source()) {
            assert!(e.source.is_none() && e.github.is_none(), "{}", e.catalog_id);
            let install = e.host_install().unwrap();
            // Links: sforzando's installer needs root (Bram's pick for full SFZ), Audio Damage
            // ships installer programs, Moon Echo's download needs an account, JellyComet publishes
            // no source and ships from GitHub.
            let sforzando = e.catalog_id == "sforzando";
            let linked = ["moon-echo", "roughrider3", "shin-ronin", "jellycomet"]
                .contains(&e.catalog_id.as_str());
            let kind = if sforzando || linked {
                InstallKind::ManualLink
            } else {
                InstallKind::VendorDownload
            };
            assert_eq!(install.kind, kind, "{}", e.catalog_id);
            let uhe = e.vendor == "u-he";
            // Charlatan 3 keeps its presets in the data home (`XdgData`); an editor's pick (Bram, 2026-11-10).
            let charlatan = e.catalog_id == "charlatan3";
            assert_eq!(install.data.is_some(), uhe || charlatan, "{}", e.catalog_id);
            // TAL-Vocoder: an editor's pick (Bram, 2026-11-26).
            let tal_vocoder = e.catalog_id == "tal-vocoder";
            assert_eq!(
                e.score.editors_pick,
                uhe || sforzando || charlatan || tal_vocoder,
                "{}",
                e.catalog_id
            );
        }
        // Podolski and Triple Cheese ship no CLAP on Linux: their VST3 is installed.
        for id in ["podolski", "triplecheese"] {
            assert!(catalog.entry(id).unwrap().formats.clap.is_none(), "{id}");
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_vendored_catalogue_matches_the_seed_facts() {
        let catalog = Catalog::embedded(&mut LoadWarnings::default());
        let surge = catalog.entry("surge-xt").unwrap().host_install().unwrap();
        assert_eq!(surge.size_bytes, Some(97294804));
        assert_eq!(
            surge.sha256.as_deref(),
            Some("dd431b75f5fa197c4bffa6ca27ca46970f0a94c834119bb1db7decdeec4c28db")
        );
        let dragonfly = catalog.entry("dragonfly-reverb").unwrap();
        assert_eq!(dragonfly.formats.clap.as_ref().unwrap().paths.len(), 4);
    }

    #[test]
    fn a_broken_embedded_text_warns_and_gives_an_empty_catalogue() {
        let mut warnings = LoadWarnings::default();
        let catalog = Catalog::load("{ not json", &mut warnings);
        assert!(catalog.plugins.is_empty());
        let message = warnings.into_status_message("catalogue").unwrap();
        assert!(message.contains("unusable"));
    }

    #[test]
    fn rejects_a_non_https_url() {
        rejected(|e| e["homepage"] = json!("http://example.org/"), "https://");
        rejected(
            |e| e["install"]["linux-x86_64"]["url"] = json!("http://github.com/a/b.zip"),
            "https://",
        );
    }

    #[test]
    fn rejects_an_asset_url_on_another_host() {
        rejected(
            |e| e["install"]["linux-x86_64"]["url"] = json!("https://evil.example/b.zip"),
            "not an allowed download host",
        );
        rejected(
            |e| {
                e["install"]["linux-x86_64"]["url"] = json!("https://github.com@evil.example/b.zip")
            },
            "plain host",
        );
    }

    #[test]
    fn a_manual_link_may_point_anywhere_https() {
        check(|e| {
            e["install"] = json!({"linux-x86_64": {
                "kind": "manual-link", "version": null, "url": null, "sha256": null,
                "size_bytes": null, "archive": "none", "link_url": "https://vital.audio",
                "link_label": "Open vital.audio"}});
            e["formats"]["clap"]["paths"] = json!([]);
            e["formats"]["vst3"] = Value::Null;
        })
        .unwrap();
    }

    #[test]
    fn rejects_dot_dot_in_a_path_or_glob() {
        rejected(
            |e| e["formats"]["clap"]["paths"] = json!(["../B.clap"]),
            "..",
        );
        rejected(
            |e| e["formats"]["vst3"]["bundles"] = json!(["a/../B.vst3"]),
            "..",
        );
        rejected(
            |e| e["install"]["linux-x86_64"]["companions"] = json!(["x/../lib.so"]),
            "..",
        );
    }

    #[test]
    fn rejects_an_absolute_path() {
        rejected(
            |e| e["formats"]["clap"]["paths"] = json!(["/usr/lib/B.clap"]),
            "relative",
        );
    }

    #[test]
    fn rejects_an_unknown_install_to() {
        rejected(
            |e| {
                e["content"] = json!({"note": "n", "url": "https://github.com/a/b/c.tar.gz",
                    "sha256": "b".repeat(64), "size_bytes": 5, "install_to": "RootDir"});
            },
            "RootDir",
        );
    }

    #[test]
    fn a_content_pack_goes_to_surge_data_as_a_tar_gz() {
        let content = |url: &str| {
            json!({"note": "n", "url": url, "sha256": "b".repeat(64), "size_bytes": 5,
                "install_to": "SurgeData"})
        };
        check(|e| e["content"] = content("https://github.com/a/b/c.tar.gz")).unwrap();
        rejected(
            |e| e["content"] = content("https://github.com/a/b/c.zip"),
            "must be a .tar.gz",
        );
    }

    fn closed_source(e: &mut Value) {
        e["license"] = json!({"spdx": "Freeware", "url": "https://vendor.example/eula",
            "kind": "free-closed-source"});
        e["source"] = Value::Null;
        e["github"] = Value::Null;
        e["install"]["linux-x86_64"]["kind"] = json!("vendor-download");
        e["install"]["linux-x86_64"]["url"] =
            json!("https://tal-software.com/downloads/plugins/TAL-X_64_linux.zip");
    }

    #[test]
    fn a_closed_source_entry_has_no_source_and_an_open_one_needs_it() {
        let catalog = check(closed_source).unwrap();
        assert!(catalog.plugins[0].is_closed_source());
        assert_eq!(catalog.plugins[0].download_host(), Some("tal-software.com"));
        rejected(
            |e| {
                closed_source(e);
                e["source"] = json!("https://github.com/a/b");
            },
            "closed-source entry has none",
        );
        rejected(|e| e["source"] = Value::Null, "open source needs one");
        rejected(|e| e["license"]["kind"] = json!("shareware"), "shareware");
        rejected(
            |e| e["license"] = json!({"spdx": "MIT", "url": "https://github.com/a/b"}),
            "kind",
        );
    }

    #[test]
    fn the_vendor_hosts_are_allowed_exactly() {
        for url in [
            "https://tal-software.com/downloads/plugins/x.zip",
            "https://dl.u-he.com/releases/x.tar.xz",
            "https://www.auburnsounds.com/downloads/x.zip",
        ] {
            check(|e| {
                closed_source(e);
                e["install"]["linux-x86_64"]["url"] = json!(url);
            })
            .unwrap();
        }
        for url in [
            "https://evil.tal-software.com/x.zip",
            "https://tal-software.com.evil.example/x.zip",
            "http://dl.u-he.com/x.tar.xz",
            "https://auburnsounds.com/downloads/x.zip",
        ] {
            assert!(
                check(|e| {
                    closed_source(e);
                    e["install"]["linux-x86_64"]["url"] = json!(url);
                })
                .is_err(),
                "{url}"
            );
        }
    }

    /// The closed-source policy is the validator's, not only the vendored file's: an
    /// open-source entry never installs by vendor download, a closed-source one never from a
    /// GitHub release or a deb (vendor download or manual link only) and names no GitHub
    /// repo; and each kind's URL is held to its own hosts.
    #[test]
    fn the_closed_source_policy_is_enforced_by_validation() {
        rejected(
            |e| {
                e["install"]["linux-x86_64"]["kind"] = json!("vendor-download");
                e["install"]["linux-x86_64"]["url"] =
                    json!("https://tal-software.com/downloads/plugins/x.zip");
            },
            "vendor download is only for a closed-source entry",
        );
        for kind in ["github-release-asset", "deb-asset"] {
            rejected(
                |e| {
                    closed_source(e);
                    e["install"]["linux-x86_64"]["kind"] = json!(kind);
                    e["install"]["linux-x86_64"]["url"] = json!("https://github.com/a/b.zip");
                },
                "installs by vendor-download or manual-link",
            );
        }
        rejected(
            |e| {
                let github = e["github"].clone();
                closed_source(e);
                e["github"] = github;
            },
            "closed-source entry has none",
        );
        check(|e| {
            closed_source(e);
            e["install"] = json!({"linux-x86_64": {
                "kind": "manual-link", "version": null, "url": null, "sha256": null,
                "size_bytes": null, "archive": "none", "link_url": "https://vendor.example",
                "link_label": "Open vendor.example"}});
            e["formats"]["clap"]["paths"] = json!([]);
            e["formats"]["vst3"] = Value::Null;
        })
        .expect("a closed-source manual link");
        // An open-source asset on a vendor host, and a vendor download on GitHub.
        rejected(
            |e| e["install"]["linux-x86_64"]["url"] = json!("https://dl.u-he.com/x.tar.gz"),
            "not an allowed download host",
        );
        rejected(
            |e| {
                closed_source(e);
                e["install"]["linux-x86_64"]["url"] = json!("https://github.com/a/b.zip");
            },
            "not an allowed download host",
        );
    }

    const LIBREARP_JOB: &str = "https://gitlab.com/LibreArp/LibreArp/-/jobs/3873390790/\
                                artifacts/raw/build/LibreArp_artefacts/VST3/LibreArp.vst3.tar.gz";

    /// An open-source entry installed from `gitlab.com` at `url`.
    fn gitlab(e: &mut Value, url: &str) {
        e["install"]["linux-x86_64"]["kind"] = json!("gitlab-asset");
        e["install"]["linux-x86_64"]["url"] = json!(url);
    }

    #[test]
    fn a_gitlab_asset_installs_an_open_source_entry_from_a_pinned_gitlab_com_file() {
        for url in [
            LIBREARP_JOB,
            "https://gitlab.com/group/sub/project/-/releases/v1.0/downloads/x.tar.gz",
        ] {
            let catalog = check(|e| gitlab(e, url)).unwrap();
            let entry = &catalog.plugins[0];
            assert_eq!(entry.host_install().unwrap().kind, InstallKind::GitlabAsset);
            assert_eq!(entry.download_host(), Some("gitlab.com"));
        }
        rejected(
            |e| {
                closed_source(e);
                gitlab(e, LIBREARP_JOB);
            },
            "installs by vendor-download or manual-link",
        );
    }

    #[test]
    fn a_gitlab_asset_is_refused_from_any_other_host_or_over_http() {
        for url in [
            "https://librearp.gitlab.io/LibreArp/-/jobs/1/artifacts/raw/x.tar.gz",
            "https://gitlab.io/LibreArp/LibreArp/-/jobs/1/artifacts/raw/x.tar.gz",
            "https://www.gitlab.com/LibreArp/LibreArp/-/jobs/1/artifacts/raw/x.tar.gz",
            "https://gitlab.com.evil.example/LibreArp/LibreArp/-/jobs/1/artifacts/raw/x.tar.gz",
            "https://evil.gitlab.com/LibreArp/LibreArp/-/jobs/1/artifacts/raw/x.tar.gz",
            "https://github.com/a/b/releases/download/1/b.zip",
        ] {
            rejected(|e| gitlab(e, url), "not an allowed download host");
        }
        rejected(
            |e| gitlab(e, &LIBREARP_JOB.replace("https://", "http://")),
            "must start with https://",
        );
        // Each kind keeps its own hosts: a GitHub asset or a vendor download on gitlab.com.
        rejected(
            |e| e["install"]["linux-x86_64"]["url"] = json!(LIBREARP_JOB),
            "not an allowed download host",
        );
        rejected(
            |e| {
                closed_source(e);
                e["install"]["linux-x86_64"]["url"] = json!(LIBREARP_JOB);
            },
            "not an allowed download host",
        );
    }

    #[test]
    fn a_gitlab_asset_names_one_fixed_file_of_one_project() {
        for url in [
            // The latest artefact of a branch moves with every pipeline.
            "https://gitlab.com/a/b/-/jobs/artifacts/main/raw/x.tar.gz?job=build",
            "https://gitlab.com/a/b/-/jobs/artifacts/main/raw/x.tar.gz",
            "https://gitlab.com/a/b/-/jobs/12x/artifacts/raw/x.tar.gz",
            "https://gitlab.com/a/b/-/jobs/1/artifacts/download",
            "https://gitlab.com/a/b/-/jobs/1/artifacts/raw/",
            "https://gitlab.com/a/b/-/jobs/1/artifacts/raw/x.tar.gz?file=y",
            "https://gitlab.com/a/b/-/releases/v1/downloads/x.tar.gz#y",
            "https://gitlab.com/a/b/-/archive/v1/b-v1.tar.gz",
            "https://gitlab.com/a/b/-/raw/main/x.tar.gz",
            "https://gitlab.com/b/-/jobs/1/artifacts/raw/x.tar.gz",
            "https://gitlab.com/a//b/-/jobs/1/artifacts/raw/x.tar.gz",
            "https://gitlab.com/a/b/uploads/0123/x.tar.gz",
        ] {
            rejected(|e| gitlab(e, url), "a release's downloads link");
        }
    }

    /// A u-he style entry: one `.so` inside the data folder, per format.
    fn uhe(e: &mut Value) {
        closed_source(e);
        e["install"]["linux-x86_64"]["url"] = json!("https://dl.u-he.com/releases/Z_Linux.tar.xz");
        e["install"]["linux-x86_64"]["archive"] = json!("tar.xz");
        e["install"]["linux-x86_64"]["data"] = json!({"install_to": "UHeData", "path": "*/Z"});
        e["formats"]["clap"]["paths"] = json!(["*/Z/Z.64.so"]);
        e["formats"]["vst3"]["bundles"] = json!(["*/Z/Z.64.so"]);
    }

    #[test]
    fn a_data_folder_entry_names_one_library_inside_it() {
        let catalog = check(uhe).unwrap();
        let data = catalog.plugins[0]
            .host_install()
            .unwrap()
            .data
            .clone()
            .unwrap();
        assert_eq!(data.install_to, InstallTo::UHeData);
        assert_eq!(data.product_name(), "Z");
        rejected(
            |e| {
                uhe(e);
                e["formats"]["clap"]["paths"] = json!(["*/Other/Z.64.so"]);
            },
            "neither inside the data folder",
        );
        rejected(
            |e| {
                uhe(e);
                e["formats"]["clap"]["paths"] = json!(["*/Z/Z.64.so", "*/Z/Y.64.so"]);
            },
            "one library path",
        );
        rejected(
            |e| {
                uhe(e);
                e["formats"]["clap"]["paths"] = json!(["*/Z/Z.clap"]);
            },
            "must end with .so",
        );
        rejected(
            |e| {
                uhe(e);
                e["install"]["linux-x86_64"]["data"]["install_to"] = json!("SurgeData");
            },
            "only UHeData and XdgData",
        );
        for bad in ["*/.hidden", "*/Z*", "../Z", "*/Z$"] {
            assert!(
                check(|e| {
                    uhe(e);
                    e["install"]["linux-x86_64"]["data"]["path"] = json!(bad);
                })
                .is_err(),
                "{bad}"
            );
        }
        // Without a data folder a `.so` is no plugin path.
        rejected(
            |e| e["formats"]["clap"]["paths"] = json!(["*/Z/Z.64.so"]),
            "must end with .clap",
        );
    }

    /// A Charlatan 3 style entry: the library beside its data folder, which goes to a folder
    /// of its own in the data home.
    fn xdg(e: &mut Value) {
        closed_source(e);
        e["install"]["linux-x86_64"]["url"] = json!("https://blaukraut.info/downloads/c3.zip");
        e["install"]["linux-x86_64"]["data"] =
            json!({"install_to": "XdgData", "under": "c3", "path": "presets"});
        e["formats"]["clap"]["paths"] = json!(["C3.so"]);
        e["formats"]["vst3"]["bundles"] = json!(["C3.so"]);
    }

    #[test]
    fn an_xdg_data_entry_names_its_folder_and_a_plain_library_beside_it() {
        let catalog = check(xdg).unwrap();
        let data = catalog.plugins[0]
            .host_install()
            .unwrap()
            .data
            .clone()
            .unwrap();
        assert_eq!(data.install_to, InstallTo::XdgData);
        assert_eq!(data.under.as_deref(), Some("c3"));
        assert_eq!(DataInstall::library_product("C3.so", "presets"), "C3");
        assert_eq!(DataInstall::library_product("a/Z/Z.64.so", "a/Z"), "Z");
        for (under, why) in [
            (Value::Null, "XdgData needs"),
            (json!("../c3"), "XdgData needs"),
            (json!(".c3"), "XdgData needs"),
        ] {
            rejected(
                |e| {
                    xdg(e);
                    e["install"]["linux-x86_64"]["data"]["under"] = under.clone();
                },
                why,
            );
        }
        rejected(
            |e| {
                uhe(e);
                e["install"]["linux-x86_64"]["data"]["under"] = json!("c3");
            },
            "only XdgData takes",
        );
        for bad in ["*/C3.so", "lib/C 3$.so"] {
            rejected(
                |e| {
                    xdg(e);
                    e["formats"]["clap"]["paths"] = json!([bad]);
                },
                "neither inside the data folder",
            );
        }
        rejected(
            |e| {
                e["content"] = json!({"note": "n", "url": "https://github.com/a/b/c.tar.gz",
                    "sha256": "b".repeat(64), "size_bytes": 5, "install_to": "XdgData"});
            },
            "only for install.data",
        );
    }

    #[test]
    fn uhe_data_is_never_a_content_target() {
        rejected(
            |e| {
                e["content"] = json!({"note": "n", "url": "https://github.com/a/b/c.tar.gz",
                    "sha256": "b".repeat(64), "size_bytes": 5, "install_to": "UHeData"});
            },
            "only for install.data",
        );
    }

    #[test]
    fn rejects_a_newer_schema_even_if_it_has_unknown_fields() {
        let text = json!({"schema_version": 2, "brand_new": true}).to_string();
        let errors = validate(&text).unwrap_err();
        assert!(errors[0].contains("newer"), "{errors:?}");
    }

    #[test]
    fn rejects_oversized_strings() {
        rejected(|e| e["name"] = json!("n".repeat(81)), "name");
        rejected(|e| e["description"] = json!("d".repeat(601)), "description");
        let long = format!("https://github.com/{}", "a".repeat(512));
        rejected(|e| e["homepage"] = json!(long), "homepage");
    }

    #[test]
    fn rejects_a_duplicate_id() {
        let text = doc(vec![entry("same"), entry("same")]).to_string();
        let errors = validate(&text).unwrap_err();
        assert!(errors.iter().any(|e| e.contains("twice")), "{errors:?}");
    }

    #[test]
    fn rejects_bad_id_characters() {
        for bad in ["Surge", "a b", "a_b", "", "é"] {
            let errors = validate(&doc(vec![entry(bad)]).to_string()).unwrap_err();
            assert!(
                errors.iter().any(|e| e.contains("[a-z0-9-]")),
                "{bad:?}: {errors:?}"
            );
        }
    }

    #[test]
    fn rejects_too_many_entries() {
        let plugins = (0..=MAX_ENTRIES).map(|i| entry(&format!("p{i}"))).collect();
        let errors = validate(&doc(plugins).to_string()).unwrap_err();
        assert!(
            errors.iter().any(|e| e.contains("more than 500")),
            "{errors:?}"
        );
        let ok: Vec<_> = (0..MAX_ENTRIES).map(|i| entry(&format!("p{i}"))).collect();
        validate(&doc(ok).to_string()).unwrap();
    }

    #[test]
    fn rejects_too_many_paths() {
        let many: Vec<String> = (0..17).map(|i| format!("d/{i}.clap")).collect();
        rejected(
            |e| e["formats"]["clap"]["paths"] = json!(many),
            "more than 16",
        );
    }

    #[test]
    fn rejects_a_double_star_glob() {
        rejected(
            |e| e["formats"]["clap"]["paths"] = json!(["**/B.clap"]),
            "**",
        );
    }

    #[test]
    fn a_star_never_spans_a_slash() {
        // Enforced by the matcher; validation additionally bans the other wildcard characters.
        assert!(!glob_match("a*b", "a/b"));
        assert!(!glob_match("*.clap", "dir/x.clap"));
        rejected(
            |e| e["formats"]["clap"]["paths"] = json!(["a?/B.clap"]),
            "wildcard",
        );
        rejected(
            |e| e["formats"]["clap"]["paths"] = json!(["a//B.clap"]),
            "component",
        );
    }

    #[test]
    fn rejects_a_path_with_the_wrong_extension() {
        rejected(
            |e| e["formats"]["clap"]["paths"] = json!(["*/B.so"]),
            ".clap",
        );
    }

    #[test]
    fn rejects_an_unparseable_min_app_version() {
        let mut d = doc(vec![entry("test")]);
        d["min_app_version"] = json!("seven");
        assert!(validate(&d.to_string()).is_err());
        assert_eq!(parse_version("0.7.0"), Some((0, 7, 0)));
        assert_eq!(parse_version("1.2"), None);
        assert_eq!(parse_version("1.2.3.4"), None);
    }

    #[test]
    fn rejects_a_bad_sha_and_mismatched_kind_fields() {
        rejected(
            |e| e["install"]["linux-x86_64"]["sha256"] = json!("ABC"),
            "64 lowercase hex",
        );
        rejected(
            |e| e["install"]["linux-x86_64"]["archive"] = json!("deb"),
            "install kind",
        );
        rejected(
            |e| e["install"]["linux-x86_64"]["size_bytes"] = json!(0),
            "size_bytes",
        );
        rejected(
            |e| e["formats"]["vst3"]["class_ids"] = json!(["xyz"]),
            "32 hex",
        );
    }

    #[test]
    fn rejects_unknown_fields() {
        rejected(|e| e["surprise"] = json!(1), "surprise");
    }

    #[test]
    fn reports_every_problem_not_only_the_first() {
        let errors = check(|e| {
            e["homepage"] = json!("http://x");
            e["name"] = json!("");
        })
        .unwrap_err();
        assert_eq!(errors.len(), 2, "{errors:?}");
    }

    #[test]
    fn glob_match_basics() {
        assert!(glob_match(
            "*/Surge XT.clap",
            "surge-xt-linux/Surge XT.clap"
        ));
        assert!(glob_match("Dexed.clap", "Dexed.clap"));
        assert!(glob_match(
            "obxf_products/OB-Xf.clap",
            "obxf_products/OB-Xf.clap"
        ));
        assert!(glob_match(
            "*/Dragonfly*.vst3",
            "d/DragonflyHallReverb.vst3"
        ));
        assert!(glob_match("a*b*c", "aXbYc") && glob_match("a*b*c", "abc"));
        assert!(!glob_match("a*b*c", "aXbY"));
        assert!(!glob_match("Dexed.clap", "dexed.clap"));
    }

    #[test]
    fn glob_match_ignores_a_leading_dot_slash_on_members() {
        assert!(glob_match(
            "*/Surge XT.clap",
            "./surge-xt-linux/Surge XT.clap"
        ));
        assert!(glob_match("Dexed.clap", "./Dexed.clap"));
        // `*` is one directory level, so a member at the root is not matched by `*/...`.
        assert!(!glob_match("*/Surge XT.clap", "./Surge XT.clap"));
        assert!(!glob_match("Dexed.clap", "/Dexed.clap"));
        assert!(!glob_match("*/x.clap", "../x.clap"));
        assert!(!glob_match("*/x.clap", "a//x.clap"));
    }

    #[test]
    fn glob_match_dpf_plugins_picks_fifteen_and_not_a_nested_dir() {
        let names = [
            "3BandEQ",
            "3BandSplitter",
            "AmplitudeImposer",
            "CycleShifter",
            "Kars",
            "MVerb",
            "Nekobi",
            "PingPongPan",
            "ProM",
            "glBars",
            "MaPitchShifter",
            "MaBitcrusher",
            "MaGigaverb",
            "MaFreeverb",
            "MaChorus",
        ];
        let mut members: Vec<String> = names
            .iter()
            .map(|n| format!("DPF-Plugins-v1.7/{n}.clap"))
            .collect();
        members.push("DPF-Plugins-v1.7/nested/Extra.clap".to_string());
        members.push("DPF-Plugins-v1.7/3BandEQ.vst3".to_string());
        members.push("Other-v1.7/3BandEQ.clap".to_string());
        let hits = members
            .iter()
            .filter(|m| glob_match("DPF-Plugins-v1.7/*.clap", m))
            .count();
        assert_eq!(hits, 15);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn format_aliases_from_the_vendored_file_map_the_observed_surge_pair() {
        let catalog = Catalog::embedded(&mut LoadWarnings::default());
        let aliases = FormatAliases::from_catalog(&catalog);
        assert_eq!(
            aliases.clap_id_for("abcdef019182faeb566d624153675854"),
            Some("org.surge-synth-team.surge-xt")
        );
        assert_eq!(
            aliases.clap_id_for("abcdef019182faeb566d624153465854"),
            Some("org.surge-synth-team.surge-xt-fx")
        );
    }

    #[test]
    fn the_manifest_parses_a_midi_effect_entry_and_keeps_it() {
        let catalog = check(|e| e["kind"] = json!("midi-effect")).unwrap();
        assert_eq!(catalog.plugins.len(), 1);
        assert_eq!(catalog.plugins[0].kind, PluginKind::MidiEffect);
        assert!(check(|e| e["kind"] = json!("midi_effect")).is_err());
    }

    #[test]
    fn format_aliases_map_a_hand_made_entry_with_both_ids() {
        let mut e = entry("both");
        e["formats"]["clap"]["plugin_ids"] = json!(["org.a.one", "org.a.two"]);
        e["formats"]["vst3"]["class_ids"] = json!([CLASS_A, CLASS_B.to_uppercase()]);
        let mut only_clap = entry("clap-only");
        only_clap["formats"]["vst3"] = Value::Null;
        let catalog = validate(&doc(vec![e, only_clap]).to_string()).unwrap();
        let aliases = FormatAliases::from_catalog(&catalog);
        assert_eq!(aliases.clap_id_for(CLASS_A), Some("org.a.one"));
        assert_eq!(aliases.clap_id_for(CLASS_B), Some("org.a.two"));
        assert_eq!(
            aliases.clap_id_for("00000000000000000000000000000000"),
            None
        );
    }

    #[test]
    fn misaligned_id_lists_are_rejected() {
        rejected(
            |e| e["formats"]["clap"]["plugin_ids"] = json!(["org.a.one", "org.a.two"]),
            "index-aligned",
        );
    }
}
