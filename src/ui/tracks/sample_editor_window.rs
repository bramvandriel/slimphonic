//! The Sample editor window: one placed sample clip's whole source as it sounds, the part the
//! clip plays lit. A read-only view in (`sample_editor_view`), an action out
//! (`draw_sample_editor`), applied by `apply_sample_editor_action`.

use super::fade_handles::{lane_cursor, shifted_gain_db, FadeDrag, FadeHandles, HandlePlace};
use super::*;
use crate::app_routing::plural;
use crate::clip_mix::{ratio_q, ClipEdits, ClipFade, ClipStretch, ResolvedClip, FALLBACK_RATE};
use crate::decoded_audio::KeptOnsets;
use crate::edit_history::{GestureEdge, UndoStep};
use crate::tempo_map::TempoMap;
use crate::ui::widgets::{
    button_pill, l_knob_column_width, label_knob_row_of, label_knob_row_width, normalize_pill,
    pill_width_for, remove_dc_pill, sample_edit_pill_width, swap_stereo_pill, undo_redo_keys,
    waveform_playhead_ui, widget_state_scope, widget_state_scope_why, DisplaySound, IntKnob,
    KnobFormat, KnobSize, MarkerBand, NoteStrip, SampleDisplay, ValueKnob, WaveView, WidgetState,
    HANDLE_RADIUS_NEAR, NOTE_STRIP_HEIGHT, PILL_HEIGHT, WAVEFORM_SCROLLBAR_HEIGHT,
};
use crate::ui::window_placement::{modal_dialog_showing, WindowPlacements};
use sample_asset::{NormalizeMode, SampleEdits, SLICE_GAIN_DB_RANGE};

/// The Step knob's reach in semitones; Fine's is one semitone.
const STEP_REACH: i32 = 24;

/// The level at the waveform's edge, linear (+6 dB): a clip's gain does not clip, so what it
/// lifts past full scale is drawn.
const HEADROOM: f32 = 2.0;

/// A kept onset's tick as a share of the plot's height: the Slicer's strongest.
const ONSET_TICK: f32 = 0.25;

const WINDOW_SIZE: egui::Vec2 = egui::vec2(800.0, 297.0);
/// Wide enough for the three groups of controls.
pub(super) const MIN_WINDOW_SIZE: egui::Vec2 = egui::vec2(520.0, 197.0);

/// The open Sample editor: its clip, by instance id, and the window's own state. Here and not on
/// the clip, whose copies and undo steps would carry it along.
pub(crate) struct SampleEditor {
    pub(crate) instance: u64,
    /// The sample's file was not there when the window opened.
    missing: bool,
    pub(super) display: SampleDisplay,
    /// The length `display`'s zoom was last set for.
    total_secs: f32,
    /// Where the Step and Fine knobs were last put (`tune_knobs`).
    tune: (i32, i32),
    /// What the last press on the picture grabbed.
    fade: Option<FadeDrag>,
}

/// What the window shows this frame. Its time is seconds of the source as the clip plays it
/// (stretched, reversed), from the source's start.
pub(super) struct SampleEditorView<'a> {
    sample: &'a SampleLibraryClip,
    pub(super) total_secs: f32,
    /// The clip's audible part and its fades, a second as a beat; `None` when nothing of it sounds.
    pub(super) clip: Option<ResolvedClip>,
    pub(super) playhead_secs: Option<f64>,
    pub(super) readout: String,
    /// The clip's prepared sound, once there is one.
    frames: Option<ClipFrames<'a>>,
    rate: f32,
    /// Seconds of the unstretched file in a second of the window.
    pub(super) file_secs_per_sec: f32,
    /// The length the file is mirrored in, when the clip plays it reversed.
    pub(super) mirrored_in: Option<f32>,
    /// The clip's own, what the four pills show.
    pub(super) edits: SampleEdits,
    clip_edits: ClipEdits,
    /// The clip's stored fades, in then out.
    fades: [ClipFade; 2],
    to_tempo: bool,
    /// `ClipEdits::onsets_matter`.
    onsets_matter: bool,
    /// Where the kept attacks sound, not mirrored, once the full render is there and while Keep
    /// onsets does something.
    onsets: Option<&'a KeptOnsets>,
    gain_db: f32,
    /// What the picture is drawn with: the clip's gain and Normalize's, linear.
    gain: f32,
    fade_color: egui::Color32,
    /// The notes and chords as they sound, tuned.
    pub(super) note_strip: NoteStrip,
    /// The song's tempo where the clip starts and its meter, for the grid.
    grid: (TempoMap, TimeSignature),
    start_beat: f32,
}

/// What the user did in the window this frame.
pub(super) enum SampleEditorAction {
    /// The window's own close button.
    Close,
    /// Space: stop the song, or play it from this clip's start beat.
    PlayStop(f32),
    /// An undo key: the song's own step, as in the main window.
    Step(UndoStep),
    /// The Gain knob, in dB.
    Gain(f32, GestureEdge),
    /// A drag of a fade's handle: both fades, in then out, and the Status bar's text.
    Fades([ClipFade; 2], GestureEdge, Option<String>),
    /// A right-click on a fade's handle.
    ResetFade(FadeEdit),
    Reverse,
    /// Any other control: the clip's edits and Normalize with that one changed.
    Sound(ClipEdits, Option<NormalizeMode>, GestureEdge),
}

/// The tune `cents` as its two knobs show it, semitones and cents: where they were last `set`
/// while that is the tune, so a Fine near its end does not become the next Step, else from the
/// nearest semitone.
pub(super) fn tune_knobs(cents: i32, set: (i32, i32)) -> (i32, i32) {
    if set.0 * 100 + set.1 == cents {
        return set;
    }
    let semitones = ((cents as f32 / 100.0).round() as i32).clamp(-STEP_REACH, STEP_REACH);
    (semitones, cents - semitones * 100)
}

pub(crate) fn sample_editor_viewport(instance: u64) -> egui::ViewportId {
    egui::ViewportId::from_hash_of(("sample_editor", instance))
}

/// What was done to the clip's time.
pub(super) fn stretch_readout(stretch: ClipStretch, sample: Option<f32>, song: f32) -> String {
    let bpm = |v: f32| (v * 10.0).round() / 10.0;
    let percent = (stretch.ratio(sample, song) * 100.0).round();
    match (stretch, sample) {
        (ClipStretch::ToTempo, Some(sample)) => texts::fill(
            "sample_editor.stretched_to_tempo",
            &[("sample", &bpm(sample)), ("song", &bpm(song))],
        ),
        _ if percent == 100.0 => texts::text("sample_editor.not_stretched").to_string(),
        _ => texts::fill("sample_editor.stretched", &[("percent", &percent)]),
    }
}

impl SlimphonicApp {
    /// The placed sample clip `id` with its track and sample, while its editor may be open: a
    /// removed clip, one an undo took back and one on a frozen track have none.
    pub(crate) fn editable_sample(
        &self,
        id: u64,
    ) -> Option<(&Track, &SampleClipInstance, &SampleLibraryClip)> {
        let placed = |t: &&Track| t.sample_instances.iter().any(|c| c.id == id);
        let track = self.tracks.iter().find(placed)?;
        let inst = track.sample_instances.iter().find(|c| c.id == id)?;
        let sample = (self.sample_library.iter()).find(|c| c.id == inst.sample_id)?;
        (!track.is_frozen()).then_some((track, inst, sample))
    }

    /// A newly opened editor of the placed sample clip `id`, zoomed out.
    pub(crate) fn sample_editor_for(&self, id: u64) -> Option<SampleEditor> {
        let (_, _, sample) = self.editable_sample(id)?;
        let mut editor = SampleEditor {
            instance: id,
            missing: !sample.path.is_file(),
            display: SampleDisplay::default(),
            total_secs: 0.0,
            tune: (0, 0),
            fade: None,
        };
        editor.total_secs = self.sample_editor_view(&editor)?.total_secs;
        editor.display = SampleDisplay::zoomed_out(editor.total_secs);
        Some(editor)
    }

    pub(super) fn sample_editor_view(&self, editor: &SampleEditor) -> Option<SampleEditorView<'_>> {
        let (track, inst, sample) = self.editable_sample(editor.instance)?;
        let map = self.played_map();
        let start_beat = f64::from(inst.start_beat);
        let bpm = map.bpm_at(start_beat);
        let ratio = inst.played_ratio(sample.tempo_bpm, &map);
        let rate = (self.audio.as_ref()).map_or(FALLBACK_RATE, |a| a.sample_rate);
        let resolve = |clips: &[SampleClipInstance]| {
            let (library, declick) = (&self.sample_library, self.declick_clip_edges);
            crate::clip_mix::resolve_track(clips, library, &map, rate, declick)
        };
        // A clip the lane leaves out (silent, or covered whole) is shown as it is alone.
        let mut alone = inst.clone();
        alone.plays = true;
        let secs = |frames: i64| frames as f64 / f64::from(rate);
        let clip = (resolve(&track.sample_instances).into_iter())
            .find(|r| r.id == inst.id)
            .or_else(|| resolve(&[alone]).pop())
            .map(|r| ResolvedClip {
                start_beat: secs(r.source_offset_frames),
                end_beat: secs(r.source_offset_frames + r.len_frames),
                fade_in_beats: secs(r.fade_in_frames),
                fade_out_beats: secs(r.fade_out_frames),
                above: Vec::new(),
                ..r
            });
        let playhead_secs = clip.as_ref().filter(|_| self.playing).and_then(|clip| {
            let at = clip.start_beat + map.secs_between(start_beat, self.playhead_beats.into());
            (clip.start_beat..clip.end_beat).contains(&at).then_some(at)
        });
        let key = crate::decoded_audio::ClipAudioKey::of(inst, ratio);
        let frames = self.clip_audio.cache.get(&key, rate);
        let total_secs = (sample.source_secs(ratio) as f32).max(0.001);
        let edits = SampleEdits {
            reverse: inst.reversed && sample.reversible(),
            swap_stereo: inst.edits.swap_stereo,
            remove_dc_offset: inst.edits.remove_dc,
            normalize: inst.normalize,
        };
        let file_secs_per_sec = (1.0 / ratio) as f32;
        let mirrored_in = edits.reverse.then_some(total_secs);
        let analyses = &self.sample_files.analyses;
        let note_key = self.keyboard_layout().note_key();
        let names = analyses.names(&sample.path, inst.edits.tune_cents, note_key);
        let names = names.into_iter();
        let names = names.map(|area| area.placed(file_secs_per_sec, mirrored_in));
        let onsets_matter = inst.edits.onsets_matter(ratio_q(ratio));
        let onsets =
            (self.clip_audio.onsets.get(&key)).filter(|_| onsets_matter && inst.edits.keep_onsets);
        Some(SampleEditorView {
            sample,
            total_secs,
            playhead_secs,
            readout: stretch_readout(inst.stretch, sample.tempo_bpm, bpm as f32),
            frames: frames.map(|buffer| ClipFrames {
                buffer,
                rate: rate as f32,
                song_secs_per_beat: 1.0,
            }),
            rate: rate as f32,
            file_secs_per_sec,
            mirrored_in,
            note_strip: NoteStrip {
                names: names.collect(),
                tone: dark(track_color(track)),
                fill: egui::Color32::TRANSPARENT,
                text: theme::palette().daw_accent,
            },
            edits,
            clip_edits: inst.edits,
            fades: [inst.fade_in, inst.fade_out],
            to_tempo: inst.stretch == ClipStretch::ToTempo,
            onsets_matter,
            onsets,
            gain_db: inst.gain_db,
            gain: clip.as_ref().map_or(1.0, |c| c.gain) * self.clip_audio.normalize_gain(inst),
            fade_color: track_color(track),
            grid: (TempoMap::flat(bpm), self.time_sig()),
            start_beat: inst.start_beat,
            clip,
        })
    }

    pub(crate) fn draw_sample_editor_window(&mut self, ctx: &egui::Context) {
        // Taken out while the view borrows the app; an editor whose clip is gone stays out.
        let Some(mut editor) = self.dialogs.sample_editor.take() else {
            return;
        };
        let mut placements = std::mem::take(&mut self.window_placements);
        let view = self.sample_editor_view(&editor);
        let open = view.is_some();
        let action =
            view.and_then(|view| draw_sample_editor(ctx, &mut placements, &mut editor, &view));
        self.window_placements = placements;
        self.dialogs.sample_editor = open.then_some(editor);
        if let Some(action) = action {
            self.apply_sample_editor_action(action);
        }
    }

    fn apply_sample_editor_action(&mut self, action: SampleEditorAction) {
        let Some(id) = self.dialogs.sample_editor.as_ref().map(|e| e.instance) else {
            return;
        };
        let placed = |t: &Track| t.sample_instances.iter().any(|c| c.id == id);
        let Some(idx) = self.tracks.iter().position(placed) else {
            return;
        };
        match action {
            SampleEditorAction::Close => self.dialogs.sample_editor = None,
            SampleEditorAction::PlayStop(from) => self.toggle_song_from(from),
            SampleEditorAction::Step(UndoStep::Undo) => self.undo(),
            SampleEditorAction::Step(UndoStep::Redo) => self.redo(),
            SampleEditorAction::Gain(db, edge) => {
                self.edit_sample_clip(idx, id, edge, |c| c.gain_db = shifted_gain_db(db, 0.0))
            }
            SampleEditorAction::Fades(fades, edge, status) => {
                if let Some(status) = status {
                    self.status.info(status);
                }
                self.edit_sample_clip(idx, id, edge, |c| [c.fade_in, c.fade_out] = fades)
            }
            SampleEditorAction::ResetFade(edit) => {
                self.apply_sample_fade_edit(self.tracks[idx].id, edit)
            }
            SampleEditorAction::Reverse => self.toggle_sample_reversed(idx, id),
            SampleEditorAction::Sound(edits, normalize, edge) => {
                self.set_sample_sound(idx, id, edits, normalize, edge)
            }
        }
    }
}

/// The window this frame; at most one action.
fn draw_sample_editor(
    ctx: &egui::Context,
    placements: &mut WindowPlacements,
    editor: &mut SampleEditor,
    view: &SampleEditorView,
) -> Option<SampleEditorAction> {
    // A changed length (a tempo change, a corrected sample length) keeps the same part in view.
    let scale = view.total_secs / editor.total_secs;
    editor.display.visible_secs *= scale;
    editor.display.scroll_secs *= scale;
    editor.total_secs = view.total_secs;

    let (id, name) = (editor.instance, &view.sample.name);
    let builder = egui::ViewportBuilder::default()
        .with_title(texts::fill("sample_editor.title", &[("name", name)]))
        .with_inner_size(WINDOW_SIZE)
        .with_min_inner_size(MIN_WINDOW_SIZE)
        .with_active(true);
    let (key, viewport) = (EditorWindow::Sample(id), sample_editor_viewport(id));
    let mut action = None;
    let closed = placements.show_editor(ctx, key, viewport, (builder, WINDOW_SIZE), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| {
            let fades = draw_picture(ui, editor, view);
            let row = egui::vec2(ui.available_width(), controls_height(ui));
            let centred = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(row, centred, |ui| {
                let gain = draw_gain(ui, id, view);
                ui.separator();
                let pills = draw_pills(ui, view);
                ui.separator();
                let tune = draw_tune(ui, editor, view);
                action = fades.or(gain).or(pills).or(tune);
            });
            let line = ui.text_style_height(&egui::TextStyle::Body);
            let line = egui::vec2(ui.available_width(), line);
            ui.allocate_ui_with_layout(line, centred, |ui| {
                ui.label(&view.readout);
                // Under Keep onsets, not beside it: the narrowest window has no room there.
                if let Some(kept) = view.onsets {
                    ui.separator();
                    ui.label(match kept {
                        Some(at) => plural(at.len(), "onset", "onsets"),
                        None => texts::text("sample_editor.onsets_dropped").to_string(),
                    });
                }
            });
        });
        // Its own OS window, so the main window's key checks never see these.
        let typing = ui.ctx().egui_wants_keyboard_input();
        let keys = !typing && !modal_dialog_showing(ui.ctx());
        match undo_redo_keys(ui, keys) {
            (true, _) => action = Some(SampleEditorAction::Step(UndoStep::Undo)),
            (_, true) => action = Some(SampleEditorAction::Step(UndoStep::Redo)),
            _ => {}
        }
        if !typing && ui.input(|i| i.key_pressed(egui::Key::Space)) {
            action = Some(SampleEditorAction::PlayStop(view.start_beat));
        }
    });
    closed.then_some(SampleEditorAction::Close).or(action)
}

/// The height of the controls: Gain's label over its knob, the tallest of the three groups.
fn controls_height(ui: &egui::Ui) -> f32 {
    ui.text_style_height(&egui::TextStyle::Body) + ui.spacing().item_spacing.y + KnobSize::L.px()
}

/// A group of two lines (`line` draws line 0, then 1), each `width` wide and a pill tall.
fn two_lines(ui: &mut egui::Ui, width: f32, mut line: impl FnMut(&mut egui::Ui, usize)) {
    let height = 2.0 * PILL_HEIGHT + ui.spacing().item_spacing.y;
    let column = egui::Layout::top_down(egui::Align::Min);
    ui.allocate_ui_with_layout(egui::vec2(width, height), column, |ui| {
        for k in 0..2 {
            let centred = egui::Layout::left_to_right(egui::Align::Center);
            ui.allocate_ui_with_layout(egui::vec2(width, PILL_HEIGHT), centred, |ui| line(ui, k));
        }
    });
}

/// The Gain knob of the clip `id`.
fn draw_gain(ui: &mut egui::Ui, id: u64, view: &SampleEditorView) -> Option<SampleEditorAction> {
    let gain = ValueKnob {
        id: egui::Id::new(("sample_editor_gain", id)),
        // Wide enough for a gain the lane's handle set, so a drag starts from it.
        range: (
            SLICE_GAIN_DB_RANGE.start().min(view.gain_db),
            SLICE_GAIN_DB_RANGE.end().max(view.gain_db),
        ),
        default: 0.0,
        format: KnobFormat::Raw {
            decimals: 1,
            suffix: " dB",
        },
        hover: "",
        accent: ui.visuals().selection.bg_fill,
        size: KnobSize::L,
        value_in_centre: false,
        label: Some(("Gain", l_knob_column_width())),
    };
    let (gain, _) = gain.show(ui, view.gain_db);
    gain.map(|(db, edge)| SampleEditorAction::Gain(db, edge))
}

/// The Sampler's Normalize, Remove DC and Swap L/R, and Reverse, two by two.
fn draw_pills(ui: &mut egui::Ui, view: &SampleEditorView) -> Option<SampleEditorAction> {
    let (mut next, mut flipped) = (view.edits, false);
    let width = sample_edit_pill_width(ui);
    let state = WidgetState::active_if(view.sample.reversible());
    let too_long = texts::text("sample_editor.reverse_too_long");
    let both = 2.0 * width + ui.spacing().item_spacing.x;
    two_lines(ui, both, |ui, line| {
        if line == 0 {
            normalize_pill(ui, &mut next, width);
            flipped = widget_state_scope_why(ui, state, too_long, |ui| {
                let pill = button_pill(ui, "Reverse", view.edits.reverse, width);
                pill.on_hover_text(texts::text("sampler.reverse")).clicked()
            });
        } else {
            remove_dc_pill(ui, &mut next, width);
            swap_stereo_pill(ui, &mut next, width);
        }
    });
    let edits = ClipEdits {
        swap_stereo: next.swap_stereo,
        remove_dc: next.remove_dc_offset,
        ..view.clip_edits
    };
    let sound = SampleEditorAction::Sound(edits, next.normalize, GestureEdge::Instant);
    (flipped.then_some(SampleEditorAction::Reverse)).or((next != view.edits).then_some(sound))
}

/// Step with Keep length beside it, over Fine with Keep onsets.
fn draw_tune(
    ui: &mut egui::Ui,
    editor: &mut SampleEditor,
    view: &SampleEditorView,
) -> Option<SampleEditorAction> {
    let (mut edits, mut edge) = (view.clip_edits, GestureEdge::Instant);
    let mut set = tune_knobs(edits.tune_cents, editor.tune);
    let size = KnobSize::S;
    let row = label_knob_row_width(ui, &["Step", "Fine"], size);
    let width = pill_width_for(ui, &["Keep length", "Keep onsets"]);
    let both = row + ui.spacing().item_spacing.x + width;
    two_lines(ui, both, |ui, line| {
        let (label, reach, suffix, value) = if line == 0 {
            ("Step", STEP_REACH, " st", &mut set.0)
        } else {
            ("Fine", 100, "\u{a2}", &mut set.1)
        };
        let knob = IntKnob {
            id: egui::Id::new(("sample_editor_tune", label, editor.instance)),
            min: -reach,
            max: reach,
            default: 0,
            suffix,
            signed: true,
            hover: "",
            accent: ui.visuals().selection.bg_fill,
            size,
            value_in_centre: false,
        };
        let shown = |ui: &mut egui::Ui| knob.show(ui, *value).0;
        if let Some(turned) = label_knob_row_of(ui, label, size, row, shown).2 {
            (*value, edge) = turned;
        }
        if line == 0 {
            let to_tempo = texts::text("sample_editor.keep_length_to_tempo");
            let free = WidgetState::active_if(!view.to_tempo);
            edits.keep_length ^= widget_state_scope_why(ui, free, to_tempo, |ui| {
                button_pill(ui, "Keep length", edits.keep_length, width).clicked()
            });
        } else {
            let matters = WidgetState::active_if(view.onsets_matter);
            edits.keep_onsets ^= widget_state_scope(ui, matters, |ui| {
                button_pill(ui, "Keep onsets", edits.keep_onsets, width).clicked()
            });
        }
    });
    editor.tune = set;
    edits.tune_cents = set.0 * 100 + set.1;
    (edits != view.clip_edits).then_some(SampleEditorAction::Sound(
        edits,
        view.edits.normalize,
        edge,
    ))
}

/// The waveform over the room above the controls and the readout, the trimmed-away parts dimmed,
/// lines at full scale and at the played part's two ends, the clip's fades and the playhead.
fn draw_picture(
    ui: &mut egui::Ui,
    editor: &mut SampleEditor,
    view: &SampleEditorView,
) -> Option<SampleEditorAction> {
    let below = NOTE_STRIP_HEIGHT
        + WAVEFORM_SCROLLBAR_HEIGHT
        + controls_height(ui)
        + ui.text_style_height(&egui::TextStyle::Body)
        + 3.0 * ui.spacing().item_spacing.y;
    let size = ui.available_size() - egui::vec2(0.0, below);
    let total = view.total_secs;
    // The lane's own painters, with a second for a beat.
    let seconds = |plot: &WaveView| {
        let time = TimelineView::new(plot.visible_secs, plot.scroll_secs, 1.0);
        let x = |secs| time.beat_to_x(plot.rect, secs);
        let whole = egui::Rect::from_x_y_ranges(x(0.0)..=x(total), plot.rect.y_range());
        (time, whole)
    };
    let picture = |painter: &egui::Painter, plot: &WaveView| {
        let Some(overview) = &view.sample.overview else {
            return;
        };
        let (time, whole) = seconds(plot);
        draw_clip_waveform(
            painter,
            time,
            &TempoMap::flat(60.0), // not song time: the axis is seconds, each drawn as a beat
            plot.rect,
            whole,
            0.0,
            0.0,
            0.0,
            total,
            view.mirrored_in,
            view.edits.swap_stereo,
            view.file_secs_per_sec,
            &overview.buckets,
            overview.buckets_per_second,
            overview.channels,
            clip_content_color(),
            view.gain,
            HEADROOM,
            view.frames,
            None,
        );
    };
    let sound = DisplaySound {
        frames: (total * view.rate).round() as usize,
        rate: view.rate,
        channels: 2,
        read: [&|_, _| 0.0; 2],
        picture: Some(&picture),
        strip: &view.note_strip,
    };
    let missing = editor.missing.then(|| {
        let path = &view.sample.path;
        let name = (path.file_name().unwrap_or(path.as_os_str())).to_string_lossy();
        texts::fill("sample_editor.missing", &[("name", &name)])
    });
    let plot = editor.display.draw(
        ui,
        size,
        missing.is_none().then_some(&sound),
        (&view.grid.0, view.grid.1),
        missing.as_deref().unwrap_or_default(),
        "sample_editor_scrollbar",
    );
    if missing.is_some() {
        return None;
    }
    let mut action = None;
    let dim = crate::ui::sampler_ui::unplayed_dim(ui.visuals());
    let frac = |secs: f64| (secs as f32 / total).min(1.0);
    let (from, to) = (view.clip.as_ref()).map_or((0.0, 0.0), |c| (c.start_beat, c.end_beat));
    plot.region(ui, 0.0, frac(from), dim);
    plot.region(ui, frac(to), 1.0, dim);
    let wave_height = plot.rect.height() - 2.0 * WAVEFORM_INSET;
    let full = waveform_reach(wave_height, 1.0, HEADROOM, waveform_scale::signed);
    // The tempo grid's bar line tone.
    let quiet = ui.visuals().weak_text_color().gamma_multiply(0.6);
    for y in [-full, full].map(|dy| plot.rect.center().y + dy) {
        let line = egui::Stroke::new(1.0_f32, quiet);
        ui.painter().hline(plot.rect.x_range(), y, line);
    }
    let (tick, color) = (plot.rect.height() * ONSET_TICK, theme::palette().onset_tick);
    for &at in view.onsets.into_iter().flatten().flatten() {
        // Not `NamedArea::placed`: these are seconds of the render already, uneven as it is.
        let at = view.mirrored_in.map_or(at, |length| length - at);
        plot.tick(ui, at / total, MarkerBand::Lower, tick, color);
    }
    if let Some(clip) = &view.clip {
        // An end can stand a rounding step outside the plot: `x_of` keeps it, the clip shows it.
        let painter = ui.painter().with_clip_rect(plot.rect.expand(1.0));
        let edge = egui::Stroke::new(1.0_f32, theme::palette().selection_stroke);
        for x in [from, to].iter().filter_map(|&at| plot.x_of(frac(at))) {
            painter.vline(x, plot.rect.y_range(), edge);
        }
        let (time, whole) = seconds(&plot);
        draw_fade_curves(
            &ui.painter().with_clip_rect(plot.rect),
            time,
            plot.rect,
            clip_box(plot.rect, whole.left(), whole.right()), // as the handles' box
            (std::slice::from_ref(clip), 0),
            None,
            ([view.fade_color; 2], &[], false),
        );
        action = draw_fade_handles(ui, editor, view.fades, clip, (time, plot.rect));
    }
    if let Some(at) = view.playhead_secs {
        let at = plot.visible_frac_of(frac(at));
        if (0.0..=1.0).contains(&at) {
            waveform_playhead_ui(ui, plot.rect, at, theme::palette().playhead);
        }
        crate::ui::pace::keep_moving(ui.ctx(), crate::ui::pace::Pace::Motion);
    }
    action
}

/// The lane's handles of the clip's `fades`, always shown and larger, with the lane's gestures:
/// a drag sets a length or bends a curve, a right-click makes it automatic again.
fn draw_fade_handles(
    ui: &egui::Ui,
    editor: &mut SampleEditor,
    mut fades: [ClipFade; 2],
    clip: &ResolvedClip,
    (time, rect): (TimelineView, egui::Rect),
) -> Option<SampleEditorAction> {
    let (place, shown) = (HandlePlace::Editor, [(ClipKind::Sample, clip.id)]);
    let clips = std::slice::from_ref(clip);
    let handles = FadeHandles::build(time, rect, clips, &shown, None, true, place);
    let response = ui.interact(rect, ui.id().with("fades"), egui::Sense::click_and_drag());
    let hovered = response.hover_pos().and_then(|at| handles.hit(at));
    if let Some(icon) = lane_cursor(false, hovered.as_ref()) {
        ui.ctx().set_cursor_icon(icon);
    }
    // A dot on the plot's edge shows whole.
    let room = rect.expand(HANDLE_RADIUS_NEAR * place.scale());
    for handles in &handles.clips {
        handles.paint(&ui.painter().with_clip_rect(room), hovered.as_ref(), false);
    }
    if response.secondary_clicked() {
        return FadeEdit::reset(&hovered?).map(SampleEditorAction::ResetFade);
    }
    let map = TempoMap::flat(60.0); // not song time: as the picture's
    let primary = egui::PointerButton::Primary;
    if response.drag_started_by(primary) {
        let press = ui.input(|i| i.pointer.press_origin());
        let hit = press.and_then(|at| handles.hit(at));
        editor.fade = hit.and_then(|hit| FadeDrag::begin(&hit, clip, fades, &map));
        return (editor.fade).map(|_| SampleEditorAction::Fades(fades, GestureEdge::Begin, None));
    }
    let drag = editor.fade.filter(|_| response.dragged_by(primary))?;
    let status = drag.frame(ui, fades.each_mut(), &map, (time, rect));
    Some(SampleEditorAction::Fades(
        fades,
        GestureEdge::Continue,
        status,
    ))
}
