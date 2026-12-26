//! Reading a downloaded archive without trusting it. The order is fixed: **list** the members
//! (`list_members`), decide which of them we would extract and refuse anything odd
//! (`safe_members`, pure), extract just those (`extract_members`) and **check what landed on
//! disk** (`verify_extracted`): tar and unzip both extract symlinks that may point anywhere, so
//! the listing alone is not enough.

use std::collections::HashSet;
use std::path::{Component, Path, PathBuf};

use super::manifest::{glob_match, Archive};
use super::tools::{self, Member, MemberKind, Tool, ToolCtx, ToolError};

/// More listed members than this is not a plugin archive. The parsers stop at the same count,
/// so a listing that reaches it may have been cut short and is refused too.
pub(crate) const MAX_MEMBERS: usize = tools::MAX_LIST_ENTRIES;
/// The declared uncompressed total may be at most this many times the archive's size. Real
/// plugin releases go far past the usual 4: xz over unstripped binaries reaches 25
/// (Dragonfly Reverb 3.2.10), so only a bomb-like ratio is refused here; `MAX_TOTAL_BYTES`
/// bounds the rest.
pub(crate) const MAX_EXPANSION_RATIO: u64 = 64;
/// Whatever the archive's own size, never expand past this.
pub(crate) const MAX_TOTAL_BYTES: u64 = 4 * 1024 * 1024 * 1024;

/// An archive on disk and where its helper files may go (a deb's inner `data.tar.*`).
pub(crate) struct ArchiveRef<'a> {
    pub path: &'a Path,
    pub kind: Archive,
    pub scratch: &'a Path,
}

/// The kind whose tool reads `kind` here: stock Windows has no `unzip`, and its own `tar`
/// (bsdtar) reads a ZIP as it does a tarball.
fn read_as(kind: Archive) -> Archive {
    match kind {
        Archive::Zip if cfg!(windows) => Archive::TarGz,
        _ => kind,
    }
}

/// Lists every member through the tool that matches `archive.kind`.
pub(crate) fn list_members(ctx: &ToolCtx, archive: &ArchiveRef) -> Result<Vec<Member>, String> {
    let (inv, parse): (_, fn(&str) -> Vec<Member>) = match read_as(archive.kind) {
        Archive::TarGz | Archive::TarXz | Archive::Tgz => {
            (tools::tar_list(archive.path), tools::parse_tar_list)
        }
        Archive::Zip => (tools::unzip_list(archive.path), tools::parse_unzip_list),
        Archive::SevenZ => (tools::sevenz_list(archive.path), tools::parse_sevenz_list),
        Archive::Deb => {
            let inner = deb_data_archive(ctx, archive)?;
            (tools::tar_list(&inner), tools::parse_tar_list)
        }
        Archive::None => return Err("this entry has no archive to read".into()),
    };
    let out = ctx.run(inv).map_err(|e| match &e {
        // What bsdtar says of a name the Windows code page cannot hold.
        ToolError::Failed { stderr_tail, .. }
            if stderr_tail.contains("empty or unreadable filename") =>
        {
            "it holds file names this system's unpacker cannot read".into()
        }
        _ => e.to_string(),
    })?;
    if out.stdout_truncated {
        return Err("the archive has too many entries".into());
    }
    Ok(parse(&out.stdout))
}

/// A `.deb` is an `ar` archive whose payload is `data.tar.*`; that member is pulled out into
/// `scratch` once and read like any tarball.
fn deb_data_archive(ctx: &ToolCtx, archive: &ArchiveRef) -> Result<PathBuf, String> {
    let listing = ctx
        .run(tools::ar_list(archive.path))
        .map_err(|e| e.to_string())?;
    let name = tools::parse_ar_list(&listing.stdout)
        .into_iter()
        .map(|m| m.path)
        .find(|n| n.starts_with("data.tar"))
        .ok_or("the .deb has no data.tar member")?;
    let inner = archive.scratch.join(&name);
    if !inner.is_file() {
        std::fs::create_dir_all(archive.scratch).map_err(|e| e.to_string())?;
        let inv =
            tools::ar_extract(archive.path, &name, archive.scratch).map_err(|e| e.to_string())?;
        ctx.run(inv).map_err(|e| e.to_string())?;
    }
    Ok(inner)
}

/// What a kept member is for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Role {
    Plugin,
    Companion,
    /// Inside the plugin's data folder (`manifest::DataInstall`).
    Data,
}

/// A member `safe_members` accepted: a regular file, extractable by exactly this name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct SafeMember {
    pub path: String,
    pub size: u64,
    /// The glob hit this file belongs to: itself, or the bundle directory holding it.
    pub root: String,
    pub role: Role,
}

/// What the manifest asks for, and the size the declared total is measured against.
pub(crate) struct Wanted<'a> {
    pub plugins: &'a [String],
    pub companions: &'a [String],
    /// A glob naming the plugin's data folder, whose regular files at any depth all come along.
    pub data: Option<&'a str>,
    pub archive_size: u64,
}

/// The data folder `safe_members` kept, by its name in the archive.
pub(crate) fn data_root(members: &[SafeMember]) -> Option<&str> {
    members
        .iter()
        .find(|m| m.role == Role::Data)
        .map(|m| m.root.as_str())
}

/// A plugin file or bundle directory the globs hit, `root` being its name in the archive.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Hit {
    pub root: String,
    pub is_dir: bool,
}

pub(crate) fn hits(members: &[SafeMember]) -> Vec<Hit> {
    let mut found: Vec<Hit> = Vec::new();
    for m in members.iter().filter(|m| m.role == Role::Plugin) {
        let is_dir = m.path != m.root;
        match found.iter_mut().find(|h| h.root == m.root) {
            Some(hit) => hit.is_dir |= is_dir,
            None => found.push(Hit {
                root: m.root.clone(),
                is_dir,
            }),
        }
    }
    found
}

/// `a`, `a/b`, `a/b/c` for `a/b/c`.
fn prefixes(path: &str) -> impl Iterator<Item = &str> {
    path.match_indices('/')
        .map(|(at, _)| &path[..at])
        .chain(std::iter::once(path))
        .filter(|p| !p.is_empty())
}

fn basename(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

/// `[^/]+\.(clap|vst3|so)`: a name with a catalogue format's probe extension.
fn is_plugin_name(name: &str) -> bool {
    crate::plugin_format::PluginFormat::catalogue_formats()
        .filter_map(|f| f.spec().catalogue.as_ref())
        .flat_map(|c| c.probe_extensions)
        .any(|ext| {
            name.len() > ext.len() + 1
                && name.ends_with(ext)
                && name.as_bytes()[name.len() - ext.len() - 1] == b'.'
        })
}

/// Which listed members to extract, or why the archive is refused. A plugin glob hits a regular
/// file, or a directory (a bundle), whose regular files at any depth all come along (a `.vst3`
/// holds `Contents/x86_64-linux/x.so` and resources). Any link or device the globs reach, a
/// `..` or absolute name anywhere, too many members or an implausible declared size refuses
/// the whole archive; so does a glob that matches nothing.
pub(crate) fn safe_members(members: &[Member], wanted: &Wanted) -> Result<Vec<SafeMember>, String> {
    check_listing(members, wanted.archive_size)?;

    let mut kept: Vec<SafeMember> = Vec::new();
    for glob in wanted.plugins {
        let mut matched = false;
        for m in members {
            let Some(root) = prefixes(&m.path).find(|p| glob_match(glob, p)) else {
                continue;
            };
            match m.kind {
                MemberKind::File => {}
                MemberKind::Dir => continue,
                MemberKind::Symlink | MemberKind::Other => {
                    return Err(format!("{:?} is a link or device file", m.path));
                }
            }
            if !is_plugin_name(basename(root)) {
                return Err(format!("{root:?} is not named like a plugin"));
            }
            matched = true;
            kept.push(SafeMember {
                path: m.path.clone(),
                size: m.size,
                root: root.to_string(),
                role: Role::Plugin,
            });
        }
        if !matched {
            return Err(format!("nothing in the archive matches {glob}"));
        }
    }
    for glob in wanted.companions {
        let mut matched = false;
        for m in members.iter().filter(|m| glob_match(glob, &m.path)) {
            match m.kind {
                MemberKind::File => {}
                MemberKind::Dir => continue,
                MemberKind::Symlink | MemberKind::Other => {
                    return Err(format!("{:?} is a link or device file", m.path));
                }
            }
            matched = true;
            kept.push(SafeMember {
                path: m.path.clone(),
                size: m.size,
                root: m.path.clone(),
                role: Role::Companion,
            });
        }
        if !matched {
            return Err(format!("nothing in the archive matches {glob}"));
        }
    }
    if let Some(glob) = wanted.data {
        let mut root_found: Option<&str> = None;
        for m in members {
            // A strict prefix: the glob names the folder, never a file.
            let Some(root) = prefixes(&m.path)
                .filter(|p| p.len() < m.path.trim_end_matches('/').len())
                .find(|p| glob_match(glob, p))
            else {
                if glob_match(glob, m.path.trim_end_matches('/')) && m.kind != MemberKind::Dir {
                    return Err(format!("{:?} is not a folder", m.path));
                }
                continue;
            };
            match m.kind {
                MemberKind::File => {}
                MemberKind::Dir => continue,
                MemberKind::Symlink | MemberKind::Other => {
                    return Err(format!("{:?} is a link or device file", m.path));
                }
            }
            match root_found {
                Some(other) if other != root => {
                    return Err(format!("{glob} matches two folders, {other} and {root}"));
                }
                _ => root_found = Some(root),
            }
            kept.push(SafeMember {
                path: m.path.clone(),
                size: m.size,
                root: root.to_string(),
                role: Role::Data,
            });
        }
        if root_found.is_none() {
            return Err(format!("nothing in the archive matches {glob}"));
        }
    }

    let mut seen = HashSet::new();
    kept.retain(|m| seen.insert(m.path.clone()));
    // Only names that reach a tool's command line are checked: a file hit's own, a bundle
    // directory's (`extract_members`); the files inside a bundle come along with their
    // directory and may hold any characters the archive's format allows.
    for m in &kept {
        let inside_bundle = matches!(m.role, Role::Plugin | Role::Data) && m.path != m.root;
        let (name, what) = if inside_bundle {
            (&m.root, "a folder")
        } else {
            (&m.path, "a file")
        };
        if let Err(tools::ToolError::BadArgument(why)) = tools::check_member_name(name) {
            return Err(format!(
                "{what} in the archive has a name this installer refuses: {why}"
            ));
        }
    }
    Ok(kept)
}

fn has_octal_escape(name: &str) -> bool {
    name.as_bytes()
        .windows(4)
        .any(|w| w[0] == b'\\' && w[1..].iter().all(|b| (b'0'..=b'7').contains(b)))
}

/// What refuses an archive whatever is wanted from it: too many members, a member name that
/// could land outside the destination, a declared size past the expansion cap.
fn check_listing(members: &[Member], archive_size: u64) -> Result<(), String> {
    if members.len() >= MAX_MEMBERS {
        return Err(format!("the archive has more than {MAX_MEMBERS} entries"));
    }
    // A `\` is refused outright: `unzip` turns it into a separator for an archive made on
    // Windows, so `..\x` would otherwise pass as one harmless name here and land as `../x`.
    // Windows' `tar` lists such a name with `/` already, and extracts it so (a name that also
    // holds a `/` keeps its `\`). On Windows a `:` names a drive or a file's hidden stream.
    if let Some(m) = members.iter().find(|m| {
        m.path.starts_with('/')
            || m.path.contains('\\')
            || (cfg!(windows) && m.path.contains(':'))
            || m.path.split('/').any(|c| c == "..")
    }) {
        // Without a UTF-8 locale `tar` lists `é` as `\303\251`; say so instead of blaming the pack.
        let hint = if has_octal_escape(&m.path) {
            " (the tools list non-ASCII names as escapes without a UTF-8 locale: install one)"
        } else {
            ""
        };
        return Err(format!(
            "the archive has an unsafe member name {:?}{hint}",
            m.path
        ));
    }
    let total = members.iter().fold(0u64, |a, m| a.saturating_add(m.size));
    let cap = archive_size
        .saturating_mul(MAX_EXPANSION_RATIO)
        .min(MAX_TOTAL_BYTES);
    if total > cap {
        return Err(format!(
            "the archive would expand to {} MB, more than the {} MB its size allows",
            total / 1_000_000,
            cap / 1_000_000
        ));
    }
    Ok(())
}

/// Every regular file of a sound pack (Online libraries): `safe_members`' refusals without
/// its globs, since a pack is wanted whole; any link or device refuses it. Names are not
/// checked against the tools' wildcard characters: `extract_whole` names no member.
pub(crate) fn safe_pack_members(
    members: &[Member],
    archive_size: u64,
) -> Result<Vec<SafeMember>, String> {
    check_listing(members, archive_size)?;
    let mut kept = Vec::new();
    for m in members {
        match m.kind {
            MemberKind::File => kept.push(SafeMember {
                path: m.path.clone(),
                size: m.size,
                root: m.path.clone(),
                role: Role::Data,
            }),
            MemberKind::Dir => {}
            MemberKind::Symlink | MemberKind::Other => {
                return Err(format!("{:?} is a link or device file", m.path));
            }
        }
    }
    if kept.is_empty() {
        return Err("the archive holds no files".into());
    }
    Ok(kept)
}

/// Extracts the whole archive into the existing, empty directory `dest`, then checks with
/// `verify_extracted` that exactly `members` landed (no link, no stray file). For a sound
/// pack whose every member `safe_pack_members` accepted.
pub(crate) fn extract_whole(
    ctx: &ToolCtx,
    archive: &ArchiveRef,
    members: &[SafeMember],
    dest: &Path,
) -> Result<(), String> {
    let inv = match read_as(archive.kind) {
        Archive::TarGz | Archive::TarXz | Archive::Tgz => {
            tools::tar_extract_all(archive.path, dest)
        }
        Archive::Zip => tools::unzip_extract_all(archive.path, dest),
        Archive::SevenZ => tools::sevenz_extract_all(archive.path, dest),
        Archive::Deb | Archive::None => return Err("not a sound pack's archive".into()),
    };
    ctx.run(inv).map_err(|e| e.to_string())?;
    verify_extracted(dest, members)
}

/// Extracts exactly `members` into the existing, empty directory `dest`, then checks the
/// result with `verify_extracted`.
pub(crate) fn extract_members(
    ctx: &ToolCtx,
    archive: &ArchiveRef,
    members: &[SafeMember],
    dest: &Path,
) -> Result<(), String> {
    let (files, dirs) = extraction_names(members);
    let inv = match read_as(archive.kind) {
        Archive::TarGz | Archive::TarXz | Archive::Tgz => {
            tools::tar_extract(archive.path, &files, &dirs, dest)
        }
        Archive::Zip => tools::unzip_extract(archive.path, &files, &dirs, dest),
        Archive::SevenZ => tools::sevenz_extract(archive.path, &files, &dirs, dest),
        Archive::Deb => tools::tar_extract(&deb_data_archive(ctx, archive)?, &files, &dirs, dest),
        Archive::None => return Err("this entry has no archive to read".into()),
    }
    .map_err(|e| e.to_string())?;
    ctx.run(inv).map_err(|e| e.to_string())?;
    verify_extracted(dest, members)
}

/// What goes on the tool's command line: the files to name one by one, and the bundle
/// directories to name once each. A bundle can hold thousands of files whose names may carry
/// characters the tools would expand (`[ ]`), so the inner files are never named; `members`
/// keeps them for `verify_extracted`.
fn extraction_names(members: &[SafeMember]) -> (Vec<String>, Vec<String>) {
    let mut dirs: Vec<String> = Vec::new();
    for hit in hits(members).into_iter().filter(|h| h.is_dir) {
        dirs.push(hit.root);
    }
    dirs.extend(data_root(members).map(str::to_string));
    let mut files: Vec<String> = Vec::new();
    for m in members {
        let in_dir = dirs.iter().any(|d| {
            m.path
                .strip_prefix(d.as_str())
                .is_some_and(|r| r.starts_with('/'))
        });
        if !in_dir && !files.contains(&m.path) {
            files.push(m.path.clone());
        }
    }
    (files, dirs)
}

/// `./a/b` and `a/b` are the same file.
fn relative(path: &str) -> PathBuf {
    Path::new(path)
        .components()
        .filter(|c| matches!(c, Component::Normal(_)))
        .collect()
}

/// After extraction: every expected file is there as a regular file reached through real
/// directories only, and nothing else is on disk: no symlink anywhere, no stray file.
pub(crate) fn verify_extracted(dest: &Path, members: &[SafeMember]) -> Result<(), String> {
    let expected: HashSet<PathBuf> = members
        .iter()
        .map(|m| dest.join(relative(&m.path)))
        .collect();
    for path in &expected {
        let mut at = dest.to_path_buf();
        let tail = path.strip_prefix(dest).map_err(|e| e.to_string())?;
        let parts: Vec<_> = tail.components().collect();
        for (i, part) in parts.iter().enumerate() {
            at.push(part);
            let meta = std::fs::symlink_metadata(&at)
                .map_err(|_| format!("{} was not extracted", tail.display()))?;
            let last = i + 1 == parts.len();
            let good = if last { meta.is_file() } else { meta.is_dir() };
            if !good {
                return Err(format!(
                    "{} was extracted as something other than a plain file",
                    tail.display()
                ));
            }
        }
    }
    let mut pending = vec![dest.to_path_buf()];
    while let Some(dir) = pending.pop() {
        for entry in std::fs::read_dir(&dir)
            .map_err(|e| e.to_string())?
            .flatten()
        {
            let path = entry.path();
            let meta = std::fs::symlink_metadata(&path).map_err(|e| e.to_string())?;
            if meta.is_dir() {
                pending.push(path);
            } else if !meta.is_file() {
                return Err(format!(
                    "extraction left a link or special file: {}",
                    path.display()
                ));
            } else if !expected.contains(&path) {
                return Err(format!(
                    "extraction left an unexpected file: {}",
                    path.display()
                ));
            }
        }
    }
    Ok(())
}

/// Which tools reading `kind` needs.
pub(crate) fn tools_needed(kind: Archive) -> Vec<Tool> {
    match read_as(kind) {
        Archive::TarGz | Archive::TarXz | Archive::Tgz => vec![Tool::Tar],
        Archive::Zip => vec![Tool::Unzip],
        Archive::SevenZ => vec![Tool::SevenZ],
        Archive::Deb => vec![Tool::Ar, Tool::Tar],
        Archive::None => Vec::new(),
    }
}
