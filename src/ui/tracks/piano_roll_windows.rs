//! The piano-roll pop-out windows and the ghost clips they show.

use super::*;

impl SlimphonicApp {
    /// For every open piano roll, the ghost notes of the clips playing in
    /// parallel with it. See `app_midi::ghost_clips_for`.
    fn compute_ghost_clips(&self) -> std::collections::HashMap<u64, Vec<piano_roll::GhostClip>> {
        let beats_per_bar = self.bar_beats();
        self.midi_library
            .iter()
            .filter(|clip| clip.show_piano_roll)
            .map(|clip| {
                let ghosts = crate::app_midi::ghost_clips_for(
                    &self.tracks,
                    &self.midi_library,
                    clip.id,
                    beats_per_bar,
                );
                (clip.id, ghosts)
            })
            .filter(|(_, ghosts)| !ghosts.is_empty())
            .collect()
    }

    /// Every clip with `show_piano_roll` gets its own OS window this
    /// frame. A note lights up if any track placing this clip has it
    /// sounding.
    pub(crate) fn draw_piano_roll_windows(&mut self, ctx: &egui::Context) {
        let meter = self.time_sig();
        // A clip's first open takes the main window's grid (see
        // `MidiClip::seed_grid_on_first_open`).
        let daw_grid = self.grid_division;
        for clip in self.midi_library.iter_mut().filter(|c| c.show_piano_roll) {
            clip.seed_grid_on_first_open(daw_grid);
        }
        let tracks = &self.tracks;
        let automation_library = &self.automation_library;
        let ghost_map = self.compute_ghost_clips();
        // Precomputed per open clip (the loop below holds
        // `self.midi_library.iter_mut()`): which track's instrument its
        // preview resolves to, and every track that places it.
        let resolved_map: std::collections::HashMap<u64, Option<u64>> = self
            .midi_library
            .iter()
            .filter(|c| c.show_piano_roll)
            .map(|c| (c.id, self.resolved_preview_track_id(c.id)))
            .collect();
        let placements_map: std::collections::HashMap<u64, Vec<(u64, String)>> = self
            .midi_library
            .iter()
            .filter(|c| c.show_piano_roll)
            .map(|c| (c.id, tracks_placing(tracks, c.id)))
            // Only lanes that sound: a Group with no instrument can't audition.
            .map(|(id, placing)| {
                let audible = placing
                    .into_iter()
                    .filter(|(tid, _)| crate::track_hierarchy::accepts_midi_clips(tracks, *tid))
                    .map(|(tid, name)| {
                        let label =
                            crate::app_clip_preview::preview_target_label(tracks, tid, &name);
                        (tid, label)
                    })
                    .collect();
                (id, audible)
            })
            .collect();

        // What each open editor's ruler needs: the part of the clip its
        // placement plays, and whether anything is playing.
        let transport_playing =
            self.playing || self.clip_preview.is_some() || self.clip_play.is_some();
        let editor_time_map: std::collections::HashMap<u64, piano_roll::EditorTime> = self
            .midi_library
            .iter()
            .filter(|c| c.show_piano_roll)
            .map(|c| {
                let time = crate::clip_time::ClipTime::resolve(
                    tracks,
                    &self.midi_library,
                    c.id,
                    c.editor_instance,
                    meter.bar_beats(),
                );
                (
                    c.id,
                    piano_roll::EditorTime {
                        audible: time.audible(),
                        ruler_length: time.placement.map(|_| time.natural_length),
                        transport_playing,
                    },
                )
            })
            .collect();

        // Which clip the standalone preview is playing, for its playhead.
        let preview_beat_for = self
            .clip_preview
            .as_ref()
            .map(|p| (p.clip_id, p.cursor_beat))
            .or_else(|| self.clip_play_cursor());
        // Where the playing song is in each open clip's content, through a
        // placement on its resolved track first (`song_to_content_beat`).
        let song_beat_for: std::collections::HashMap<u64, f32> = if self.playing {
            self.midi_library
                .iter()
                .filter(|c| c.show_piano_roll)
                .filter_map(|c| {
                    crate::app_midi::song_to_content_beat(
                        tracks,
                        &self.midi_library,
                        c.id,
                        self.playhead_beats,
                        meter.bar_beats(),
                        resolved_map.get(&c.id).copied().flatten(),
                    )
                    .map(|beat| (c.id, beat))
                })
                .collect()
        } else {
            std::collections::HashMap::new()
        };
        // A generator editor's context, worked out here because the loop below holds the
        // library: the colour of the track placing it and where the song is in its content.
        let note_key = self.keyboard_layout().note_key();
        // The project's key, whatever the spelling: the piano roll colours its notes by it.
        let project_key = self.key;
        let low_octave = self.computer_keys.low_octave;
        let tempo_bpm = self.tempo_bpm;
        let generator_ctxs: std::collections::HashMap<u64, generator_ui::GeneratorPanelCtx<'_>> =
            self.midi_library
                .iter()
                .filter(|c| c.show_piano_roll && c.generator.is_some())
                .map(|c| {
                    let accent = tracks
                        .iter()
                        .find(|t| t.midi_instances.iter().any(|i| i.midi_id == c.id))
                        .map(track_color)
                        .unwrap_or_else(|| ctx.global_style().visuals.selection.bg_fill);
                    // Clip play's cursor is placement-relative for a repeating clip, so
                    // while the song drives, the in-cycle song beat is the marker.
                    let song_beat = song_beat_for.get(&c.id).copied();
                    let preview_beat = preview_beat_for
                        .filter(|(id, _)| *id == c.id && song_beat.is_none())
                        .map(|(_, beat)| beat);
                    (
                        c.id,
                        generator_ui::GeneratorPanelCtx {
                            song_beat,
                            preview_beat,
                            meter,
                            accent,
                            note_key,
                            tempo_bpm: self.tempo_bpm,
                            transport_playing,
                            audition_tracks: &[],
                        },
                    )
                })
                .collect();

        // Each open piano roll's played view, while it is on and the panel changes notes: the
        // pass the song plays under the editor's placement (with Vary per pass on; 0 when
        // stopped, outside it or unplaced), built only when that or the clip changed.
        let playing = self.playing;
        let playhead = self.playhead_beats;
        let midi_library = &self.midi_library;
        let pass_of = |c: &crate::midi_clip::MidiClip| -> u32 {
            if !playing || !c.performance.vary_per_pass {
                return 0;
            }
            let time = crate::clip_time::ClipTime::resolve(
                tracks,
                midi_library,
                c.id,
                c.editor_instance,
                meter.bar_beats(),
            );
            time.placement
                .and_then(|p| {
                    let track = tracks.iter().find(|t| t.id == p.track_id)?;
                    let inst = track
                        .midi_instances
                        .iter()
                        .find(|i| i.id == p.instance_id)?;
                    crate::placement_pass_at(inst, midi_library, meter.bar_beats(), playhead)
                })
                .unwrap_or(0)
        };
        self.performed.refresh_played_views(
            midi_library
                .iter()
                .filter(|c| {
                    c.show_piano_roll
                        && c.generator.is_none()
                        && c.show_played_view
                        && !c.performance.is_neutral()
                })
                .map(|c| (c, pass_of(c))),
            meter.bar_beats(),
            self.key,
        );
        let performed = &self.performed;

        let mut closed_ids: Vec<u64> = Vec::new();
        let mut space_pressed_for: Option<u64> = None;
        let mut ctrl_space_pressed_for: Option<u64> = None;
        let mut renames: Vec<(u64, String)> = Vec::new();
        let mut finalized_renames: Vec<(u64, String)> = Vec::new();
        // Clip-bound automation's deferred actions: `piano_roll::draw_panel`
        // borrows one `MidiClip`, so anything needing id counters or other
        // fields is collected and applied after the loop.
        let mut midi_lane_actions: Vec<LaneAction> = Vec::new();
        // A Print picked in a performance pane: it adds a clip, so it waits for the loop's end.
        let mut prints: Vec<(u64, crate::midi_performance::PrintKind)> = Vec::new();
        // A generator editor's output, for the same reason: applied after the loop.
        let mut generator_outputs: Vec<(u64, generator_ui::WindowOutput)> = Vec::new();
        let mut ensure_default_midi_clip_automation: Vec<(
            u64,
            crate::midi_clip::MidiAutomationTarget,
        )> = Vec::new();
        let snap_enabled = &mut self.snap_enabled;
        let piano_keys_held = &mut self.piano_roll_windows.keys_held;
        let modes = &mut self.piano_roll_windows.modes;
        let window_placements = &mut self.window_placements;
        let mut drawn_ids: Vec<u64> = Vec::new();
        // The computer keyboard plays from a focused piano roll as from an instrument window;
        // applied with the other windows' keys (`apply_keyboard_events`).
        let keyboard_as_midi_enabled = self.computer_keys.keyboard_as_midi_enabled;
        let mut keys = crate::computer_keyboard::KeyboardFeed::default();
        // The root's pass, against which each window tells a fresh open from a frame it drew.
        let pass = ctx.cumulative_pass_nr();
        for clip in self.midi_library.iter_mut() {
            if !clip.show_piano_roll {
                continue;
            }
            let midi_id = clip.id;
            drawn_ids.push(midi_id);
            let viewport_id = piano_roll_viewport_id(clip.id);
            // `with_active(true)`: without it a fresh piano roll window
            // didn't reliably get keyboard focus on Linux, so a Ctrl+scroll
            // right after opening read as a plain scroll.
            // A generator clip gets its generator's editor, never the piano roll.
            let (title, size) = match &clip.generator {
                Some(g) => (
                    format!("{} — {}", g.kind().label(), clip.name),
                    generator_ui::measured_window_size(g.kind()),
                ),
                None => (
                    format!("MIDI — {}", clip.name),
                    crate::piano_roll::window_size(clip.performance.enabled),
                ),
            };
            let builder = egui::ViewportBuilder::default()
                .with_title(title)
                .with_inner_size(size)
                .with_active(true);
            let placement_key = EditorWindow::PianoRoll(midi_id);
            let builder = window_placements.place(builder, placement_key, viewport_id, size);

            let mut close_requested = false;
            let ghosts = ghost_map.get(&midi_id).cloned().unwrap_or_default();
            let placements = placements_map.get(&midi_id).cloned().unwrap_or_default();
            let resolved_id = resolved_map.get(&midi_id).copied().flatten();
            // What this editor plays through: the resolved track's note sink
            // (every instrument below a Group, or the Group while its MIDI chain runs).
            let preview_tracks: Vec<std::sync::Arc<crate::audio::TrackHandle>> = resolved_id
                .map(|id| crate::app_midi::sink_handles(tracks, id))
                .unwrap_or_default();
            // Whose sounding notes light the keys: every placing track's
            // destination, so a Group's clip lights from its instruments.
            let lit = crate::app_midi::lit_handles_for_clip(tracks, midi_id);
            // The clip audition's cursor wins over the song's playhead.
            let playhead_beat = preview_beat_for
                .filter(|(id, _)| *id == midi_id)
                .map(|(_, beat)| beat)
                .or_else(|| song_beat_for.get(&midi_id).copied());

            // A generator's editor keeps its keys to itself.
            let plays_keys = clip.generator.is_none();
            ctx.show_viewport_immediate(viewport_id, builder, |ui, _class| {
                let ctx = &ui.ctx().clone();
                window_placements.observe(
                    placement_key,
                    ctx.input(|i| i.viewport().outer_rect).map(|r| r.min),
                );
                // Redraw while notes can change under the editor (playback, a held pointer,
                // live input lighting the keys); a stopped, quiet editor sleeps.
                if transport_playing
                    || ctx.input(|i| i.pointer.any_down())
                    || lit.iter().any(|h| (0..128).any(|n| h.is_note_active(n)))
                {
                    ctx.request_repaint();
                }
                egui::CentralPanel::default().show_inside(ui, |ui| {
                    if let Some(panel_ctx) = generator_ctxs.get(&midi_id) {
                        let panel_ctx = generator_ui::GeneratorPanelCtx {
                            audition_tracks: &preview_tracks,
                            ..*panel_ctx
                        };
                        generator_outputs
                            .push((midi_id, generator_ui::window_body(ui, clip, &panel_ctx)));
                        return;
                    }
                    // Which track's instrument this editor plays through; only
                    // once the clip is placed somewhere.
                    if !placements.is_empty() {
                        ui.horizontal(|ui| {
                            ui.label("Instrument:");
                            let current_label = resolved_id
                                .and_then(|id| placements.iter().find(|(pid, _)| *pid == id))
                                .map(|(_, name)| name.clone())
                                .unwrap_or_else(|| "—".to_string());
                            crate::ui::widgets::dropdown(
                                ui,
                                ("piano_roll_instrument_picker", midi_id),
                                crate::ui::widgets::DropdownOpts::new(current_label),
                                |ui| {
                                    if ui
                                        .selectable_label(
                                            clip.preview_track_id.is_none(),
                                            "Auto (first placement)",
                                        )
                                        .clicked()
                                    {
                                        clip.preview_track_id = None;
                                    }
                                    for (id, name) in &placements {
                                        if ui
                                            .selectable_label(
                                                clip.preview_track_id == Some(*id),
                                                name,
                                            )
                                            .clicked()
                                        {
                                            clip.preview_track_id = Some(*id);
                                        }
                                    }
                                },
                            );
                        });
                        ui.separator();
                    }
                    let preview_tracks_on = preview_tracks.clone();
                    let preview_tracks_off = preview_tracks.clone();
                    // `clap.note-name` labels (a drum kit's "Kick"/"Snare"),
                    // from whichever track this clip previews through; empty
                    // means the default pitch labels. An instrument's, never a Group's.
                    let note_name_overrides = resolved_id
                        .and_then(|id| {
                            crate::app_midi::destination_handles(tracks, id)
                                .into_iter()
                                .next()
                        })
                        .map(|t| t.note_names_cached())
                        .unwrap_or_default();
                    let mode = modes.entry(midi_id).or_default();
                    let panel_result = piano_roll::draw_panel(
                        ui,
                        clip,
                        meter,
                        &ghosts,
                        playhead_beat,
                        editor_time_map.get(&midi_id).copied().unwrap_or_default(),
                        performed.played_view(midi_id),
                        tempo_bpm,
                        automation_library,
                        &note_name_overrides,
                        low_octave,
                        note_key,
                        project_key,
                        snap_enabled,
                        mode,
                        |note| lit.iter().any(|h| h.is_note_active(note)),
                        move |pitch, vel| {
                            for t in &preview_tracks_on {
                                t.note_on(pitch, vel);
                            }
                        },
                        move |pitch| {
                            for t in &preview_tracks_off {
                                t.note_off(pitch);
                            }
                        },
                    );
                    // A key-column press plays through the same instrument
                    // as the edit previews.
                    let velocity = clip.default_velocity;
                    let mut held = piano_keys_held.remove(&midi_id);
                    crate::app_clip_preview::step_held_piano_key(
                        &mut held,
                        panel_result
                            .held_piano_key
                            .filter(|_| !preview_tracks.is_empty())
                            .map(|pitch| (preview_tracks.clone(), pitch)),
                        |a, b| {
                            a.len() == b.len()
                                && a.iter().zip(b).all(|(x, y)| std::sync::Arc::ptr_eq(x, y))
                        },
                        |ts, pitch| ts.iter().for_each(|t| t.note_on(pitch, velocity)),
                        |ts, pitch| ts.iter().for_each(|t| t.note_off(pitch)),
                    );
                    if let Some(held) = held {
                        piano_keys_held.insert(midi_id, held);
                    }
                    crate::piano_roll::follow_pane_width(ui.ctx(), clip.performance.enabled, pass);
                    if let Some(name) = panel_result.name_committed {
                        renames.push((midi_id, name));
                    }
                    if let Some(name) = panel_result.name_finalized {
                        finalized_renames.push((midi_id, name));
                    }
                    midi_lane_actions.extend(panel_result.automation_actions);
                    if let Some(kind) = panel_result.print {
                        prints.push((midi_id, kind));
                    }
                    if let Some(target) = panel_result.newly_selected_automation_target {
                        ensure_default_midi_clip_automation.push((midi_id, target));
                    }
                });
                // After the panel, so a Name field focused this frame keeps its letters. A
                // Ctrl or Alt chord stays the piano roll's shortcut (`FedKey::chord`).
                let focused = ctx.input(|i| i.focused);
                keys.feed(ctx, keyboard_as_midi_enabled && plays_keys, focused);
                if ctx.input(|i| i.viewport().close_requested()) {
                    close_requested = true;
                }
                // Its own OS window, so the main window's Space check never
                // sees this. Space stops the song, or plays it from the loop
                // range's start, else from this clip's placement
                // (`toggle_clip_play`); Ctrl+Space previews the clip alone.
                if !ctx.egui_wants_keyboard_input() {
                    ctx.input(|i| {
                        if i.key_pressed(egui::Key::Space) {
                            if i.modifiers.command {
                                ctrl_space_pressed_for = Some(midi_id);
                            } else {
                                space_pressed_for = Some(midi_id);
                            }
                        }
                    });
                }
                // Last, so a widget that wants Escape (a note-name field) took it first.
                crate::app_tracks::EditorEscape::report_if_pressed(ctx);
            });

            if close_requested {
                closed_ids.push(midi_id);
            }
        }
        self.computer_keys.keyboard_feed.absorb(keys);
        // A key held in a window that closed, or whose clip is gone, would
        // otherwise ring forever.
        let windows = &mut self.piano_roll_windows;
        windows.keys_held.retain(|id, (tracks, pitch)| {
            let keep = drawn_ids.contains(id) && !closed_ids.contains(id);
            if !keep {
                tracks.iter().for_each(|t| t.note_off(*pitch));
            }
            keep
        });
        // A window opened again starts in Edit.
        windows
            .modes
            .retain(|id, _| drawn_ids.contains(id) && !closed_ids.contains(id));
        // Applied after the loop, via the no-undo-entry path.
        for (id, name) in renames {
            self.live_rename_midi_clip(id, &name);
        }
        for (id, name) in finalized_renames {
            self.finalize_midi_clip_rename(id, &name);
        }
        for (clip_id, output) in generator_outputs {
            // The same viewport now draws the piano roll, at its size.
            if output.edits.iter().any(|e| e.bake) {
                let pane_shown = self
                    .midi_library
                    .iter()
                    .find(|c| c.id == clip_id)
                    .is_some_and(|c| c.performance.enabled);
                ctx.send_viewport_cmd_to(
                    piano_roll_viewport_id(clip_id),
                    egui::ViewportCommand::InnerSize(crate::piano_roll::window_size(pane_shown)),
                );
            }
            self.apply_generator_window_output(clip_id, output);
        }
        self.apply_lane_actions(midi_lane_actions);
        for (midi_id, target) in ensure_default_midi_clip_automation {
            self.ensure_default_midi_clip_automation(midi_id, target);
        }
        for (id, kind) in prints {
            self.print_midi_clip(id, kind);
        }
        for id in closed_ids {
            self.close_piano_roll(id);
        }
        if let Some(id) = ctrl_space_pressed_for {
            self.toggle_clip_preview(id);
        } else if let Some(id) = space_pressed_for {
            self.toggle_clip_play(id);
        }
    }
}
