//! A step click sounding its note while the transport is stopped, for every step-sequencer
//! panel: the note goes to the panel's tracks, and the panel's next frames end it when its
//! length is up (`release_due_auditions`).

use std::sync::Arc;

use eframe::egui;

use crate::audio::TrackHandle;
use crate::live_events::{LiveEvent, LiveSource};
use crate::midi_clip::NoteExpressionKind;
use crate::midi_generator::steps::PAN_STEPS;

/// The shortest and longest a click sounds, whatever the step's length and the tempo.
const AUDITION_SECONDS: std::ops::RangeInclusive<f64> = 0.05..=2.0;

/// One step as it would play: the note, its velocity, the step's pitch (semitones, sent as
/// Tuning) and pan (`-PAN_STEPS..=PAN_STEPS`), and how long it lasts in beats.
pub(crate) struct StepHit {
    pub note: u8,
    pub velocity: u8,
    pub tuning: i8,
    pub pan: i8,
    pub beats: f64,
}

fn pending_id(salt: impl std::hash::Hash) -> egui::Id {
    egui::Id::new(("step_auditions", salt))
}

/// Sounds `hit` on every one of `tracks`, replacing the same note still sounding.
pub(crate) fn audition_step(
    ctx: &egui::Context,
    tracks: &[Arc<TrackHandle>],
    salt: impl std::hash::Hash,
    hit: &StepHit,
    tempo_bpm: f32,
) {
    for track in tracks {
        track.note_off(hit.note);
        track.note_on(hit.note, hit.velocity);
        if hit.tuning != 0 {
            track.push_live(
                LiveEvent::note_expression(
                    hit.note,
                    0,
                    NoteExpressionKind::Tuning,
                    f32::from(hit.tuning),
                ),
                LiveSource::NONE,
            );
        }
        if hit.pan != 0 {
            track.push_live(
                LiveEvent::note_expression(
                    hit.note,
                    0,
                    NoteExpressionKind::Pan,
                    f32::from(hit.pan) / f32::from(PAN_STEPS),
                ),
                LiveSource::NONE,
            );
        }
    }
    let seconds = crate::time::seconds_at_beat(hit.beats, f64::from(tempo_bpm.max(1.0)))
        .clamp(*AUDITION_SECONDS.start(), *AUDITION_SECONDS.end());
    let due = ctx.input(|inp| inp.time) + seconds;
    let id = pending_id(salt);
    let mut pending: Vec<(u8, f64)> = ctx.data(|d| d.get_temp(id)).unwrap_or_default();
    pending.retain(|(n, _)| *n != hit.note);
    pending.push((hit.note, due));
    ctx.data_mut(|d| d.insert_temp(id, pending));
    ctx.request_repaint_after(std::time::Duration::from_secs_f64(seconds));
}

/// Ends each audition whose time is up, and asks for a frame at the next one.
pub(crate) fn release_due_auditions(
    ctx: &egui::Context,
    tracks: &[Arc<TrackHandle>],
    salt: impl std::hash::Hash,
) {
    let id = pending_id(salt);
    let Some(mut pending) = ctx.data(|d| d.get_temp::<Vec<(u8, f64)>>(id)) else {
        return;
    };
    let now = ctx.input(|inp| inp.time);
    pending.retain(|&(note, due)| {
        if due <= now {
            tracks.iter().for_each(|t| t.note_off(note));
            false
        } else {
            true
        }
    });
    if let Some(next) = pending.iter().map(|&(_, due)| due).reduce(f64::min) {
        ctx.request_repaint_after(std::time::Duration::from_secs_f64((next - now).max(0.0)));
    }
    ctx.data_mut(|d| d.insert_temp(id, pending));
}
