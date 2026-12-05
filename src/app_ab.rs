//! The A/B switch's session side: which Reference track is listened to instead of the song, and
//! the one writer of that choice. Runtime only: never saved, never an undo step. The engine
//! crossfades and ignores the value while rendering (`AudioEngine::set_ab_source`).

use crate::{SlimphonicApp, TrackKind};
use eframe::egui;

/// The listened Reference and the one the key goes to; `Default` is the song, nothing chosen.
#[derive(Default)]
pub(crate) struct AbState {
    /// The Reference heard instead of the song. Lights its A/B button.
    pub(crate) listened: Option<u64>,
    /// The Reference most recently selected or listened to: where the key goes.
    last: Option<u64>,
    /// The Reference the selection held last frame, so a click on a row counts once.
    selected_seen: Option<u64>,
}

impl AbState {
    /// The Reference most recently selected or listened to.
    pub(crate) fn last(&self) -> Option<u64> {
        self.last
    }
}

impl SlimphonicApp {
    /// A project was opened or started: the song plays, and no Reference counts as chosen yet.
    pub(crate) fn reset_ab(&mut self) {
        self.set_ab(None);
        self.tracks_view.ab = AbState::default();
    }

    fn is_reference(&self, id: u64) -> bool {
        self.tracks
            .iter()
            .any(|t| t.id == id && t.kind == TrackKind::Reference)
    }

    /// The one writer: the song (`None`) or a Reference (anything else leaves the song), also
    /// posted to the engine.
    pub(crate) fn set_ab(&mut self, source: Option<u64>) {
        let source = source.filter(|id| self.is_reference(*id));
        self.tracks_view.ab.listened = source;
        if source.is_some() {
            self.tracks_view.ab.last = source;
        }
        if let Some(audio) = &self.audio {
            audio.set_ab_source(source);
        }
    }

    /// A Reference row's A/B button: that Reference, or the song when it is the lit one.
    pub(crate) fn toggle_ab_of(&mut self, id: u64) {
        let on = self.tracks_view.ab.listened == Some(id);
        self.set_ab(if on { None } else { Some(id) });
    }

    /// The key: the song when a Reference plays, else the last selected Reference, which
    /// is the only one when the song has just one.
    fn toggle_ab_from_key(&mut self) {
        let mut references = self
            .tracks
            .iter()
            .filter(|t| t.kind == TrackKind::Reference);
        let only = references
            .next()
            .map(|t| t.id)
            .filter(|_| references.next().is_none());
        let target = self.tracks_view.ab.last.or(only);
        if self.tracks_view.ab.listened.is_some() {
            self.set_ab(None);
        } else if let Some(id) = target {
            self.set_ab(Some(id));
        }
    }

    /// Backquote, read by its physical key like the computer keyboard's notes. The caller
    /// holds the usual guards (no text field, no modal dialog).
    pub(crate) fn handle_ab_key(&mut self, ctx: &egui::Context) {
        let pressed = ctx.input(|i| {
            i.events.iter().any(|e| {
                matches!(e, egui::Event::Key {
                    physical_key: Some(egui::Key::Backtick),
                    pressed: true,
                    repeat: false,
                    modifiers,
                    ..
                } if !modifiers.command && !modifiers.alt)
            })
        });
        if pressed {
            self.toggle_ab_from_key();
        }
    }

    /// After any change to `tracks` (a delete, an undo, a restore, a collaborator's edit): a
    /// listened or remembered track that is no Reference any more is dropped, the song
    /// returns, and a newly selected Reference becomes the key's target.
    pub(crate) fn settle_ab(&mut self) {
        let ab = &self.tracks_view.ab;
        if ab.listened.is_some_and(|id| !self.is_reference(id)) {
            self.set_ab(None);
        }
        if self
            .tracks_view
            .ab
            .last
            .is_some_and(|id| !self.is_reference(id))
        {
            self.tracks_view.ab.last = None;
        }
        let selected = self
            .selection
            .track_ids()
            .iter()
            .rev()
            .copied()
            .find(|id| self.is_reference(*id));
        if selected != self.tracks_view.ab.selected_seen {
            self.tracks_view.ab.selected_seen = selected;
            if selected.is_some() {
                self.tracks_view.ab.last = selected;
            }
        }
    }

    /// Once per frame: each Reference has the loudness meter Master's chart draws its curve
    /// from, at the stream's rate, and no other track has one (`TrackHandle::sync_level_meter`
    /// frees a stale one here, never on the audio thread).
    pub(crate) fn settle_reference_meters(&self) {
        let Some(rate) = self.audio.as_ref().map(|a| a.sample_rate) else {
            return;
        };
        for t in &self.tracks {
            t.track.sync_level_meter(t.kind.is_outside_mix(), rate);
        }
    }
}
