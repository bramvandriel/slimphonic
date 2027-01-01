//! "Export kit...": the running kit written as `<name>/<name>.sfz` plus its samples in
//! `<name>/samples/`, with the pad knobs folded into the regions so another SFZ player (or this
//! one, importing it) sounds as the kit does. The writing touches no UI: it takes pads and a
//! destination, so the rules are tested without a window.

use super::*;
use crate::platform::fs::{write_atomic, Durability};
use sfz::{LoopMode, ModTarget, SfzInstrument, SfzRegion, Trigger};
use std::collections::HashMap;
use std::f32::consts::FRAC_PI_2;

/// The Mode value of Run, the one an imported kit starts in.
const MODE_RUN: usize = 0;
/// Group numbers a two-pad choke group writes, one per pad (`BASE + pad`): far above the
/// numbers a kit writes by hand.
const CHOKE_GROUP_BASE: u32 = 1000;

/// A pad that sounds, as the export needs it.
#[derive(Clone, Debug)]
pub(super) struct ExportPad {
    pub(super) index: usize,
    pub(super) key: u8,
    pub(super) source: DrumSource,
    pub(super) name: String,
}

/// The running kit's `.sfz` ("" without one) and its pads that sound.
pub(super) fn export_pads(track: &Arc<crate::audio::TrackHandle>) -> (PathBuf, Vec<ExportPad>) {
    let names = track.note_names_cached();
    track
        .with_clap_main_thread(|main| {
            let pads = (0..CLAP_DRUMKIT_MAX_PADS).filter_map(|pad| {
                let at = main.drum_pad(pad);
                let key = at.key.filter(|_| at.source != DrumSource::Empty)?;
                let name = names.iter().find(|e| e.key == i16::from(key));
                Some(ExportPad {
                    index: pad as usize,
                    key,
                    source: at.source,
                    name: name.map(|e| e.name.clone()).unwrap_or_default(),
                })
            });
            let pads = pads.collect();
            let sfz = main.soundfont_info().map(|i| i.path.clone());
            (sfz.unwrap_or_default(), pads)
        })
        .unwrap_or_default()
}

/// A region's pan (-100..=100) under a pad's balance: the pan and the gain in dB that place it
/// the same. The engine pans at constant power, the pad's balance comes on top.
pub(super) fn balanced(pan: f32, knob: f32) -> (f32, f32) {
    let at = ((pan / 100.0 + 1.0) * 0.5).clamp(0.0, 1.0) * FRAC_PI_2;
    let (left, right) = note_expression::balance_gains(knob);
    let (left, right) = (at.cos() * left, at.sin() * right);
    let gain = left.hypot(right);
    if gain <= 1e-6 {
        return (pan, SILENT_DB);
    }
    let pan = (right.atan2(left) / FRAC_PI_2 * 2.0 - 1.0) * 100.0;
    (pan, decibel::gain_to_db(gain))
}

/// The gain that is silence for a region.
const SILENT_DB: f32 = -96.0;

/// An SFZ envelope shape as the envelope crate's tension, backwards: ARIA bends a stage by
/// `x^(1 + s)`, the crate by `2^(3 |tension|)`.
fn shape_for_tension(tension: f32) -> f32 {
    ((3.0 * tension.abs()).exp2() - 1.0) * tension.signum()
}

/// Folds pad `pad`'s knobs into `region` the way the plugin's part does. `choke` is the
/// `(group, off_by)` its choke group becomes.
fn fold_knobs(
    region: &mut SfzRegion,
    handle: &Arc<InstrumentHandle>,
    pad: usize,
    choke: Option<(u32, u32)>,
) {
    let knob = |slot| pad_control(handle, pad, slot).map_or(0.0, |c| c.value.get());
    region.volume_db += knob(SLOT_VOLUME_DB);
    region.tune += knob(SLOT_TUNE).round() * 100.0;
    if knob(SLOT_PAN) != 0.0 {
        // A narrowed stereo sound is balanced by `position`, which scales what comes out;
        // `pan` scales what goes into the width mix.
        let stereo = region.width != 100.0
            && audio_decode::AudioFileDecoder::open(Path::new(&region.sample))
                .is_ok_and(|sound| sound.channels() == Some(2));
        let at = match stereo {
            true => &mut region.position,
            false => &mut region.pan,
        };
        let (moved, db) = balanced(*at, knob(SLOT_PAN));
        *at = moved;
        region.volume_db += db;
    }
    if let Some((group, off_by)) = choke {
        region.group = if region.group == 0 {
            group
        } else {
            region.group
        };
        region.off_by = if region.off_by == 0 {
            off_by
        } else {
            region.off_by
        };
    }
    let mode = pad_mode(handle, pad);
    // Run plays each region once to its end.
    if mode == MODE_RUN {
        region.loop_mode = Some(LoopMode::OneShot);
    }
    // In Envelope mode every region plays the pad's envelope, its own ignored, and is
    // released by the note's end.
    if mode != MODE_ENVELOPE {
        return;
    }
    let e = envelope_indices(pad).map(|id| handle.controls.get(id).map_or(0.0, |c| c.value.get()));
    let [attack, attack_tension, hold, decay, decay_tension, sustain, release, release_tension] = e;
    let decay = resampling::stage_secs_to_sfz_decay(decay / 1000.0, sustain, decay_tension);
    region.ampeg = [
        0.0,
        attack / 1000.0,
        hold / 1000.0,
        decay,
        sustain * 100.0,
        release / 1000.0,
    ]
    .map(Some);
    let tensions = [attack_tension, decay_tension, release_tension];
    region.ampeg_shape = match tensions.iter().any(|t| *t != 0.0) {
        true => tensions.map(|t| Some(shape_for_tension(t))),
        false => [None; 3],
    };
    region.ampeg_vel2 = Default::default();
    region.ampeg_dynamic = false;
    region
        .mods
        .retain(|m| !matches!(m.target, ModTarget::Ampeg(_)));
    let one_shot = match region.loop_mode {
        Some(LoopMode::OneShot) => true,
        None => matches!(region.trigger, Trigger::Release | Trigger::ReleaseKey),
        _ => false,
    };
    if one_shot {
        region.loop_mode = Some(LoopMode::NoLoop);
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

/// A single file as the region the plugin plays it by: at its own pitch on its key, the gain
/// in step with the velocity, the whole file once, deaf to the pedals.
fn file_region(path: &str, key: u8) -> SfzRegion {
    SfzRegion {
        pitch_keytrack: 0.0,
        bend_up: 0.0,
        bend_down: 0.0,
        loop_mode: Some(LoopMode::NoLoop),
        sustain_sw: false,
        sostenuto_sw: false,
        ..SfzRegion::on_key(path.to_string(), key)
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
    /// A knob the export leaves out (Glue, Warmth, Transients, a pad's mode) is off its default.
    pub(crate) left_out: bool,
}

/// The kit's regions: the `.sfz` read again and cut down to the pads that play it, then the
/// single files, each region's `sample` the file it plays. With the region, its pad's index.
fn kit_regions(
    sfz: &Path,
    pads: &[ExportPad],
) -> Result<(SfzInstrument, Vec<(usize, SfzRegion)>), String> {
    let keys: Vec<u8> = (pads.iter())
        .filter(|p| p.source == DrumSource::Kit)
        .map(|p| p.key)
        .collect();
    let mut instrument = SfzInstrument::default();
    let mut found = Default::default();
    if !keys.is_empty() {
        let needs = sfz::needs(sfz, None, audio_decode::AUDIO_EXTENSIONS)
            .map_err(|e| format!("Couldn't read {}: {e}", sfz.display()))?;
        (instrument, found) = (needs.instrument, needs.files);
        sfz::keep_kit_keys(&mut instrument, &keys);
    }
    let of_key = |key: Option<i32>| {
        pads.iter()
            .find(|p| p.source == DrumSource::Kit && key == Some(i32::from(p.key)))
    };
    let mut regions: Vec<(usize, SfzRegion)> = std::mem::take(&mut instrument.regions)
        .into_iter()
        .filter_map(|mut region| {
            let pad = of_key(region.lokey)?;
            if !region.sample.is_empty() && !region.sample.starts_with('*') {
                let beside = || sfz.with_file_name(&region.sample);
                let file = found.get(&region.sample).cloned().unwrap_or_else(beside);
                region.sample = file.display().to_string();
            }
            Some((pad.index, region))
        })
        .collect();
    for pad in pads {
        if let DrumSource::File(path) = &pad.source {
            regions.push((pad.index, file_region(path, pad.key)));
        }
    }
    for (index, region) in &mut regions {
        let name = pads.iter().find(|p| p.index == *index).map(|p| &p.name);
        if let Some(name) = name.filter(|n| !n.is_empty()) {
            region.group_label = Some(name.clone());
        }
    }
    Ok((instrument, regions))
}

/// Writes the kit of `sfz` and `pads` (their knobs in `handle` folded in) as
/// `<dir>/<name>/<name>.sfz` and the samples beside it. Refuses a folder that already holds
/// something and leaves nothing behind on a failure.
pub(super) fn export_kit(
    sfz: &Path,
    pads: &[ExportPad],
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
    let kit = kit_regions(sfz, pads)?;
    std::fs::create_dir_all(folder.join("samples"))
        .map_err(|e| format!("Could not make {}: {e}.", folder.display()))?;
    let result = write_kit(kit, pads, handle, &folder, &name);
    if result.is_err() {
        // Nothing was in the folder before, so nothing of the user's goes with it.
        let _ = std::fs::remove_dir_all(&folder);
    }
    result
}

fn write_kit(
    (mut instrument, mut regions): (SfzInstrument, Vec<(usize, SfzRegion)>),
    pads: &[ExportPad],
    handle: Option<&Arc<InstrumentHandle>>,
    folder: &Path,
    name: &str,
) -> Result<Exported, String> {
    // Source path to its file name in `samples/`, `None` for a source that is not there.
    let mut copies: HashMap<String, Option<String>> = HashMap::new();
    let mut missing = Vec::new();
    let mut notes: Vec<String> = Vec::new();
    let indices: Vec<usize> = pads.iter().map(|p| p.index).collect();
    for index in &indices {
        let choke = handle.and_then(|h| choke_ids(h, &indices, *index));
        let Some((group, off_by)) = choke else {
            continue;
        };
        let own = regions
            .iter()
            .any(|(at, r)| at == index && (r.group != 0 || r.off_by != 0));
        let note = if own {
            format!(
                "Pad {} keeps its own SFZ groups: its choke group was not written.",
                *index + 1
            )
        } else if group == off_by {
            format!("Choke group {group} holds three or more pads: other players also cut a pad's own tail when it is hit again.")
        } else {
            continue;
        };
        if !notes.contains(&note) {
            notes.push(note);
        }
    }
    for (index, region) in &mut regions {
        if let Some(handle) = handle {
            fold_knobs(region, handle, *index, choke_ids(handle, &indices, *index));
        }
        if region.sample.is_empty() || region.sample.starts_with('*') {
            continue;
        }
        if !copies.contains_key(&region.sample) {
            let source = Path::new(&region.sample);
            let copy = if source.is_file() {
                let file = source.file_name().unwrap_or_default().to_string_lossy();
                let file =
                    crate::names::unique_name(&file, |n| copies.values().flatten().any(|c| c == n));
                std::fs::copy(source, folder.join("samples").join(&file))
                    .map_err(|e| format!("Could not copy {}: {e}.", source.display()))?;
                Some(file)
            } else {
                missing.push(region.sample.clone());
                None
            };
            copies.insert(region.sample.clone(), copy);
        }
        region.sample = match &copies[&region.sample] {
            Some(file) => format!("samples/{file}"),
            None => "*silence".to_string(),
        };
    }
    // The folder is fresh and goes whole on an error, so the samples need one sync, not one
    // temp file each.
    for file in copies.values().flatten() {
        crate::platform::fs::sync_file(&folder.join("samples").join(file))
            .map_err(|e| format!("Could not write {file}: {e}."))?;
    }
    instrument.regions = regions.into_iter().map(|(_, region)| region).collect();
    let text = sfz::write(&instrument);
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
            || indices.iter().any(|p| pad_mode(h, *p) != MODE_RUN)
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
