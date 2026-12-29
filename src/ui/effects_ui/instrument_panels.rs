//! The bundled instruments' own panels: which instrument a plugin id names, panel knob formats and tapers, and `draw_instrument_panel`.

use super::*;

/// The SoundFont Player window's key for `fit_window_on_change`.
pub(super) const SOUNDFONT_FIT_KEY: &str = "soundfont_window_size";

/// The Groovebox window's key for `fit_window_on_change`.
pub(super) const GROOVEBOX_FIT_KEY: &str = "groovebox_window_size";

/// Which bundled instrument (if any) `plugin_id` names — the one place
/// that resolves a plugin id into "this instrument has its own
/// dedicated, Slimphonic-drawn panel (`draw_instrument_panel`'s own
/// dispatch below) instead of relying on a real `clap.gui`." Unlike a
/// hosted third-party synth's Native tab (a genuinely separate
/// embedded window), these have no such window at all -- but they
/// still have a *preferred, non-generic* view, the same shape as
/// Native/Generic conceptually, just drawn in-process instead of
/// embedded.
///
/// Every site that needs this (the wrapper's tab label/window sizing,
/// `draw_instrument_panel`'s own content dispatch, the Drum Kit
/// drag-and-drop check) matches on this one resolved value now,
/// instead of each independently repeating the same three `plugin_id
/// ==` comparisons — consolidated after an adversarial review found
/// four separate copies of the identical check, meaning a fourth
/// bundled dedicated-panel instrument would have needed updating in
/// several places to stay in sync.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum BundledInstrumentKind {
    TriadicSynth,
    Sampler,
    DrumKit,
    /// The Drum Kit's engine with a host-side pattern (`groovebox_ui`).
    Groovebox,
    Luthier,
    /// The Slim Piano: a Grand | Upright | Electric | Harpsichord selector, six knobs and a second row of three for the electric sound.
    Piano,
    /// The Slim Wind Instruments: a row of pills per instrument family, five knobs, Play, a key strip.
    Winds,
    /// The Slim SoundFont Player: a picker over SoundFonts, the file's knobs, switches, keys.
    SoundFont,
}

impl BundledInstrumentKind {
    /// Whether its panel draws the preset bar, which a dropped preset file loads through.
    pub(crate) fn has_preset_bar(self) -> bool {
        !matches!(self, Self::Sampler | Self::Piano | Self::Winds)
    }

    /// Whether a SoundFont dropped on its window is its panel's to load.
    pub(crate) fn takes_sound_fonts(self) -> bool {
        self == Self::SoundFont
    }

    pub(crate) fn from_plugin_id(plugin_id: &str) -> Option<Self> {
        if plugin_id == crate::BUNDLED_TRIADIC_SYNTH_ID {
            Some(Self::TriadicSynth)
        } else if plugin_id == crate::BUNDLED_SAMPLER_ID {
            Some(Self::Sampler)
        } else if plugin_id == crate::BUNDLED_DRUMKIT_ID {
            Some(Self::DrumKit)
        } else if plugin_id == crate::BUNDLED_GROOVEBOX_ID {
            Some(Self::Groovebox)
        } else if plugin_id == crate::BUNDLED_LUTHIER_ID {
            Some(Self::Luthier)
        } else if plugin_id == crate::BUNDLED_PIANO_ID {
            Some(Self::Piano)
        } else if plugin_id == crate::BUNDLED_WINDS_ID {
            Some(Self::Winds)
        } else if plugin_id == crate::BUNDLED_SOUNDFONT_ID {
            Some(Self::SoundFont)
        } else {
            None
        }
    }
}

/// The knob format each of `controls` is drawn with, where its panel
/// declares one (a non-linear knob, and every Luthier knob); `None` for a
/// control drawn linearly or not as a knob. Walks the same dispatch as the
/// editor windows: a bundled panel by `plugin_id`, and for an instrument
/// the ADSR cluster the Sampler, Triadic Synth and generic panels draw
/// once all of `ADSR_PARAM_NAMES` exist. `is_instrument` picks between an
/// instrument's panel and an effect's.
pub(crate) fn panel_knob_formats(
    plugin_id: Option<&str>,
    is_instrument: bool,
    controls: &[effects::EffectControl],
) -> Vec<Option<KnobFormat>> {
    let mut formats: Vec<Option<KnobFormat>> = vec![None; controls.len()];
    let instrument = plugin_id
        .filter(|_| is_instrument)
        .and_then(BundledInstrumentKind::from_plugin_id);
    let effect = plugin_id
        .filter(|_| !is_instrument)
        .and_then(effects::BundledEffectKind::from_plugin_id);
    // Only the bundled panel with an envelope cluster draws one; the
    // generic panel matches nothing by name.
    let draws_adsr_cluster = matches!(instrument, Some(BundledInstrumentKind::Sampler));
    if draws_adsr_cluster {
        let slots = adsr_indices(controls);
        for (slot, index) in slots.into_iter().flatten().enumerate() {
            formats[index] = adsr_cluster_format(slot);
        }
    }
    for (index, (format, control)) in formats.iter_mut().zip(controls).enumerate() {
        let name_cell = control.name();
        let name: &str = &name_cell;
        let declared = match (instrument, effect) {
            (Some(BundledInstrumentKind::TriadicSynth), _) => {
                super::super::triadic_synth_ui::tapered_knob_format(name)
            }
            (Some(BundledInstrumentKind::Luthier), _) => {
                super::super::luthier_ui::knob_format_of(name).map(|f| f(control))
            }
            (Some(BundledInstrumentKind::DrumKit | BundledInstrumentKind::Groovebox), _) => {
                super::super::drumkit_ui::tapered_knob_format(index)
            }
            (Some(BundledInstrumentKind::Piano), _) => {
                super::super::piano_ui::tapered_knob_format(name)
            }
            (Some(BundledInstrumentKind::Winds), _) => {
                super::super::winds_ui::tapered_knob_format(name)
            }
            (Some(BundledInstrumentKind::SoundFont), _) => {
                super::super::soundfont_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Compressor)) => {
                super::super::compressor_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Gate)) => {
                super::super::gate_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Limiter)) => {
                super::super::limiter_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::DeEsser)) => {
                super::super::deesser_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Delay)) => {
                super::super::delay_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Chorus)) => {
                super::super::chorus_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Flanger)) => {
                super::super::flanger_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Phaser)) => {
                super::super::phaser_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::StereoImager)) => {
                super::super::stereo_imager_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Reverb)) => {
                super::super::reverb_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::TransientShaper)) => {
                super::super::transient_shaper_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::Zuiver)) => {
                super::super::zuiver_ui::tapered_knob_format(name)
            }
            (_, Some(effects::BundledEffectKind::ParametricEq)) => {
                super::super::parametric_eq_ui::tapered_knob_format(index)
            }
            _ => None,
        };
        if declared.is_some() {
            *format = declared;
        }
    }
    formats
}

/// Declares every control's knob taper from its panel
/// (`panel_knob_formats`) when a plugin loads, so automation turns the
/// knob, not the raw value, even before the panel is first drawn.
/// Drawing a knob declares the same thing again
/// (`widgets::declare_knob_taper`).
pub(crate) fn seed_control_tapers(
    plugin_id: Option<&str>,
    is_instrument: bool,
    controls: &[effects::EffectControl],
) {
    for (control, format) in
        controls
            .iter()
            .zip(panel_knob_formats(plugin_id, is_instrument, controls))
    {
        control
            .range
            .set_taper(format.map_or(crate::taper::Taper::Linear, KnobFormat::taper));
    }
}

/// What the Groovebox arm of `draw_instrument_panel` reads and reports: the track's
/// pattern in, the panel's edits out (applied after the windows' loop).
pub(crate) struct GrooveboxPanelIo<'a> {
    pub(super) pattern: Option<&'a crate::midi_generator::groovebox::Groovebox>,
    pub(super) transport_playing: bool,
    /// A running Groovebox Play of this track: where it is in the pattern, and its slot.
    pub(super) play: Option<(f32, usize)>,
    pub(super) out: &'a mut Option<super::super::groovebox_ui::GrooveboxOutput>,
    /// The track's name, the header's default for the baked clip's.
    pub(super) track_name: &'a str,
    pub(super) track_id: u64,
    /// The window's bar floor, which its fit to the pattern keeps (`fit_window_on_change`).
    pub(super) bar_floor: f32,
}

/// Picks the dedicated panel for a bundled instrument by exact plugin
/// id (never by name), else the generic panel -- unless `force_generic`
/// (the Generic tab explicitly picked), which always shows the generic
/// raw parameter list regardless of plugin id, the same list a
/// third-party synth's own Generic tab already showed. `drumkit_drag`/
/// `drumkit_drag_resolved` only matter for the Drum Kit arm — see
/// `AppDrag`'s own doc comment. Every *other* arm's drop handling
/// (a sample landing anywhere on its editor loads it the same way
/// dropping on the track's own lane would, CLAP or VST3 alike) is
/// resolved generically one level up, in the per-track loop that calls
/// this — see that loop's own `generic_sample_drops` doc comment.
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_instrument_panel(
    ui: &mut egui::Ui,
    handle: &Arc<InstrumentHandle>,
    track: &Arc<crate::audio::TrackHandle>,
    preset_host: &dyn super::super::preset_ui::PresetHost,
    test_note_held: &mut bool,
    sampler_waveform_cache: &mut super::super::sampler_ui::WaveformCache,
    tempo_bpm: f32,
    meter: crate::time_signature::TimeSignature,
    drumkit_drag: Option<AppDrag<'_>>,
    drumkit_drag_resolved: &mut bool,
    force_generic: bool,
    facts: &PluginFacts,
    sampler_out: &mut super::super::sampler_ui::SamplerPanelOutput,
    groovebox: GrooveboxPanelIo<'_>,
    generic_head: Option<&mut dyn FnMut(&mut egui::Ui)>,
    dropped_sound_font: Option<&std::path::Path>,
) -> GenericHeadActions {
    let kind = (!force_generic)
        .then(|| BundledInstrumentKind::from_plugin_id(handle.plugin_id()))
        .flatten();
    // The key strip a bundled panel carries reports the key the mouse holds, as the Generic tab's.
    let mut held_key = None;
    match kind {
        Some(BundledInstrumentKind::TriadicSynth) => {
            super::super::triadic_synth_ui::draw_triadic_synth_panel(
                ui,
                handle,
                track,
                test_note_held,
                Some(preset_host),
            );
        }
        Some(BundledInstrumentKind::Sampler) => {
            *sampler_out = super::super::sampler_ui::draw_sampler_panel(
                ui,
                handle,
                track,
                sampler_waveform_cache,
                tempo_bpm,
                meter,
            );
        }
        Some(BundledInstrumentKind::DrumKit) => {
            *drumkit_drag_resolved = super::super::drumkit_ui::draw_panel(
                ui,
                handle,
                track,
                drumkit_drag,
                Some(preset_host),
            );
        }
        Some(BundledInstrumentKind::Groovebox) => {
            let Some(pattern) = groovebox.pattern else {
                return GenericHeadActions::default();
            };
            let panel = super::super::groovebox_ui::GrooveboxCtx {
                meter,
                tempo_bpm,
                transport_playing: groovebox.transport_playing,
                play: groovebox.play,
                app_drag: drumkit_drag,
                preset_host: Some(preset_host),
                track_name: groovebox.track_name,
                track_id: groovebox.track_id,
            };
            let out = super::super::groovebox_ui::draw_panel(ui, handle, track, pattern, panel);
            *drumkit_drag_resolved = out.drag_resolved;
            // Rows and Length change the panel's size: fit the window to it.
            let wanted = super::super::groovebox_ui::window_content_size(pattern, meter);
            fit_window_on_change(
                ui,
                GROOVEBOX_FIT_KEY,
                Arc::as_ptr(handle) as usize,
                wanted,
                PanelResize::Fixed,
                groovebox.bar_floor,
            );
            *groovebox.out = Some(out);
        }
        Some(BundledInstrumentKind::Piano) => {
            held_key = super::super::piano_ui::draw_panel(ui, handle, track);
        }
        Some(BundledInstrumentKind::Winds) => {
            held_key = super::super::winds_ui::draw_panel(ui, handle, track);
        }
        Some(BundledInstrumentKind::SoundFont) => {
            let salt = Arc::as_ptr(handle) as usize;
            let drawn = ui.vertical(|ui| {
                super::super::soundfont_ui::draw_panel(
                    ui,
                    handle,
                    track,
                    preset_host,
                    dropped_sound_font,
                )
            });
            held_key = drawn.inner;
            // Knobs and switches come and go with the file: the window follows.
            fit_window_on_change(
                ui,
                SOUNDFONT_FIT_KEY,
                salt,
                drawn.response.rect.size(),
                PanelResize::Fixed,
                MIN_WRAPPER_WIDTH,
            );
        }
        Some(BundledInstrumentKind::Luthier) => {
            let salt = Arc::as_ptr(handle) as usize;
            let readout = track.luthier_readouts();
            if let Some(workshop) = super::super::luthier_ui::draw_luthier_panel(
                ui,
                &handle.controls,
                readout,
                salt,
                Some(preset_host),
            ) {
                // Workshop opens or closes rows: fit the window to the
                // panel's measured size for the new state.
                let content =
                    super::super::luthier_ui::measure_panel_size(&handle.controls, workshop);
                let size = wrapper_window_size(content, MIN_WRAPPER_WIDTH);
                send_wrapper_size(ui.ctx(), size, "the workshop opened or closed");
            }
            // Keep the readouts live while notes sound, even with the
            // transport stopped (live MIDI), as the Sampler's playhead does.
            if readout.is_some_and(|r| r.voices > 0) {
                ui.ctx()
                    .request_repaint_after(std::time::Duration::from_millis(50));
            }
        }
        None => {
            let menu_supported = track
                .with_clap_main_thread(|m| m.context_menu_supported())
                .unwrap_or(false);
            let call_main = |f: &mut dyn FnMut(&mut dyn crate::plugin_gui::NativeGui)| {
                track.with_native_gui_mut(|g| f(g));
            };
            return draw_generic_panel(
                ui,
                &handle.controls,
                None,
                facts,
                Some((track, test_note_held)),
                Some(!track.instrument_readouts().keep_awake()),
                Some(&call_main),
                menu_supported,
                generic_head,
            )
            .head;
        }
    }
    GenericHeadActions {
        held_key,
        ..Default::default()
    }
}

/// Test-only: draws `draw` once headlessly (a panel over probe controls,
/// whose knobs declare their tapers as they draw), then checks every
/// knob it drew against `panel_knob_formats` -- what automation uses
/// before the panel is first opened -- so the two can't drift apart.
#[cfg(test)]
pub(crate) fn assert_drawn_tapers_match_panel_formats(
    plugin_id: &str,
    is_instrument: bool,
    controls: &[effects::EffectControl],
    mut draw: impl FnMut(&mut egui::Ui),
) {
    let ctx = crate::fonts::context();
    let _ = crate::headless_frame::run_frame(&ctx, Default::default(), |ui| {
        egui::CentralPanel::default().show_inside(ui, |ui| draw(ui));
    });
    let formats = panel_knob_formats(Some(plugin_id), is_instrument, controls);
    let mut tapered = 0;
    for (control, format) in controls.iter().zip(formats) {
        let Some(drawn) = control.range.declared_taper() else {
            continue;
        };
        let declared = format.map_or(crate::taper::Taper::Linear, KnobFormat::taper);
        assert_eq!(
            declared, drawn,
            "{plugin_id} '{}': the panel draws a {drawn:?} knob, panel_knob_formats says {declared:?}",
            control.name()
        );
        if drawn != crate::taper::Taper::Linear {
            tapered += 1;
        }
    }
    assert!(
        tapered > 0,
        "{plugin_id}: the probe drew no tapered knob to check"
    );
}
