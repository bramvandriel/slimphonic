//! A `.vstpreset` file (the SDK's preset container), read for a file dropped on a VST3
//! plugin's window. The file is foreign input: capped, every offset and size checked, only the
//! two state chunks copied, and the whole read behind `load_guarded`. Little-endian: a 48-byte
//! header (`"VST3"`, an i32 version, the class id as 32 ASCII hex digits, an i64 offset of the
//! chunk list), then at that offset `"List"`, an i32 count and 20-byte entries (a 4-byte id, an
//! i64 offset, an i64 size). `Comp` (the component state) is required, `Cont` (the
//! controller's) optional; `Info` and `Prog` are ignored, and the first of each chunk wins.

use super::Vst3SavedState;
use std::io::Read;
use std::path::Path;

/// Larger than any real preset by far (sample-based ones are tens of MB).
const MAX_BYTES: u64 = 128 << 20;
/// A real file has a handful of chunks (`Info`, `Comp`, `Cont`, `Prog`).
const MAX_CHUNKS: usize = 64;
const HEADER_LEN: usize = 48;
const LIST_HEADER_LEN: usize = 8;
const ENTRY_LEN: usize = 20;
const CLASS_ID_DIGITS: usize = 32;

/// What a `.vstpreset` holds for a plugin.
pub(crate) struct VstPresetFile {
    /// The class the preset was made for, as the file spells it (case as written).
    pub class_id_hex: String,
    pub state: Vst3SavedState,
}

/// Reads the preset at `path`; the `Err` is a short reason fit for the Status bar.
pub(crate) fn read_preset_file(path: &Path) -> Result<VstPresetFile, String> {
    read_capped(path, MAX_BYTES)
}

pub(super) fn read_capped(path: &Path, cap: u64) -> Result<VstPresetFile, String> {
    crate::load_safety::load_guarded(|| {
        let file = std::fs::File::open(path).map_err(|e| format!("it cannot be read ({e})"))?;
        let mut bytes = Vec::new();
        file.take(cap + 1)
            .read_to_end(&mut bytes)
            .map_err(|e| format!("it cannot be read ({e})"))?;
        if bytes.len() as u64 > cap {
            return Err("it is too large to be a preset".to_string());
        }
        parse(&bytes)
    })
}

pub(super) fn parse(bytes: &[u8]) -> Result<VstPresetFile, String> {
    if bytes.len() < HEADER_LEN {
        return Err("it is too short to be a .vstpreset".to_string());
    }
    if &bytes[0..4] != b"VST3" {
        return Err("it is not a .vstpreset (wrong header)".to_string());
    }
    if i32_at(bytes, 4) < 1 {
        return Err("its version is not one that is known".to_string());
    }
    let id = &bytes[8..8 + CLASS_ID_DIGITS];
    if !id.iter().all(u8::is_ascii_hexdigit) {
        return Err("its class id is not 32 hex digits".to_string());
    }
    let class_id_hex = String::from_utf8_lossy(id).into_owned();

    let list_at = region(bytes, i64_at(bytes, 40), LIST_HEADER_LEN as i64)
        .ok_or("its chunk list lies outside the file")?;
    if &bytes[list_at.clone()][0..4] != b"List" {
        return Err("its chunk list is damaged".to_string());
    }
    let count = usize::try_from(i32_at(bytes, list_at.start + 4))
        .map_err(|_| "its chunk list is damaged".to_string())?;
    if count > MAX_CHUNKS {
        return Err("it lists too many chunks".to_string());
    }
    let entries = list_at.end;
    if bytes.len() - entries < count * ENTRY_LEN {
        return Err("its chunk list runs past the end of the file".to_string());
    }

    let (mut component, mut controller) = (None, None);
    for entry in (0..count).map(|i| entries + i * ENTRY_LEN) {
        let slot = match &bytes[entry..entry + 4] {
            b"Comp" => &mut component,
            b"Cont" => &mut controller,
            _ => continue,
        };
        if slot.is_some() {
            continue;
        }
        let chunk = region(bytes, i64_at(bytes, entry + 4), i64_at(bytes, entry + 12))
            .ok_or("a chunk lies outside the file")?;
        *slot = Some(bytes[chunk].to_vec());
    }
    let component = component.ok_or("it holds no plugin state (no Comp chunk)")?;
    Ok(VstPresetFile {
        class_id_hex,
        state: Vst3SavedState {
            component,
            controller,
        },
    })
}

/// `offset..offset + size` as indices into `bytes`, when both are non-negative and the span
/// lies inside it.
fn region(bytes: &[u8], offset: i64, size: i64) -> Option<std::ops::Range<usize>> {
    let start = usize::try_from(offset).ok()?;
    let end = start.checked_add(usize::try_from(size).ok()?)?;
    (end <= bytes.len()).then_some(start..end)
}

// The callers have checked that eight bytes lie at `at`.
fn i32_at(bytes: &[u8], at: usize) -> i32 {
    i32::from_le_bytes(bytes[at..at + 4].try_into().unwrap())
}

fn i64_at(bytes: &[u8], at: usize) -> i64 {
    i64::from_le_bytes(bytes[at..at + 8].try_into().unwrap())
}
