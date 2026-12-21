//! Names a user gives things, and the file names made of them. A track, clip or song name is
//! foreign text to the file system: "AC/DC" or "../x" must never become a path, so every file
//! named after one goes through `file_stem`. The display name itself stays as typed.

/// Longest file name written, in bytes (most filesystems allow 255).
pub(crate) const MAX_NAME_BYTES: usize = 200;
/// Longest stem made of a display name, in bytes: two of them and a suffix still fit 255
/// (an export stem is `<song> - 03 <track>.flac`).
const STEM_BYTES: usize = 120;
/// The stem used when nothing usable is left of a name.
const FALLBACK_STEM: &str = "Untitled";

/// Characters a file name cannot hold on Linux, macOS or Windows: the two path separators and
/// what Windows refuses.
pub(crate) const FORBIDDEN_CHARS: [char; 9] = ['/', '\\', ':', '*', '?', '"', '<', '>', '|'];

/// Names Windows reserves as devices, with or without an extension.
pub(crate) const RESERVED_STEMS: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Suffixes `make_unique_name` tries, in order.
const NAME_SUFFIXES: &str = "123456789ABCDEFGHIJKLMNOPQRSTUVWXYZ";

/// FNV-1a: a hash that does not change with the toolchain, for names that persist on disk.
pub(crate) fn fnv1a(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325, |h, &b| {
        (h ^ u64::from(b)).wrapping_mul(0x0000_0100_0000_01b3)
    })
}

/// The stem of a file named after `name` (a track, a clip, a song): safe on every OS, so
/// "AC/DC" gives "AC_DC" and "../x" gives "_x".
pub(crate) fn file_stem(name: &str) -> String {
    safe_file_name(name, FALLBACK_STEM, STEM_BYTES)
}

/// `name` made safe to write as one file name, one rule on every OS so a folder moves between
/// machines: a path separator, a character Windows refuses or a control character becomes `_`
/// (the name is never cut to its last part); Unicode format characters (U+202E, which can make
/// "evil\u{202E}vaw.exe" read as a .wav, and kin) go; leading dots and spaces go, so no hidden
/// file and no `..`, as do trailing dots and spaces; a Windows device name (`CON`, `nul.txt`)
/// gets a `_` prefix; at most `max_bytes`, cut on a character boundary with a short extension
/// kept. Nothing left gives `fallback`.
pub(crate) fn safe_file_name(name: &str, fallback: &str, max_bytes: usize) -> String {
    let mapped: String = name
        .trim()
        .chars()
        .filter(|c| !is_format_char(*c))
        .map(|c| {
            if FORBIDDEN_CHARS.contains(&c) || c.is_control() {
                '_'
            } else {
                c
            }
        })
        .collect();
    let trimmed = mapped
        .trim_start_matches(['.', ' '])
        .trim_end_matches(['.', ' ']);
    if trimmed.is_empty() {
        return fallback.to_string();
    }
    let first_part = trimmed.split('.').next().unwrap_or("");
    let reserved = RESERVED_STEMS
        .iter()
        .any(|r| r.eq_ignore_ascii_case(first_part.trim_end()));
    let named = if reserved {
        format!("_{trimmed}")
    } else {
        trimmed.to_string()
    };
    // A cut can end on a dot or a space again.
    shorten(&named, max_bytes)
        .trim_end_matches(['.', ' '])
        .to_string()
}

/// Why `name` cannot be used as one file or folder name on every OS, as a phrase to follow a
/// noun ("Name can't contain ':'"), or `Ok`. Refused rather than mapped, for a name the user
/// types and sees again; `safe_file_name` is the mapping for names made of foreign text.
/// Checked against the raw name: trimming first would swallow a trailing space. A Windows
/// device name is reserved by the part before the first dot (`NUL.wav`).
pub(crate) fn refuse_as_file_name(name: &str) -> Result<(), String> {
    if name.ends_with(' ') || name.ends_with('.') {
        return Err("can't end with a space or a period".to_string());
    }
    // A leading dot hides the file, and `..` would name the folder above.
    if name.starts_with('.') {
        return Err("can't start with a period".to_string());
    }
    if let Some(bad) = name
        .chars()
        .find(|c| FORBIDDEN_CHARS.contains(c) || c.is_control())
    {
        return Err(format!("can't contain '{bad}'"));
    }
    let stem = name.split('.').next().unwrap_or("").trim_end();
    if RESERVED_STEMS.iter().any(|r| r.eq_ignore_ascii_case(stem)) {
        return Err("is a reserved name on Windows".to_string());
    }
    Ok(())
}

/// Unicode's format characters (category Cf) that matter in a file name: the bidi
/// controls and the invisible joiners and marks.
pub(crate) fn is_format_char(c: char) -> bool {
    matches!(c,
        '\u{00AD}' | '\u{061C}' | '\u{180E}' | '\u{200B}'..='\u{200F}' | '\u{202A}'..='\u{202E}'
        | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{206F}' | '\u{FEFF}' | '\u{FFF9}'..='\u{FFFB}')
}

/// `name` cut to at most `max` bytes on a character boundary, the extension kept whole
/// when it is short enough to keep.
pub(crate) fn shorten(name: &str, max: usize) -> String {
    if name.len() <= max {
        return name.to_string();
    }
    let (stem, ext) = split_extension(name);
    let ext = if ext.len() + 1 < max / 2 { ext } else { "" };
    let room = max - if ext.is_empty() { 0 } else { ext.len() + 1 };
    let mut end = room.min(stem.len());
    while !stem.is_char_boundary(end) {
        end -= 1;
    }
    if ext.is_empty() {
        stem[..end].to_string()
    } else {
        format!("{}.{ext}", &stem[..end])
    }
}

/// (stem, extension) of a file name; a two-part archive extension (`.tar.gz`) counts as
/// one, so "pack.tar.gz" becomes "pack (2).tar.gz", not "pack.tar (2).gz".
pub(crate) fn split_extension(name: &str) -> (&str, &str) {
    let lower = name.to_ascii_lowercase();
    for double in [".tar.gz", ".tar.xz"] {
        if lower.ends_with(double) && name.len() > double.len() {
            let cut = name.len() - double.len();
            return (&name[..cut], &name[cut + 1..]);
        }
    }
    match name.rfind('.') {
        Some(dot) if dot > 0 => (&name[..dot], &name[dot + 1..]),
        _ => (name, ""),
    }
}

/// The file name `name`, or "stem (2).ext", "stem (3).ext", ... : the first one `taken` says
/// is free.
pub(crate) fn unique_name(name: &str, taken: impl Fn(&str) -> bool) -> String {
    if !taken(name) {
        return name.to_string();
    }
    let (stem, ext) = split_extension(name);
    (2..)
        .map(|n| {
            let suffix = format!(" ({n})");
            let stem = shorten(
                stem,
                MAX_NAME_BYTES.saturating_sub(suffix.len() + ext.len() + 1),
            );
            if ext.is_empty() {
                format!("{stem}{suffix}")
            } else {
                format!("{stem}{suffix}.{ext}")
            }
        })
        .find(|candidate| !taken(candidate))
        .expect("an unbounded range always finds a free name")
}

/// The display name `desired` if free, else the first free " 1".." 9", " A".." Z"
/// variant; `None` if all collide.
pub(crate) fn make_unique_name(desired: &str, taken: impl Fn(&str) -> bool) -> Option<String> {
    if !taken(desired) {
        return Some(desired.to_string());
    }
    for ch in NAME_SUFFIXES.chars() {
        let candidate = format!("{desired} {ch}");
        if !taken(&candidate) {
            return Some(candidate);
        }
    }
    None
}

/// The stem a list groups `name` under when it ends in one lowercase ASCII letter directly after
/// a digit ("Vox take 261207 02b" gives "Vox take 261207 02"); `None` for any other name.
pub(crate) fn letter_group(name: &str) -> Option<&str> {
    let [.., digit, letter] = name.as_bytes() else {
        return None;
    };
    (digit.is_ascii_digit() && letter.is_ascii_lowercase()).then(|| &name[..name.len() - 1])
}

/// One more than the highest number that follows `prefix` in `names` (digits only, anything
/// after them ignored), 1 when none does: the one rule of every "<name> take N". Deleting the
/// highest take gives its number again; only a gap below it is never filled.
pub(crate) fn next_number_after(names: impl Iterator<Item = impl AsRef<str>>, prefix: &str) -> u32 {
    names
        .filter_map(|n| {
            let digits = n.as_ref().strip_prefix(prefix)?;
            let end = digits
                .find(|c: char| !c.is_ascii_digit())
                .unwrap_or(digits.len());
            digits[..end].parse::<u32>().ok()
        })
        .max()
        .map_or(1, |highest| highest.saturating_add(1))
}

#[cfg(test)]
mod tests;
