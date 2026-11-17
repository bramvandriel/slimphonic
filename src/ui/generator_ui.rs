//! The editor window of a generator clip: dispatches on the generator's kind to that kind's
//! panel (`schrittmacher_ui`), and holds what every kind's panel shares, the context the
//! window hands it, the edits it returns, the measured window size and the editor's own
//! undo. The panel never mutates the clip: it returns edits, applied after the viewport
//! loop (`SlimphonicApp::apply_generator_edits`), because the clip is borrowed there.

use std::sync::Mutex;

use eframe::egui;

use super::preset_ui::BarSnapshot;
use super::schrittmacher_ui;
use crate::edit_history::UndoStep;
use crate::midi_clip::MidiClip;
use crate::midi_generator::{Generator, GeneratorEdit, GeneratorEntry, GeneratorKind};

/// What the window knows that the panel cannot work out itself.
#[derive(Clone, Copy)]
pub(crate) struct GeneratorPanelCtx<'a> {
    /// The clip's own beat the song is at, through a placement that holds the playhead
    /// (`app_midi::song_to_content_beat`); `None` while stopped or outside every placement.
    pub song_beat: Option<f32>,
    /// The clip audition's cursor, in the clip's own beats. Wins over `song_beat`.
    pub preview_beat: Option<f32>,
    pub meter: crate::time_signature::TimeSignature,
    /// The colour the steps are drawn in: the placing track's.
    pub accent: egui::Color32,
    /// The keyboard layout's root and scale, which spell every note name the way the
    /// piano roll does (`midi_clip::note_name_in_key`).
    pub note_key: Option<crate::midi_clip::NoteKey>,
    pub tempo_bpm: f32,
    /// A song, clip audition or clip play is running: a step click then sounds nothing.
    pub transport_playing: bool,
    /// The tracks a step click sounds on: the clip's MIDI destination, the piano roll's.
    pub audition_tracks: &'a [std::sync::Arc<crate::audio::TrackHandle>],
}

impl GeneratorPanelCtx<'_> {
    /// The beat the step marker follows, if either transport is running.
    pub(crate) fn marker_beat(&self) -> Option<f32> {
        self.preview_beat.or(self.song_beat)
    }
}

/// What one frame of a panel asks for.
#[derive(Default)]
pub(crate) struct PanelOutput {
    pub edits: Vec<GeneratorEdit>,
    /// Ctrl+Z / Ctrl+Y or the toolbar's buttons: the window steps the clip's history.
    pub history_step: Option<UndoStep>,
    /// A message for the status bar (a preset that loaded with warnings).
    pub status: Option<String>,
    /// The clip's name field let go of a new name: renamed as the Clips tab renames.
    pub renamed: Option<String>,
    /// What the panel drew, the union of its widgets: the window is sized from it.
    pub size: egui::Vec2,
}

/// What the window does with a frame of its panel.
#[derive(Default)]
pub(crate) struct WindowOutput {
    pub edits: Vec<GeneratorEdit>,
    /// The generator the editor's own undo or redo yielded, to set without a new history
    /// entry (`SlimphonicApp::set_generator`).
    pub from_history: Option<Generator>,
    pub status: Option<String>,
    pub renamed: Option<String>,
}

/// The panel of `clip`'s generator. Only ever called for a generator clip: the window
/// dispatches on `clip.generator` before it gets here.
pub(crate) fn draw_panel(
    ui: &mut egui::Ui,
    clip: &MidiClip,
    ctx: &GeneratorPanelCtx<'_>,
) -> PanelOutput {
    debug_assert!(
        clip.generator.is_some(),
        "the generator editor was opened on a plain MIDI clip"
    );
    match &clip.generator {
        Some(Generator::Schrittmacher(s)) => schrittmacher_ui::draw_panel(ui, clip, s, ctx),
        None => PanelOutput::default(),
    }
}

/// One frame of the editor window's body: the panel, then the history step it asked for.
pub(crate) fn window_body(
    ui: &mut egui::Ui,
    clip: &mut MidiClip,
    ctx: &GeneratorPanelCtx<'_>,
) -> WindowOutput {
    // Scrolls only if the user makes the window smaller than its measured size.
    let panel = crate::ui::widgets::panel_scroll_area()
        .id_salt(("generator_editor_scroll", clip.id))
        .auto_shrink([false, false])
        .scroll_source(egui::scroll_area::ScrollSource {
            drag: false,
            ..egui::scroll_area::ScrollSource::ALL
        })
        .show(ui, |ui| draw_panel(ui, clip, ctx))
        .inner;
    let current_bar = super::preset_ui::bar_snapshot(ui.ctx());
    let from_history = panel
        .history_step
        .and_then(|step| step_history(clip, step, &current_bar))
        .map(|(generator, bar)| {
            if let Some(bar) = bar {
                super::preset_ui::restore_bar(ui.ctx(), &bar);
            }
            generator
        });
    WindowOutput {
        edits: panel.edits,
        from_history,
        status: panel.status,
        renamed: panel.renamed,
    }
}

/// Steps the clip's generator history; the generator to set, if there was a step to take,
/// and the preset bar's state to put back when the entry was a preset load or Init.
/// `current_bar` is the bar as it stands, kept on the opposite stack for such an entry.
pub(crate) fn step_history(
    clip: &mut MidiClip,
    step: UndoStep,
    current_bar: &BarSnapshot,
) -> Option<(Generator, Option<BarSnapshot>)> {
    let generator = clip.generator.clone()?;
    let history = &mut clip.generator_history;
    let holds_bar = match step {
        UndoStep::Undo => history.peek_undo(),
        UndoStep::Redo => history.peek_redo(),
    }?
    .bar
    .is_some();
    let current = GeneratorEntry {
        generator,
        bar: holds_bar.then(|| current_bar.clone()),
    };
    let entry = match step {
        UndoStep::Undo => history.undo(current),
        UndoStep::Redo => history.redo(current),
    }?;
    Some((entry.generator, entry.bar))
}

/// The window's inner size for a generator clip, at the window's scale. The panel is laid
/// out once in a headless context with the app's fonts (StyleGuide sections 2 and 5) and
/// the result kept per scale: the layout does not depend on a generator's values, every
/// field has a fixed width.
pub(crate) fn measured_window_size(kind: GeneratorKind) -> egui::Vec2 {
    static CACHE: Mutex<Vec<(u32, GeneratorKind, egui::Vec2)>> = Mutex::new(Vec::new());
    let scale = crate::fonts::probe_pixels_per_point();
    let key = scale.to_bits();
    if let Ok(cache) = CACHE.lock() {
        if let Some(found) = cache.iter().find(|e| e.0 == key && e.1 == kind) {
            return found.2;
        }
    }
    let size = measured_window_size_in(crate::fonts::context_at(scale), kind);
    if let Ok(mut cache) = CACHE.lock() {
        cache.push((key, kind, size));
    }
    size
}

/// [`measured_window_size`] in `ctx`: the panel's content plus the window's own central
/// panel margin, and `MEASURED_SIZE_SAFETY_MARGIN` against float slack.
pub(crate) fn measured_window_size_in(ctx: egui::Context, kind: GeneratorKind) -> egui::Vec2 {
    let content = super::panel_probe::probe_frame_in(ctx, |ui| {
        let mut clip = MidiClip::new(0, "probe".to_string());
        clip.generator = Some(kind.init());
        clip.rerender_generator(crate::time_signature::TimeSignature::COMMON);
        let panel_ctx = GeneratorPanelCtx {
            song_beat: None,
            preview_beat: None,
            meter: crate::time_signature::TimeSignature::COMMON,
            accent: ui.visuals().selection.bg_fill,
            note_key: None,
            tempo_bpm: 120.0,
            transport_playing: false,
            audition_tracks: &[],
        };
        draw_panel(ui, &clip, &panel_ctx).size
    });
    content
        + egui::Vec2::splat(
            2.0 * super::effects_ui::CENTRAL_PANEL_MARGIN
                + super::panel_probe::MEASURED_SIZE_SAFETY_MARGIN,
        )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[cfg(debug_assertions)]
    #[should_panic(expected = "plain MIDI clip")]
    fn the_generator_panel_refuses_a_plain_clip() {
        let clip = MidiClip::new(1, "Plain".to_string());
        let ctx = GeneratorPanelCtx {
            song_beat: None,
            preview_beat: None,
            meter: crate::time_signature::TimeSignature::COMMON,
            accent: egui::Color32::WHITE,
            note_key: None,
            tempo_bpm: 120.0,
            transport_playing: false,
            audition_tracks: &[],
        };
        let egui_ctx = egui::Context::default();
        let _ = crate::headless_frame::run_frame(&egui_ctx, Default::default(), |ui| {
            egui::CentralPanel::default().show_inside(ui, |ui| {
                draw_panel(ui, &clip, &ctx);
            });
        });
    }

    #[test]
    fn the_preview_beat_wins_over_the_songs() {
        let ctx = GeneratorPanelCtx {
            song_beat: Some(3.0),
            preview_beat: Some(1.0),
            meter: crate::time_signature::TimeSignature::COMMON,
            accent: egui::Color32::WHITE,
            note_key: None,
            tempo_bpm: 120.0,
            transport_playing: false,
            audition_tracks: &[],
        };
        assert_eq!(ctx.marker_beat(), Some(1.0));
        let song_only = GeneratorPanelCtx {
            preview_beat: None,
            ..ctx
        };
        assert_eq!(song_only.marker_beat(), Some(3.0));
    }
}
