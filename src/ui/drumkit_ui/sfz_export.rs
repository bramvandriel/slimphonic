//! "Export kit...": the running kit written as `<name>/<name>.sfz` plus its samples in
//! `<name>/samples/`, with the pad knobs folded into the layers so another SFZ player (or this
//! one, importing it) sounds as the kit does. The writing touches no UI: it takes pads and a
//! destination, so the rules are tested without a window.

use super::sfz_import::{kit_instrument, KitPad};
use super::*;
use crate::platform::fs::{write_atomic, Durability};
use std::collections::HashMap;

/// The Mode value of Gate: not exported (Run is the default, Envelope is folded).
const MODE_GATE: usize = 1;
/// Group numbers a two-pad choke group writes, one per pad (`BASE + pad`): far above the
/// numbers a kit writes by hand.
const CHOKE_GROUP_BASE: u32 = 1000;

/// A pad's left and right balance gains: `note_expression::balance_gains`, which the plugin
/// plays with.
pub(super) fn combine_pan(layer: f32, pad: f32) -> (f32, f32) {
    let (a_l, a_r) = note_expression::balance_gains(layer);
    let (b_l, b_r) = note_expression::balance_gains(pad);
    let (left, right) = (a_l * b_l, a_r * b_r);
    let loud = left.max(right);
    if loud <= 0.0 {
        return (0.0, LAYER_SILENT_DB);
    }
    let pan = if left < right {
        1.0 - left / right
    } else {
        -(1.0 - right / left)
    };
    (pan, decibel::gain_to_db(loud))
}

/// The gain that is silence for a layer: the plugin's own limit.
pub(super) const LAYER_SILENT_DB: f32 = -96.0;

/// Folds pad `pad`'s knobs into `layer` the way the plugin combines them when a pad plays
/// (`plugins/slimphonic_drumkit/src/lib.rs` `render_pads`, `pad.rs` `start_picked`). `choke` is
/// the `(group, off_by)` its choke group becomes.
fn fold_knobs(
    layer: &mut ClapDrumkitLayer,
    handle: &Arc<InstrumentHandle>,
    pad: usize,
    choke: Option<(u32, u32)>,
) {
    let knob = |slot| pad_control(handle, pad, slot).map_or(0.0, |c| c.value.get());
    // Volume multiplies the pad's output: dB add (`render_pads`' `db_to_gain`).
    layer.gain_db += knob(SLOT_VOLUME_DB);
    // Tune is rounded to whole semitones and added to the layer's cents (`start_picked`).
    layer.tune_cents += knob(SLOT_TUNE).round() * 100.0;
    if knob(SLOT_PAN) != 0.0 {
        // The pad's balance multiplies the layer's (`render_pads` after `pad.rs` `placed`): the
        // product of two linear balances is a balance times one overall gain. Exact for a layer
        // of width 1; a width of its own mixes the sides between the two stages.
        let (pan, db) = combine_pan(layer.pan, knob(SLOT_PAN));
        (layer.pan, layer.gain_db) = (pan, layer.gain_db + db);
    }
    layer.gain_db = layer.gain_db.max(LAYER_SILENT_DB);
    if let Some((group, off_by)) = choke {
        layer.group = if layer.group == 0 { group } else { layer.group };
        layer.off_by = if layer.off_by == 0 {
            off_by
        } else {
            layer.off_by
        };
    }
    // In Envelope mode every layer plays the pad's envelope, its own ignored (`start_picked`).
    if pad_mode(handle, pad) == MODE_ENVELOPE {
        let e =
            envelope_indices(pad).map(|id| handle.controls.get(id).map_or(0.0, |c| c.value.get()));
        layer.envelope = [
            e[0] / 1000.0,
            e[2] / 1000.0,
            e[3] / 1000.0,
            e[5],
            e[6] / 1000.0,
        ];
        layer.envelope_tensions = [e[1], e[4], e[7]];
        layer.envelope_shaped = layer.envelope_tensions.iter().any(|t| *t != 0.0) as u32;
        layer.envelope_delay_secs = 0.0;
    }
}

/// What a pad's choke group becomes: in SFZ a pad's hit cuts the others of its group, never
/// its own. With exactly two pads that is exact (a group each, each `off_by` the other's);
/// with more, every pad is in the one group and cuts itself too (`None`: nothing to cut).
fn choke_ids(handle: &Arc<InstrumentHandle>, pads: &[usize], pad: usize) -> Option<(u32, u32)> {
    let group = choke_group_of(handle, pad);
    let others: Vec<usize> = pads
        .iter()
        .copied()
        .filter(|p| *p != pad && choke_group_of(handle, *p) == group)
        .collect();
    match (group, others.as_slice()) {
        (0, _) | (_, []) => None,
        (_, [other]) => Some((
            CHOKE_GROUP_BASE + pad as u32,
            CHOKE_GROUP_BASE + *other as u32,
        )),
        _ => Some((u32::from(group), u32::from(group))),
    }
}

/// What an export wrote.
#[derive(Debug, PartialEq)]
pub(crate) struct Exported {
    pub(crate) folder: PathBuf,
    /// Sample files copied.
    pub(crate) samples: usize,
    /// Sources that were not there, written as silence.
    pub(crate) missing: Vec<String>,
    /// What the export did not carry over exactly, one sentence each.
    pub(crate) notes: Vec<String>,
    /// A knob the export leaves out (Glue, Warmth, Transients, Gate mode) is off its default.
    pub(crate) left_out: bool,
}

/// Writes `pads` (each with its pad index, its knobs in `handle` folded in) as
/// `<dir>/<name>/<name>.sfz` and the samples beside it. Refuses a folder that already holds
/// something and leaves nothing behind on a failure.
pub(crate) fn export_kit(
    pads: Vec<(usize, KitPad)>,
    handle: Option<&Arc<InstrumentHandle>>,
    dir: &Path,
    name: &str,
) -> Result<Exported, String> {
    if pads.is_empty() {
        return Err("No pads loaded: nothing to export.".to_string());
    }
    let name = crate::names::safe_file_name(name, "Drum Kit", 100);
    let folder = dir.join(&name);
    if folder.exists() && std::fs::read_dir(&folder).map_or(true, |mut d| d.next().is_some()) {
        return Err(format!(
            "{} already exists and is not empty: pick another name or folder.",
            folder.display()
        ));
    }
    std::fs::create_dir_all(folder.join("samples"))
        .map_err(|e| format!("Could not make {}: {e}.", folder.display()))?;
    let result = write_kit(pads, handle, &folder, &name);
    if result.is_err() {
        // Nothing was in the folder before, so nothing of the user's goes with it.
        let _ = std::fs::remove_dir_all(&folder);
    }
    result
}

fn write_kit(
    mut pads: Vec<(usize, KitPad)>,
    handle: Option<&Arc<InstrumentHandle>>,
    folder: &Path,
    name: &str,
) -> Result<Exported, String> {
    // Source path to its file name in `samples/`, `None` for a source that is not there.
    let mut copies: HashMap<String, Option<String>> = HashMap::new();
    let mut missing = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let indices: Vec<usize> = pads.iter().map(|(p, _)| *p).collect();
    for (index, pad) in pads.iter_mut() {
        let choke = handle.and_then(|h| choke_ids(h, &indices, *index));
        if let Some((group, off_by)) = choke {
            let own = pad
                .layers
                .iter()
                .any(|(_, l)| l.group != 0 || l.off_by != 0);
            let note = if own {
                format!(
                    "Pad {} keeps its own SFZ groups: its choke group was not written.",
                    *index + 1
                )
            } else if group == off_by {
                format!("Choke group {group} holds three or more pads: other players also cut a pad's own tail when it is hit again.")
            } else {
                String::new()
            };
            if !note.is_empty() && !notes.contains(&note) {
                notes.push(note);
            }
        }
        for (path, layer) in &mut pad.layers {
            if let Some(handle) = handle {
                fold_knobs(layer, handle, *index, choke);
            }
            if path.is_empty() {
                continue;
            }
            if !copies.contains_key(path.as_str()) {
                let source = Path::new(path.as_str());
                let copy = if source.is_file() {
                    let file = source.file_name().unwrap_or_default().to_string_lossy();
                    let file = crate::names::unique_name(&file, |n| {
                        copies.values().flatten().any(|c| c == n)
                    });
                    std::fs::copy(source, folder.join("samples").join(&file))
                        .map_err(|e| format!("Could not copy {}: {e}.", source.display()))?;
                    Some(file)
                } else {
                    missing.push(path.clone());
                    None
                };
                copies.insert(path.clone(), copy);
            }
            match &copies[path.as_str()] {
                Some(file) => *path = format!("samples/{file}"),
                None => path.clear(),
            }
        }
    }
    // The folder is fresh and goes whole on an error, so the samples need one sync, not one
    // temp file each.
    for file in copies.values().flatten() {
        std::fs::File::open(folder.join("samples").join(file))
            .and_then(|f| f.sync_all())
            .map_err(|e| format!("Could not write {file}: {e}."))?;
    }
    let kit: Vec<KitPad> = pads.into_iter().map(|(_, pad)| pad).collect();
    let text = sfz::write(&kit_instrument(&kit));
    write_atomic(
        &folder.join(format!("{name}.sfz")),
        text.as_bytes(),
        Durability::Synced,
    )
    .map_err(|e| format!("Could not write {name}.sfz: {e}."))?;
    let left_out = handle.is_some_and(|h| {
        [GLUE_PARAM_ID, WARMTH_PARAM_ID, TRANSIENTS_PARAM_ID]
            .iter()
            .filter_map(|&id| h.controls.get(id))
            .any(|c| c.value.get() != c.default())
            || indices.iter().any(|p| pad_mode(h, *p) == MODE_GATE)
    });
    Ok(Exported {
        folder: folder.to_path_buf(),
        samples: copies.values().flatten().count(),
        missing,
        notes,
        left_out,
    })
}

/// The Status line and problems of an export: "Exported Kit: 24 samples to /x. Not exported: ...".
pub(crate) fn outcome(result: Result<Exported, String>) -> KitOutcome {
    let done = match result {
        Ok(done) => done,
        Err(problem) => return KitOutcome::problem(problem),
    };
    let name = done
        .folder
        .file_name()
        .unwrap_or_default()
        .to_string_lossy();
    let parent = done.folder.parent().unwrap_or(&done.folder).display();
    let samples = |n: usize| format!("{n} sample{}", if n == 1 { "" } else { "s" });
    let mut info = format!("Exported {name}: {} to {parent}.", samples(done.samples));
    if done.left_out {
        info.push_str(" Not exported: Glue, Warmth, Transients, pad modes.");
    }
    let mut outcome = KitOutcome::info(info);
    if !done.missing.is_empty() {
        outcome.problems.push(format!(
            "{} not found, silent in the export: {}.",
            samples(done.missing.len()),
            done.missing.join(", ")
        ));
    }
    outcome.problems.extend(done.notes);
    outcome
}

/// Where the dialog starts: the last export's folder, else home.
pub(crate) fn start_folder() -> PathBuf {
    crate::settings::load_drumkit_export_folder()
        .filter(|d| d.is_dir())
        .unwrap_or_else(home_or_here)
}
