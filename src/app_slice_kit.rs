//! Send to Drum Kit (plan 4.7), app side: the Sampler's slices written as files on a worker
//! (`slice_export.rs`), then, in one undo step, a new Instrument track right under the
//! Sampler's with a Drum Kit holding one pad per slice and the slice clip on the pads' keys.

use std::path::{Path, PathBuf};

use clap_abi::CLAP_DRUMKIT_MAX_PADS;

use crate::app_midi::{slice_clip_notes, SliceClipSource};
use crate::one_shot::{JobPoll, OneShot};
use crate::slice_export::{SliceExport, SliceFiles, SliceSpan};
use crate::track_hierarchy::DropSlot;
use crate::ui::drumkit_ui;
use crate::{SlimphonicApp, Track};

/// The most pads a Drum Kit holds; slices past them are left out.
const KIT_PADS: usize = CLAP_DRUMKIT_MAX_PADS as usize;

/// What the Sampler's "Send to Drum Kit" hands the app: the sample, its edits and the active
/// slices shown, as Create MIDI clip reads them, plus each one's span: where it starts playing and
/// its number.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct KitSend {
    pub source: PathBuf,
    pub edits: sample_asset::SampleEdits,
    pub clip: SliceClipSource,
    /// One per `clip.slices` entry, in its order: the start moved back to a zero crossing as
    /// the Sampler plays it, and the number in slice order the waveform and the note names show.
    pub spans: Vec<SliceSpan>,
}

/// A send whose files are being written, kept on the Sampler's track (`TrackView::kit_send`).
pub(crate) struct PendingKitSend {
    send: KitSend,
    job: OneShot<Result<SliceFiles, String>>,
}

impl SlimphonicApp {
    /// "Send to Drum Kit" from track `sampler_id`'s Sampler: writes the slice files on a worker
    /// (`poll_kit_sends` lands them). Ignored while that Sampler's last send is still writing.
    pub(crate) fn send_slices_to_drum_kit(&mut self, sampler_id: u64, send: KitSend) {
        let Some(track) = self.tracks.iter().find(|t| t.id == sampler_id) else {
            return;
        };
        if track.view.kit_send.is_some() {
            return;
        }
        let samples = match self.writable_song_dir() {
            Ok(dir) => crate::project::samples_dir(&dir),
            Err(refusal) => {
                self.status.warn(refusal);
                return;
            }
        };
        let count = send.spans.len();
        if count == 0 {
            self.status.warn("Send to Drum Kit: no active slices");
            return;
        }
        let export = SliceExport {
            source: send.source.clone(),
            edits: send.edits,
            slices: send.spans.clone(),
            // Where a bake writes: an unsaved project's hidden folder, copied in on save.
            samples,
        };
        let job = OneShot::spawn("slice-export", move || {
            crate::slice_export::export_slices(&export)
        });
        match job {
            Ok(job) => {
                if let Some(track) = self.tracks.iter_mut().find(|t| t.id == sampler_id) {
                    track.view.kit_send = Some(PendingKitSend { send, job });
                }
                self.status
                    .info(format!("Sending {count} slices to a Drum Kit..."));
            }
            Err(e) => self.status.error(format!("Send to Drum Kit failed: {e}")),
        }
    }

    /// Lands every finished send: its Drum Kit track, or the Status bar's error and no track.
    pub(crate) fn poll_kit_sends(&mut self) {
        let mut landed = Vec::new();
        for track in &mut self.tracks {
            let Some(pending) = &track.view.kit_send else {
                continue;
            };
            let result = match pending.job.poll() {
                JobPoll::Pending => continue,
                JobPoll::Done(result) => result,
                JobPoll::Lost => Err(crate::one_shot::JOB_PANICKED.to_string()),
            };
            let pending = track.view.kit_send.take().expect("checked above");
            landed.push((track.id, pending.send, result));
        }
        for (sampler_id, send, result) in landed {
            match result {
                Ok(files) => self.make_slice_kit(sampler_id, &send, &files),
                Err(e) => self.status.error(format!("Send to Drum Kit failed: {e}")),
            }
        }
    }

    /// The new Drum Kit track for `files`, one undo step: right under the Sampler's track,
    /// named "<sample stem> kit", opening the kit written beside the slice files
    /// (`write_slice_kit`), and the slice clip on the pads' keys at the bar under the playhead,
    /// selected. The Sampler and its window are left alone.
    fn make_slice_kit(&mut self, sampler_id: u64, send: &KitSend, files: &SliceFiles) {
        if !self.tracks.iter().any(|t| t.id == sampler_id) {
            self.status
                .warn("Send to Drum Kit: the Sampler's track is gone; its slice files stay");
            return;
        }
        if files.files.is_empty() {
            self.status
                .warn("Send to Drum Kit: no slice is long enough to hold a sound");
            return;
        }
        let stem = send.source.file_stem().map_or_else(
            || "Sampler".to_string(),
            |s| s.to_string_lossy().into_owned(),
        );
        let source = crate::plugin_source::PluginSource::clap(
            &crate::plugin_library::bundled_clap("slimphonic_drumkit", "drumkit.clap"),
            crate::BUNDLED_DRUMKIT_ID,
        );
        let (sfz, slices) = match write_slice_kit(&stem, send, files) {
            Ok(written) => written,
            Err(e) => {
                self.status.error(format!("Send to Drum Kit failed: {e}"));
                return;
            }
        };
        let mut problems = Vec::new();
        let made = self.as_one_undo_step(|app| {
            let (idx, loaded) = app.add_plugin_track(&source, "Drum Kit");
            let id = app.tracks[idx].id;
            app.tracks[idx].name = app.unique_name_excluding(&format!("{stem} kit"), Some(idx));
            if !loaded {
                return None;
            }
            app.drop_tracks(id, slot_under(&app.tracks, sampler_id));
            let idx = app.tracks.iter().position(|t| t.id == id)?;
            let kit = app.tracks[idx].track.clone();
            let outcome = drumkit_ui::import_kit_outcome(&kit, &sfz).unwrap_or_else(|e| e);
            problems = outcome.problems;
            let kit_clip = SliceClipSource {
                slices,
                ..send.clip.clone()
            };
            let (notes, _) = slice_clip_notes(&kit_clip);
            let pads = kit_clip.slices.len();
            if !notes.is_empty() {
                let anchor = app.floor_to_bar(app.playhead_beats.max(0.0));
                let name = format!("{stem} slices");
                let pass = kit_clip.region_beats();
                if let Some(instance) = app.place_new_midi_clip(idx, name, notes, anchor, pass) {
                    app.clip_selection
                        .single(crate::app_clips::SelectedClipInstance::on_track(
                            id,
                            crate::ClipKind::Midi,
                            instance,
                        ));
                }
            }
            Some((app.tracks[idx].name.clone(), pads))
        });
        match made {
            Some((name, pads)) => {
                let mut line = format!("Sent {pads} slices to {name}.");
                let beyond = pads.saturating_sub(drumkit_ui::PAD_COUNT);
                if beyond > 0 {
                    line += &format!(
                        " {}",
                        drumkit_ui::not_shown_sentence(drumkit_ui::PAD_COUNT, beyond)
                    );
                }
                let over = files.files.len().saturating_sub(KIT_PADS);
                if over > 0 {
                    line +=
                        &format!(" {over} slices were left out: a Drum Kit has {KIT_PADS} pads.");
                }
                if files.skipped > 0 {
                    line += &format!(
                        " {} slices too short to hold a sound were left out.",
                        files.skipped
                    );
                }
                for problem in &problems {
                    line += &format!(" {problem}");
                }
                if over > 0 || files.skipped > 0 || !problems.is_empty() {
                    self.status.warn(line);
                } else {
                    self.status.info(line);
                }
            }
            None => self
                .status
                .error("Send to Drum Kit failed: the Drum Kit did not load"),
        }
    }
}

/// The kit of `files` as one `.sfz` beside them: a region per slice with its gain, pitch and
/// name, in slice order on keys from 36 (lower only when they would pass key 127, so the pads
/// keep that order). Returns the file and the slices on their keys.
fn write_slice_kit(
    stem: &str,
    send: &KitSend,
    files: &SliceFiles,
) -> std::io::Result<(PathBuf, Vec<sample_asset::Slice>)> {
    let count = files.files.len().min(KIT_PADS);
    let first = usize::from(drumkit_ui::FIRST_PAD_NOTE).min(KIT_PADS - count);
    let mut slices = Vec::new();
    let mut regions = Vec::new();
    for (pad, file) in files.files.iter().take(count).enumerate() {
        let slice = send.clip.slices[file.index];
        // At most 127: `KIT_PADS` is the number of keys.
        let key = (first + pad) as u8;
        let number = send.spans[file.index].number;
        let name = file.path.file_name().unwrap_or_default();
        regions.push(sfz::SfzRegion {
            sample: name.to_string_lossy().into_owned(),
            lokey: Some(key.into()),
            hikey: Some(key.into()),
            pitch_keycenter: Some(key.into()),
            volume_db: slice.gain_db,
            tune: slice.pitch * 100.0,
            // Linear, as a single file on a pad.
            amp_velcurve: vec![(0, 0.0), (127, 1.0)],
            group_label: Some(format!("Slice {number:02}")),
            ..sfz::SfzRegion::default()
        });
        slices.push(sample_asset::Slice {
            key: Some(key),
            ..slice
        });
    }
    let samples = files.files[0].path.parent().unwrap_or(Path::new("."));
    let kit = sfz::SfzInstrument {
        regions,
        ..sfz::SfzInstrument::default()
    };
    let path = crate::slice_export::store_slice_kit(samples, stem, &sfz::write(&kit))?;
    Ok((path, slices))
}

/// Where a track goes to sit right under track `id` and everything nested in it, beside it in
/// its parent.
fn slot_under(tracks: &[Track], id: u64) -> DropSlot {
    // A parent the song lacks leaves the track at the top level.
    let parent_of = |t: &Track| crate::track_hierarchy::parent_in(tracks, t).map(|p| p.id);
    let parent = tracks.iter().find(|t| t.id == id).and_then(parent_of);
    let nested = crate::track_hierarchy::subtree(tracks, id);
    let next = (tracks.iter())
        .skip_while(|t| t.id != id)
        .find(|t| !nested.contains(&t.id));
    match (next.filter(|t| parent_of(t) == parent), parent) {
        (Some(next), _) => DropSlot::At {
            parent,
            before: Some(next.id),
        },
        (None, Some(parent)) => DropSlot::Into(parent),
        (None, None) => DropSlot::END,
    }
}

#[cfg(test)]
mod tests;
