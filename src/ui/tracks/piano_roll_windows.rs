//! The MIDI editor window (a piano roll, or a generator's editor) and its ghost clips.

use super::*;
use crate::app_state::PianoRollWindow;

impl SlimphonicApp {
    /// The clip with `show_piano_roll`, if any, in its own OS window: at most one editor
    /// is open, so a stray second flag closes. A note lights up if any track placing
    /// the clip has it sounding.
    pub(crate) fn draw_piano_roll_windows(&mut self, ctx: &egui::Context) {
        let mut flagged = self
            .midi_library
            .iter_mut()
            .enumerate()
            .filter(|(_, c)| c.show_piano_roll);
        let open = flagged.next().map(|(idx, c)| (idx, c.id));
        flagged.for_each(|(_, c)| c.show_piano_roll = false);
        let Some((idx, midi_id)) = open else {
            self.piano_roll_window = None;
            self.performed
                .refresh_played_views(std::iter::empty(), self.bar_beats(), self.key);
            return;
        };
        // A window opened again starts in Edit, holding nothing.
        let mut held = (self.piano_roll_window.take())
            .filter(|w| w.clip_id == midi_id)
            .unwrap_or_else(|| PianoRollWindow::new(midi_id));

        let meter = self.time_sig();
        let bar = meter.bar_beats();
        // A clip's first open takes the main window's grid (see
        // `MidiClip::seed_grid_on_first_open`).
        self.midi_library[idx].seed_grid_on_first_open(self.grid_division);
        let tracks = &self.tracks;
        let library = &self.midi_library;
        let ghosts = crate::app_midi::ghost_clips_for(tracks, library, midi_id, bar);
        // Which track's instrument its preview resolves to, and every track that places it:
        // only lanes that sound, as a Group with no instrument can't audition.
        let resolved_id = self.resolved_preview_track_id(midi_id);
        let placements: Vec<(u64, String)> = tracks_placing(tracks, midi_id)
            .into_iter()
            .filter(|(tid, _)| crate::track_hierarchy::accepts_midi_clips(tracks, *tid))
            .map(|(tid, name)| {
                let label = crate::app_clip_preview::preview_target_label(tracks, tid, &name);
                (tid, label)
            })
            .collect();
        // What the editor's ruler needs: the part of the clip its placement plays, and
        // whether anything is playing.
        let transport_playing =
            self.playing || self.clip_preview.is_some() || self.clip_play.is_some();
        let time = crate::clip_time::ClipTime::resolve(
            tracks,
            library,
            midi_id,
            library[idx].editor_instance,
            bar,
        );
        let editor_time = piano_roll::EditorTime {
            audible: time.audible(),
            ruler_length: time.placement.map(|_| time.natural_length),
            transport_playing,
        };
        // Which clip the standalone preview is playing, for its playhead.
        let preview_beat = self
            .clip_preview
            .as_ref()
            .map(|p| (p.clip_id, p.cursor_beat))
            .or_else(|| self.clip_play_cursor())
            .filter(|(id, _)| *id == midi_id)
            .map(|(_, beat)| beat);
        // Where the playing song is in the clip's content, through a placement on its
        // resolved track first (`song_to_content_beat`).
        let playhead = self.playhead_beats;
        let song_beat = self.playing.then(|| {
            crate::app_midi::song_to_content_beat(
                tracks,
                library,
                midi_id,
                playhead,
                bar,
                resolved_id,
            )
        });
        let song_beat = song_beat.flatten();

        // The played view, while it is on and the panel changes notes: the pass the song
        // plays under the editor's placement (with Vary per pass on; 0 when stopped, outside
        // it or unplaced), built only when that or the clip changed.
        let clip = &library[idx];
        let shows_played =
            clip.generator.is_none() && clip.show_played_view && !clip.performance.is_neutral();
        let shown = shows_played.then(|| {
            let pass = time
                .placement
                .filter(|_| self.playing && clip.performance.vary_per_pass)
                .and_then(|p| {
                    let track = tracks.iter().find(|t| t.id == p.track_id)?;
                    let inst = (track.midi_instances.iter()).find(|i| i.id == p.instance_id)?;
                    crate::placement_pass_at(inst, library, bar, playhead)
                });
            (clip, pass.unwrap_or(0))
        });
        self.performed
            .refresh_played_views(shown.into_iter(), bar, self.key);

        // What the editor plays through: the resolved track's note sink (every instrument
        // below a Group, or the Group while its MIDI chain runs).
        let preview_tracks = resolved_id
            .map(|id| crate::app_midi::sink_handles(tracks, id))
            .unwrap_or_default();
        // Whose sounding notes light the keys: every placing track's destination, so a
        // Group's clip lights from its instruments.
        let lit = crate::app_midi::lit_handles_for_clip(tracks, midi_id);
        // `clap.note-name` labels (a drum kit's "Kick"/"Snare"), from whichever track the
        // clip previews through; empty means the default pitch labels. An instrument's,
        // never a Group's.
        let note_name_overrides = resolved_id
            .and_then(|id| {
                crate::app_midi::destination_handles(tracks, id)
                    .into_iter()
                    .next()
            })
            .map(|t| t.note_names_cached())
            .unwrap_or_default();
        // A generator editor draws its steps in the colour of the track placing the clip.
        let accent = tracks
            .iter()
            .find(|t| t.midi_instances.iter().any(|i| i.midi_id == midi_id))
            .map(track_color)
            .unwrap_or_else(|| ctx.global_style().visuals.selection.bg_fill);

        let note_key = self.keyboard_layout().note_key();
        // The project's key, whatever the spelling: the piano roll colours its notes by it.
        let project_key = self.key;
        let low_octave = self.computer_keys.low_octave;
        let tempo_bpm = self.played_bpm();
        let automation_library = &self.automation_library;
        let performed = &self.performed;
        let snap_enabled = &mut self.snap_enabled;
        // The computer keyboard plays from a focused piano roll as from an instrument window;
        // applied with the other windows' keys (`apply_keyboard_events`).
        let mut keys = crate::computer_keyboard::KeyboardFeed::default();
        // What needs the rest of the app is applied once the clip is no longer borrowed.
        let mut name = None;
        let mut panel = None;
        let mut generator_output = None;
        // Space, and whether Ctrl was held with it.
        let mut space = None;
        let clip = &mut self.midi_library[idx];
        let viewport_id = piano_roll_viewport_id(midi_id);
        let window = clip_editor_builder(clip);
        let key = EditorWindow::PianoRoll(midi_id);
        // A generator's editor keeps its keys to itself.
        let plays_keys = clip.generator.is_none();
        let closed = self
            .window_placements
            .show_editor(ctx, key, viewport_id, window, |ui| {
                let ctx = &ui.ctx().clone();
                // Redraw while notes can change under the editor (playback, a held pointer,
                // live input lighting the keys); a stopped, quiet editor sleeps.
                if transport_playing
                    || ctx.input(|i| i.pointer.any_down())
                    || lit.iter().any(|h| (0..128).any(|n| h.is_note_active(n)))
                {
                    crate::ui::pace::keep_moving(ctx, crate::ui::pace::Pace::Motion);
                }
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    if clip.generator.is_some() {
                        let panel_ctx = generator_ui::GeneratorPanelCtx {
                            song_beat,
                            // Clip play's cursor is placement-relative for a repeating clip,
                            // so while the song drives, the in-cycle song beat is the marker.
                            preview_beat: preview_beat.filter(|_| song_beat.is_none()),
                            meter,
                            accent,
                            note_key,
                            tempo_bpm,
                            transport_playing,
                            audition_tracks: &preview_tracks,
                        };
                        generator_output = Some(generator_ui::window_body(ui, clip, &panel_ctx));
                        return;
                    }
                    name = piano_roll::draw_name_row(ui, clip, &placements, resolved_id);
                    panel = Some(piano_roll::draw_panel(
                        ui,
                        clip,
                        meter,
                        &ghosts,
                        // The clip audition's cursor wins over the song's playhead.
                        preview_beat.or(song_beat),
                        editor_time,
                        performed.played_view(midi_id),
                        tempo_bpm,
                        automation_library,
                        &note_name_overrides,
                        low_octave,
                        note_key,
                        project_key,
                        snap_enabled,
                        &mut held.mode,
                        |note| lit.iter().any(|h| h.is_note_active(note)),
                        |pitch, vel| preview_tracks.iter().for_each(|t| t.note_on(pitch, vel)),
                        |pitch| preview_tracks.iter().for_each(|t| t.note_off(pitch)),
                    ));
                });
                // After the panel, so a Name field focused this frame keeps its letters. A
                // Ctrl or Alt chord stays the piano roll's shortcut (`FedKey::chord`). A modal
                // dialog pauses the feed, as the main window's, and Space below.
                let keys_free = !crate::ui::window_placement::modal_dialog_showing(ctx);
                let focused = keys_free && ctx.input(|i| i.focused);
                keys.feed(ctx, plays_keys, focused);
                // Its own OS window, so the main window's Space check never sees this. Space
                // stops the song, or plays it from the loop range's start, else from this
                // clip's placement (`toggle_clip_play`); Ctrl+Space previews the clip alone.
                if keys_free && !ctx.egui_wants_keyboard_input() {
                    ctx.input(|i| {
                        if i.key_pressed(egui::Key::Space) {
                            // MAC-CHECK: in the piano roll, Ctrl+Space (not Cmd) plays the
                            // clip alone.
                            space = Some(i.modifiers.ctrl);
                        }
                    });
                }
            });
        self.computer_keys.keyboard_feed.absorb(keys);

        // A key-column press and a Listen press sound through the same instrument as the
        // edit previews.
        let wanted = panel.as_ref().map_or_else(Vec::new, |p| {
            let mut wanted = p.listened.clone();
            let velocity = self.midi_library[idx].default_velocity;
            wanted.extend(p.held_piano_key.map(|key| (key, velocity)));
            wanted
        });
        held.hold(&preview_tracks, wanted);
        // A closed window drops what it held; a note would otherwise ring forever.
        self.piano_roll_window = (!closed).then_some(held);

        if let Some(name) = name {
            self.commit_editor_name(key, &name);
        }
        if let Some(output) = generator_output {
            // The same viewport now draws the piano roll, at its size.
            if output.edits.iter().any(|e| e.bake) {
                ctx.send_viewport_cmd_to(
                    viewport_id,
                    egui::ViewportCommand::InnerSize(crate::piano_roll::WINDOW_SIZE),
                );
            }
            self.apply_generator_window_output(midi_id, output);
        }
        if let Some(panel) = panel {
            self.apply_lane_actions(panel.automation_actions);
            if let Some(target) = panel.newly_selected_automation_target {
                self.ensure_default_midi_clip_automation(midi_id, target);
            }
            if panel.print {
                self.print_midi_clip(midi_id);
            }
            if let Some(beat) = panel.seek_to {
                self.seek_editor_to(midi_id, beat, time.content_to_song(beat));
            }
        }
        if closed {
            self.close_piano_roll(midi_id);
        }
        match space {
            Some(true) => self.toggle_clip_preview(midi_id),
            Some(false) => self.toggle_clip_play(midi_id),
            None => {}
        }
    }
}

/// The viewport builder and size of a MIDI clip's editor window. A generator clip gets its
/// generator's editor, whose panel is a fixed size; the piano roll resizes freely.
/// `with_active(true)`: without it a fresh piano roll window didn't reliably get keyboard
/// focus on Linux, so a Ctrl+scroll right after opening read as a plain scroll.
pub(in crate::ui) fn clip_editor_builder(
    clip: &crate::midi_clip::MidiClip,
) -> (egui::ViewportBuilder, egui::Vec2) {
    let (title, size) = match &clip.generator {
        Some(g) => (
            format!("{} — {}", g.kind().label(), clip.name),
            generator_ui::measured_window_size(g.kind()),
        ),
        None => (
            format!("MIDI — {}", clip.name),
            crate::piano_roll::WINDOW_SIZE,
        ),
    };
    let builder = egui::ViewportBuilder::default()
        .with_title(title)
        .with_inner_size(size)
        .with_resizable(clip.generator.is_none())
        .with_active(true);
    // Only the piano roll resizes; a generator's editor is a fixed size.
    let builder = if clip.generator.is_none() {
        builder.with_min_inner_size(egui::vec2(crate::piano_roll::MIN_WINDOW_WIDTH, 0.0))
    } else {
        builder
    };
    (builder, size)
}
