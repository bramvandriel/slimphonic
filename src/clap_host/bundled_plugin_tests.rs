//! Hosts each bundled plugin through the real CLAP path. The `.clap` files
//! are committed, so a missing one fails rather than skips.

use super::*;

use crate::plugin_host_tests::{bundled, bundled_slot, half_rise, set_control, through};

/// Each latent bundled effect delays an impulse by exactly the latency its slot holds (Zuiver's
/// Modes: `zuiver_hosting_tests`), Mix 0 so only the aligned dry path is heard.
#[test]
fn an_impulse_arrives_after_the_latency_the_slot_holds() {
    let cases: [(&str, &str, f32, bool); 5] = [
        ("slimphonic_flanger", "flanger.clap", 0.0, true), // Style Clean
        ("slimphonic_flanger", "flanger.clap", 2.0, true), // Style Tape
        ("slimphonic_chorus", "chorus.clap", 0.0, false),
        ("slimphonic_phaser", "phaser.clap", 0.0, false),
        ("slimphonic_reverb", "reverb.clap", 0.0, false),
    ];
    for (dir, file, style, latent) in cases {
        let slot = bundled_slot(dir, file, None);
        set_control(&slot, "Mix", 0.0);
        if file == "flanger.clap" {
            set_control(&slot, "Style", style);
        }
        let mut input = vec![0.0f32; 4096];
        input[100] = 0.5;
        let out = through(&slot, &input);
        let onset = half_rise(&out) - 100;
        let held = slot.latency.load(Ordering::Relaxed) as usize;
        assert_eq!(latent, held > 0, "{file}");
        assert_eq!(onset, held, "{file} style {style}");
    }
}

/// Each bundled effect, hosted through the real instantiate path, is an
/// effect (never offered as an instrument slot). The parameter list and order are the
/// golden contract's (`contract_tests`).
#[test]
fn every_bundled_effect_loads_and_exposes_its_declared_parameters() {
    let cases = [
        bundled("slimphonic_parametric_eq", "parametric_eq.clap"),
        bundled("slimphonic_gate", "gate.clap"),
        bundled("slimphonic_compressor", "compressor.clap"),
        bundled("slimphonic_limiter", "limiter.clap"),
        bundled("slimphonic_wummsgeber", "wummsgeber.clap"),
        bundled("slimphonic_saturation", "saturation.clap"),
        bundled("slimphonic_transient_shaper", "transient_shaper.clap"),
        bundled("slimphonic_chorus", "chorus.clap"),
        bundled("slimphonic_flanger", "flanger.clap"),
        bundled("slimphonic_phaser", "phaser.clap"),
        bundled("slimphonic_deesser", "deesser.clap"),
        bundled("slimphonic_zuiver", "zuiver.clap"),
    ];
    for info in cases {
        assert_eq!(
            info.kind(),
            crate::HostedKind::Effect,
            "{} is an effect",
            info.name
        );
        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        // Bram (2026-11-04): an automatic gain is never on by default.
        for c in &controls {
            let lower = c.name().to_lowercase();
            if lower.contains("auto") && (lower.contains("gain") || lower.contains("level")) {
                assert_eq!(
                    c.default(),
                    c.min(),
                    "{}: {} is on by default",
                    info.name,
                    c.name()
                );
            }
        }
    }
}

#[cfg(test)]
mod parametric_eq_hosting_tests {
    use super::*;

    fn find_parametric_eq() -> ClapPluginInfo {
        super::bundled("slimphonic_parametric_eq", "parametric_eq.clap")
    }

    /// `ui/parametric_eq_ui.rs` indexes `controls` by `control_index(band, slot)`,
    /// so the host's control order is the real contract.
    #[test]
    fn controls_follow_the_panels_band_layout() {
        let info = find_parametric_eq();
        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        use crate::ui::parametric_eq_ui::*;
        let slots = [
            (SLOT_TYPE, "Type"),
            (SLOT_FREQ, "Freq"),
            (SLOT_GAIN, "Gain"),
            (SLOT_Q, "Q"),
            (SLOT_SLOPE, "Slope"),
            (SLOT_CHANNEL, "Channel"),
        ];
        assert_eq!(slots.len(), SLOTS_PER_BAND);
        for band in 0..BAND_COUNT {
            for (slot, suffix) in slots {
                let index = control_index(band, slot);
                assert_eq!(
                    &*controls[index].name(),
                    format!("Band {} {suffix}", band + 1),
                    "controls[{index}] (band {}, slot {slot})",
                    band + 1
                );
            }
        }
        assert_eq!(controls.len(), PARAM_COUNT);
        assert_eq!(&*controls[PARAM_OUTPUT_GAIN_INDEX].name(), "Output Gain");
        assert_eq!(&*controls[PARAM_MID_GAIN_INDEX].name(), "Mid Gain");
        assert_eq!(&*controls[PARAM_SIDE_GAIN_INDEX].name(), "Side Gain");
    }

    /// A fresh instance's template: Off / Peaking x4 / High Shelf / Off (bands 1 and 7 wait
    /// as a 20 Hz high-pass and a 20 kHz low-pass, Bram 2026-11-05).
    #[test]
    fn bands_default_to_the_users_own_starting_template() {
        let info = find_parametric_eq();
        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        // FILTER_KIND_ORDER: LowPass=1, HighPass=2, BandPass=3, Notch=4,
        // Peaking=5, LowShelf=6, HighShelf=7.
        let expected_type_param_value = [0.0, 5.0, 5.0, 5.0, 5.0, 7.0, 0.0];
        for (band, &expected) in expected_type_param_value.iter().enumerate() {
            let type_control = &controls[crate::ui::parametric_eq_ui::control_index(band, 0)];
            assert_eq!(&*type_control.name(), format!("Band {} Type", band + 1));
            assert_eq!(
                type_control.default(),
                expected,
                "Band {}'s own default Type param value",
                band + 1
            );
            assert_eq!(
                type_control.value.get(),
                expected,
                "Band {}'s own live Type value on a fresh instance",
                band + 1
            );
        }
    }

    /// A dry-bypassed EQ isn't processed, yet its slot's curve follows a
    /// band edit: the bypassed visit flushes the change to the plugin
    /// (`Effect::deliver_pending_params`), the flush marks its curve, and
    /// the per-frame attention service re-renders it, once.
    #[test]
    fn a_bypassed_eqs_curve_follows_a_band_edit() {
        use crate::effects::{EffectChain, EffectSlot};
        use crate::plugin_source::PluginSource;
        let info = find_parametric_eq();
        let (effect, controls) = instantiate(&info, 48_000, 512).expect("hosts");
        let gain = controls
            .iter()
            .find(|c| c.has_name("Band 3 Gain"))
            .expect("Band 3 Gain")
            .clone();
        let slot = EffectSlot::new(
            "EQ".to_string(),
            PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            controls,
            effect,
            None,
        );
        let chain = EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        let now = std::time::Instant::now();
        let curve = |pass: u64| {
            slot.with_clap_main_thread(|main| {
                let view = main
                    .mini_curve(pass, 64, now)
                    .expect("the EQ offers a curve");
                let values = view.curves().next().expect("one curve").1.to_vec();
                (values, main.mini_curve_for_test().unwrap().1)
            })
            .expect("a CLAP main-thread half")
        };
        let block = || {
            let mut buffer = vec![0.0f32; 512 * 2];
            let mut no_sidechain = |_: u64, _: &mut Vec<f32>| None;
            chain.process(
                &mut buffer,
                2,
                48_000,
                &crate::instrument::TransportInfo::default(),
                0,
                crate::effects::InputLateness::NONE,
                &mut Vec::new(),
                &mut no_sidechain,
            );
        };
        let service = || {
            for _ in 0..2 {
                let bits = slot.readouts.take_attention();
                slot.with_native_gui_mut(|gui| gui.service_attention(bits));
            }
        };
        let (flat, renders) = curve(1);
        assert_eq!(renders, 1);

        slot.set_bypassed(true);
        assert!(slot.passes_dry(), "the EQ has no bypass param of its own");
        gain.value.set(9.0);
        block();
        service();
        let (boosted, renders) = curve(2);
        assert_eq!(renders, 2, "rendered again for the edit");
        assert_ne!(boosted, flat, "the bypassed band edit is in the curve");

        block();
        service();
        assert_eq!(curve(3).1, 2, "no edit, no render");
    }
}

/// Hosts the bundled Gate through the real path; skips if not built.
#[cfg(test)]
mod gate_hosting_tests {
    use super::*;

    fn find_gate() -> ClapPluginInfo {
        super::bundled("slimphonic_gate", "gate.clap")
    }

    /// The gate must follow the sidechain port, not the main buffer:
    /// quiet main + loud sidechain opens it, loud main + quiet sidechain
    /// closes it.
    #[test]
    fn external_sidechain_drives_gating_off_the_second_port_not_the_main_one() {
        let info = find_gate();
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        assert!(
            effect
                .as_any_mut()
                .downcast_mut::<ClapEffect>()
                .unwrap()
                .has_sidechain_port(),
            "Slim Gate declares a second input port — the host must see it"
        );
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.has_name(name))
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Threshold", -30.0);
        set("Attack", 0.1);
        set("Release", 10.0);
        set("Hold", 0.0);
        set("Range", 80.0);
        set("Sidechain", 1.0);

        let mut main = vec![0.0f32; 512 * 2];
        let mut sidechain = vec![0.0f32; 512 * 2];

        // Quiet main, loud sidechain: the detector reads the sidechain,
        // so the gate should open and pass the quiet main through
        // close to unattenuated once it settles.
        let mut quiet_main_out = 0.0f32;
        for _ in 0..50 {
            main.fill(0.05);
            sidechain.fill(0.8);
            effect.process_with_sidechain(&mut main, Some(&sidechain), 2, sample_rate);
            quiet_main_out = main[0];
        }
        assert!(quiet_main_out.abs() > 0.03, "expected a loud sidechain to open the gate even though main is quiet, got {quiet_main_out}");

        // Loud main, quiet sidechain: must close.
        let mut loud_main_out = 0.0f32;
        for _ in 0..400 {
            main.fill(0.8);
            sidechain.fill(0.001);
            effect.process_with_sidechain(&mut main, Some(&sidechain), 2, sample_rate);
            loud_main_out = main[0];
        }
        assert!(loud_main_out.abs() < 0.1, "expected a quiet sidechain to close the gate even though main is loud, got {loud_main_out}");
    }
}

/// Hosts the bundled Compressor through the real path.
#[cfg(test)]
mod compressor_hosting_tests {
    use super::*;

    fn find_compressor() -> ClapPluginInfo {
        super::bundled("slimphonic_compressor", "compressor.clap")
    }

    /// The meter's detector level and makeup reach the readouts after a
    /// process, for the panel's level dot and "auto" readout.
    #[test]
    fn the_readouts_get_the_input_level_and_the_makeup() {
        let info = find_compressor();
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.has_name(name))
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Threshold", -30.0);
        set("Amount", 75.0);
        let mut block = vec![0.0f32; 512 * 2];
        let mut frame = 0usize;
        for _ in 0..200 {
            for pair in block.chunks_mut(2) {
                let s = 0.5 * (std::f32::consts::TAU * 1000.0 * frame as f32 / 48_000.0).sin();
                pair.fill(s);
                frame += 1;
            }
            effect.process(&mut block, 2, sample_rate);
        }
        let readouts = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .unwrap()
            .readouts();
        let level = readouts
            .input_level_db()
            .expect("the Compressor reports its level");
        let sine_rms_db = 20.0 * (0.5f32 / std::f32::consts::SQRT_2).log10();
        assert!(
            (level - sine_rms_db).abs() < 0.5,
            "level {level} vs {sine_rms_db}"
        );
        let makeup = readouts
            .makeup_db()
            .expect("the Compressor reports its makeup");
        assert!(makeup > 1.0, "makeup {makeup}");
    }
}

/// Hosts the bundled Limiter through the real path.
#[cfg(test)]
mod limiter_hosting_tests {
    use super::*;

    fn find_limiter() -> ClapPluginInfo {
        super::bundled("slimphonic_limiter", "limiter.clap")
    }

    #[test]
    fn delta_monitor_reports_only_the_removed_signal() {
        let info = find_limiter();
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.has_name(name))
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Ceiling", -6.0);
        set("Release", 5.0);
        set("Lookahead", 0.0);
        set("True Peak", 0.0);
        set("Delta Monitor", 1.0);

        let mut block = vec![0.0f32; 512 * 2];
        let mut last_delta = 0.0f32;
        for _ in 0..50 {
            block.fill(0.9);
            effect.process(&mut block, 2, sample_rate);
            last_delta = block[0];
        }
        assert!(last_delta.abs() > 0.01, "expected a meaningfully reduced signal's delta to be clearly nonzero once settled, got {last_delta}");
    }
}

#[cfg(test)]
mod drumkit_hosting_tests {
    use super::*;

    fn find_drum_kit() -> ClapPluginInfo {
        super::bundled("slimphonic_drumkit", "drumkit.clap")
    }

    fn temp_wav(name: &str, sample_rate: u32, frames: usize) -> std::path::PathBuf {
        let path = std::env::temp_dir().join(format!(
            "slimphonic_drumkit_test_{name}_{}.wav",
            std::process::id()
        ));
        // A constant tone, so "stopped" is distinguishable from "finished".
        let interleaved: Vec<f32> = (0..frames * 2)
            .map(|i| if i % 2 == 0 { 0.5 } else { -0.5 })
            .collect();
        wav_writer::write_wav_f32(&path, 2, sample_rate, &interleaved)
            .expect("write_wav_f32 failed");
        path
    }

    #[test]
    fn discovers_and_hosts_the_real_drum_kit() {
        let info = find_drum_kit();
        assert_eq!(
            info.kind(),
            crate::HostedKind::Instrument,
            "a drum kit is an instrument — it must offer to load onto a track's instrument slot"
        );

        let (_instrument, controls) = instantiate_instrument(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        // 16 pads x (Volume, Pan, Tune, Choke Group, Mode and the
        // envelope's eight) + Glue + Warmth + Transients.
        assert_eq!(
            controls.len(),
            211,
            "expected 211 total parameters, got {}: {:?}",
            controls.len(),
            controls.iter().map(|c| c.name()).collect::<Vec<_>>()
        );
        assert!(controls.iter().any(|c| c.has_name("Pad 1 Volume")));
        assert!(controls.iter().any(|c| c.has_name("Pad 16 Choke Group")));
        assert!(controls.iter().any(|c| c.has_name("Glue")));
        assert!(controls.iter().any(|c| c.has_name("Warmth")));
        let transients = controls.last().unwrap();
        assert!(transients.has_name("Transients"), "appended last");
        assert_eq!(
            (transients.min(), transients.max(), transients.default()),
            (0.0, 100.0, 50.0)
        );
        assert_eq!(transients.value.get(), 50.0, "neutral by default");
        assert!(controls
            .iter()
            .any(|c| c.has_name("Pad 16 Release Tension")));
        assert!(controls.iter().any(|c| c.has_name("Pad 16 Mode")));
    }

    #[test]
    fn a_fresh_kit_names_no_pad() {
        let info = find_drum_kit();
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512).expect("hosting should succeed");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("the Drum Kit hosts through ClapInstrument");
        let names = clap_instrument.main_thread_mut().unwrap().note_names();
        assert!(
            names.is_empty(),
            "empty, unrenamed pads leave the piano roll's labels alone: {names:?}"
        );
    }

    #[test]
    fn loading_a_sample_updates_that_pads_own_note_name() {
        let info = find_drum_kit();
        let (mut instrument, _controls) =
            instantiate_instrument(&info, 48_000, 512).expect("hosting should succeed");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("the Drum Kit hosts through ClapInstrument");

        let wav = temp_wav("note_name", 48_000, 4800);
        let expected_stem = wav.file_stem().unwrap().to_string_lossy().into_owned();
        assert!(
            clap_instrument
                .main_thread_mut()
                .unwrap()
                .load_drum_pad(2, &wav.display().to_string()),
            "load_drum_pad should succeed for a real WAV file"
        );
        let main = clap_instrument.main_thread_mut().unwrap();
        let names = main.note_names();
        assert_eq!(names.len(), 1, "only the loaded pad is named: {names:?}");
        assert_eq!(
            names[0].key, 38,
            "pad 3 triggers on MIDI note 38 (pad 1 = 36, MPC-style)"
        );
        assert_eq!(names[0].name, expected_stem);

        // A rename replaces the list the host caches, exactly as typed.
        assert!(main.set_drum_pad_name(5, "6"));
        let names = main.note_names();
        assert_eq!(
            crate::midi_clip::note_name_override(41, &names),
            Some("6"),
            "a pad renamed to a number keeps just that number"
        );

        // Clear drops the loaded pad (and the renamed one) from the list.
        assert!(main.clear_drum_pad(2));
        assert!(main.clear_drum_pad(5));
        assert!(main.note_names().is_empty());

        std::fs::remove_file(&wav).ok();
    }

    /// The committed Sampler names nothing in Playback mode and, in Slicer mode, the key of
    /// each slice: a constant sample has no onsets, so one slice, "Slice 1" on C3 (48).
    #[test]
    fn the_sampler_names_its_slice_keys_in_slicer_mode_only() {
        let info = super::bundled("slimphonic_sampler", "sampler.clap");
        let (mut instrument, controls) =
            instantiate_instrument(&info, 48_000, 512).expect("hosting should succeed");
        let buffer = crate::audio::AudioBuffer {
            samples: vec![0.25f32; 48_000 * 2],
            frames: 48_000,
        };
        fn main(instrument: &mut Box<dyn crate::instrument::Instrument>) -> &mut ClapMainThread {
            instrument
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .expect("the Sampler hosts through ClapInstrument")
                .main_thread_mut()
                .unwrap()
        }
        assert!(main(&mut instrument).load_sample(&buffer));
        assert!(
            main(&mut instrument).note_names().is_empty(),
            "Playback mode"
        );

        controls
            .iter()
            .find(|c| c.has_name("Mode"))
            .expect("a Mode control")
            .value
            .set(1.0);
        render_block(instrument.as_mut());
        assert!(main(&mut instrument).run_requested_main_thread_callback());
        let names = main(&mut instrument).note_names();
        assert_eq!(names.len(), 1, "{names:?}");
        assert_eq!((names[0].key, names[0].name.as_str()), (48, "Slice 1"));
    }

    /// A Drum Kit at 48 kHz with `wav` on pad 1 and `params` (by name)
    /// set.
    fn kit_with_pad_1(
        wav: &std::path::Path,
        params: &[(&str, f32)],
    ) -> Box<dyn crate::instrument::Instrument> {
        let (mut instrument, controls) =
            instantiate_instrument(&find_drum_kit(), 48_000, 512).expect("hosting should succeed");
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("the Drum Kit hosts through ClapInstrument");
        let main = clap_instrument.main_thread_mut().unwrap();
        assert!(main.load_drum_pad(0, &wav.display().to_string()));
        main.wait_for_sounds();
        for (name, value) in params {
            controls
                .iter()
                .find(|c| c.has_name(name))
                .unwrap_or_else(|| panic!("{name} control"))
                .value
                .set(*value);
        }
        instrument
    }

    fn still_transport() -> crate::instrument::TransportInfo {
        crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: false,
            song_pos_beats: 0.0,
            ..Default::default()
        }
    }

    /// One interleaved stereo 512-frame block.
    fn render_block(instrument: &mut dyn crate::instrument::Instrument) -> Vec<f32> {
        let mut buf = vec![0.0f32; 512 * 2];
        instrument.render(&mut buf, 2, 48_000, 1.0, 1.0, &still_transport());
        buf
    }

    /// `note_on_at`'s offset must reach the plugin as the event's own
    /// `time`: the hit comes out at that offset plus the latency the kit
    /// reports (the bus's Transients lookahead), silent before it.
    #[test]
    fn a_note_on_with_a_sample_offset_starts_sounding_at_that_offset() {
        let wav = temp_wav("offset", 48_000, 48_000);
        let mut instrument = kit_with_pad_1(&wav, &[]);
        let latency = latency_of(instrument.as_mut()) as usize;
        assert_eq!(latency, 72);
        instrument.note_on_at(36, 127, 0, 200, false);
        let buf = render_block(instrument.as_mut());
        let heard = 200 + latency;
        let before = buf[..heard * 2].iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        let after = buf[heard * 2..].iter().fold(0.0f32, |m, &s| m.max(s.abs()));
        assert!(
            before == 0.0,
            "nothing should sound before the offset plus the latency, got peak {before}"
        );
        assert!(
            after > 0.1,
            "the pad should sound from the offset plus the latency on, got peak {after}"
        );
        std::fs::remove_file(&wav).ok();
    }

    /// What the kit reports through `clap.latency`.
    fn latency_of(instrument: &mut dyn crate::instrument::Instrument) -> u32 {
        let clap_instrument = instrument
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .expect("the Drum Kit hosts through ClapInstrument");
        crate::plugin_gui::NativeGui::query_latency(clap_instrument.main_thread_mut().unwrap())
    }

    /// The bus's Transients lookahead (1.5 ms) is reported through
    /// `clap.latency` at each rate, the value delay compensation reads.
    #[test]
    fn hosted_kit_reports_its_transients_lookahead_as_latency() {
        for (sample_rate, expected) in [(48_000u32, 72u32), (96_000, 144)] {
            let (mut instrument, _controls) =
                instantiate_instrument(&find_drum_kit(), sample_rate, 512)
                    .expect("hosting should succeed");
            assert_eq!(
                latency_of(instrument.as_mut()),
                expected,
                "at {sample_rate} Hz"
            );
        }
    }

    /// Loading the kit onto a track puts its latency where the engine's
    /// delay compensation reads it (`TrackHandle::instrument_latency`,
    /// summed into the track's own latency in `audio::plan_routing`).
    #[test]
    fn a_track_with_the_kit_carries_its_latency() {
        let (instrument, _controls) =
            instantiate_instrument(&find_drum_kit(), 48_000, 512).expect("hosting should succeed");
        let track = crate::audio::TrackHandle::new(1);
        assert_eq!(track.instrument_latency(), 0);
        track.set_instrument(Some(instrument));
        assert_eq!(track.instrument_latency(), 72);
        track.set_instrument(None);
        assert_eq!(track.instrument_latency(), 0);
    }

    #[test]
    fn the_bus_at_its_extremes_never_produces_non_finite_output() {
        let wav = temp_wav("glue_warmth", 48_000, 4800);
        for transients in [0.0, 100.0] {
            let bus = [
                ("Glue", 100.0),
                ("Transients", transients),
                ("Warmth", 100.0),
            ];
            let mut instrument = kit_with_pad_1(&wav, &bus);
            instrument.note_on(36, 127);
            for _ in 0..10 {
                let buf = render_block(instrument.as_mut());
                assert!(
                    buf.iter().all(|s| s.is_finite()),
                    "Glue and Warmth at 100%, Transients at {transients}%: non-finite output"
                );
            }
        }
        std::fs::remove_file(&wav).ok();
    }
}

/// Hosts the bundled Wummsgeber through the real path.
#[cfg(test)]
mod wummsgeber_hosting_tests {
    use super::*;

    fn find_wummsgeber() -> ClapPluginInfo {
        super::bundled("slimphonic_wummsgeber", "wummsgeber.clap")
    }

    /// The retired params stay gone, and the shape defaults to the core's
    /// own default shape.
    #[test]
    fn the_shape_defaults_to_the_cores_default_shape() {
        let info = find_wummsgeber();
        let (_effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        for gone in ["Depth", "Output Gain"] {
            assert!(!controls.iter().any(|c| c.has_name(gone)), "{gone} is gone");
        }
        let value = |name: &str| {
            controls
                .iter()
                .find(|c| c.has_name(name))
                .map(|c| c.value.get())
        };
        for (slot, &(time, level, tension)) in wummsgeber_core::DEFAULT_SHAPE.iter().enumerate() {
            let n = slot + 1;
            assert_eq!(value(&format!("Shape Point {n} Time")), Some(time));
            assert_eq!(value(&format!("Shape Point {n} Level")), Some(level));
            assert_eq!(value(&format!("Shape Point {n} Tension")), Some(tension));
        }
        assert_eq!(
            value("Shape Points"),
            Some(wummsgeber_core::DEFAULT_SHAPE.len() as f32)
        );
    }

    /// Instantiates the Wummsgeber at 48 kHz with Rate 1/4 (one beat per
    /// cycle at 120 bpm) and Mix 12 dB, plus a setter for its controls.
    fn hosted() -> (Box<dyn Effect>, Vec<crate::effects::EffectControl>) {
        let info = find_wummsgeber();
        let (effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        set(&controls, "Rate", 2.0);
        set(&controls, "Mix", 12.0);
        (effect, controls)
    }

    fn set(controls: &[crate::effects::EffectControl], name: &str, v: f32) {
        controls
            .iter()
            .find(|c| c.has_name(name))
            .unwrap_or_else(|| panic!("no control {name}"))
            .value
            .set(v)
    }

    /// Sets the shape to `points` `(time, level, tension)`.
    fn set_shape(controls: &[crate::effects::EffectControl], points: &[(f32, f32, f32)]) {
        for (slot, &(time, level, tension)) in points.iter().enumerate() {
            let n = slot + 1;
            set(controls, &format!("Shape Point {n} Time"), time);
            set(controls, &format!("Shape Point {n} Level"), level);
            set(controls, &format!("Shape Point {n} Tension"), tension);
        }
        set(controls, "Shape Points", points.len() as f32);
    }

    /// Frame 350 (~7 ms into a block): past the plugin's ~1 ms gain
    /// smoother.
    const READ_FRAME: usize = 350;

    /// Plays one block from `start_beats` (a one-beat cycle, so beats are
    /// phase) and returns the applied gain at `READ_FRAME` with that
    /// frame's phase: a constant loud input makes the output the gain.
    fn gain_at(effect: &mut Box<dyn Effect>, start_beats: f64) -> (f32, f32) {
        let beats_per_frame = 2.0 / 48_000.0; // 120 bpm
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: true,
            song_pos_beats: start_beats,
            ..Default::default()
        };
        effect.set_transport(&transport, 0);
        let mut block = vec![1.0f32; 512 * 2];
        effect.process(&mut block, 2, 48_000);
        let read_beats = start_beats + READ_FRAME as f64 * beats_per_frame;
        (block[READ_FRAME * 2], read_beats.fract() as f32)
    }

    /// What the core computes for `points` at `phase`, at the same Mix.
    fn expected_gain(points: &[(f32, f32, f32)], phase: f32) -> f32 {
        let mut engine = wummsgeber_core::WummsgeberEngine::new();
        engine.mix_db = 12.0;
        engine.set_points(points);
        engine.gain_linear_at_phase(phase)
    }

    /// Full depth at the cycle start, a straight rise to unity by 70 %, back down at the very end
    /// (the ends share one level).
    const SHAPE: [(f32, f32, f32); 4] = [
        (0.0, 0.0, 0.0),
        (0.7, 100.0, 0.0),
        (0.99, 100.0, 0.0),
        (1.0, 0.0, 0.0),
    ];

    /// The ducking envelope must follow song position and repeat every
    /// cycle.
    #[test]
    fn envelope_follows_song_position_and_repeats_every_cycle() {
        let (mut effect, controls) = hosted();
        set_shape(&controls, &SHAPE);
        let mut read = |start: f64| {
            let (gain, phase) = gain_at(&mut effect, start);
            let expected = expected_gain(&SHAPE, phase);
            assert!(
                (gain - expected).abs() < 0.01,
                "phase {phase}: gain {gain}, expected {expected}"
            );
            gain
        };
        let full = 10f32.powf(-12.0 / 20.0);
        let at_start = read(0.0);
        assert!(
            (at_start - full).abs() < 0.02,
            "full reduction on the beat: {at_start}"
        );
        let at_mid = read(0.35);
        assert!(
            at_mid > at_start + 0.1 && at_mid < 0.9,
            "partway up: {at_mid}"
        );
        let at_recovered = read(0.9);
        assert!(
            (at_recovered - 1.0).abs() < 1e-3,
            "recovered: {at_recovered}"
        );
        let at_next_cycle = read(3.0);
        assert!(
            (at_next_cycle - at_start).abs() < 1e-3,
            "the envelope repeats: {at_next_cycle}"
        );

        // The envelope-phase readout the panel's cycle view follows: the
        // last block started at beat 3.0, so a one-beat cycle (24,000
        // samples at 120 bpm) is one 512-frame block past its start.
        let clap_effect = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a hosted CLAP effect must downcast back to ClapEffect");
        // Outside a chain nothing stamps it, so the host's pre-stamp copy
        // is read through the plugin's extension.
        let ext = clap_effect
            .core
            .envelope_phase_ext
            .expect("Slim Wummsgeber must implement com.slimphonic.envelope.phase");
        let mut reading = ClapEnvelopePhase::default();
        assert!(unsafe { ((*ext).get)(clap_effect.core.plugin_ptr, &mut reading) });
        let (phase, cycle_samples) = (reading.phase, reading.cycle_samples);
        assert!(
            (cycle_samples - 24_000.0).abs() < 1.0,
            "cycle length {cycle_samples}"
        );
        let block_beats = 512.0 / 48_000.0 * 2.0;
        assert!(
            (phase - block_beats).abs() < 1e-3,
            "phase {phase}, expected ~{block_beats}"
        );
    }

    /// A block with the transport stopped (unducked), then playing from a position, stopped
    /// again and playing from another: the gain follows the phase of the song position each time.
    #[test]
    fn the_gain_follows_the_song_position_from_a_stop_and_after_another() {
        let (mut effect, controls) = hosted();
        set_shape(&controls, &SHAPE);
        let mut gains = Vec::new();
        for start in [0.37, 2.81] {
            effect.set_transport(&crate::instrument::TransportInfo::default(), 0);
            let mut stopped = vec![1.0f32; 512 * 2];
            effect.process(&mut stopped, 2, 48_000);
            assert!(
                (stopped[511 * 2] - 1.0).abs() < 1e-4,
                "stopped, not unducked"
            );
            let (gain, phase) = gain_at(&mut effect, start);
            gains.push((gain - expected_gain(&SHAPE, phase)).abs());
        }
        assert!(gains.iter().all(|d| *d < 0.01), "{gains:?}");
    }

    /// Through an effect chain with a spectrum tap, each block's phase is
    /// published with the tap's frame count after that block, so the
    /// panel can place every tapped frame on the cycle.
    #[test]
    fn the_phase_is_stamped_with_the_taps_frame_count() {
        use crate::effects::{EffectChain, EffectSlot, SpectrumTap, TapLayout};
        use crate::plugin_source::PluginSource;
        let (effect, controls) = hosted();
        let tap = SpectrumTap::new(TapLayout::Sidechain);
        let slot = EffectSlot::new(
            "Wummsgeber".to_string(),
            PluginSource::Ladspa {
                path: std::path::PathBuf::new(),
                index: 0,
            },
            controls,
            effect,
            Some(tap.clone()),
        );
        let chain = EffectChain::new();
        chain.edit(|slots| slots.push(slot.clone()));
        let mut scratch = Vec::new();
        let mut buffer = vec![0.1f32; 512 * 2];
        let mut no_sidechain = |_: u64, _: &mut Vec<f32>| None;
        let mut last = 0;
        for block in 1..=5u64 {
            let transport = crate::instrument::TransportInfo {
                tempo_bpm: 120.0,
                time_sig_num: 4,
                time_sig_den: 4,
                playing: true,
                song_pos_beats: block as f64 * 0.5,
                ..Default::default()
            };
            chain.process(
                &mut buffer,
                2,
                48_000,
                &transport,
                0,
                crate::effects::InputLateness::NONE,
                &mut scratch,
                &mut no_sidechain,
            );
            let reading = slot.readouts.envelope_phase().expect("published");
            assert_eq!(reading.frames, block * 512, "block {block}");
            assert_eq!(reading.frames, tap.frames_pushed());
            assert!(reading.frames > last);
            last = reading.frames;
        }
        // The panel's mapping: the newest frame sits at the reported phase.
        let slice = tap.read_since(0, 100_000);
        assert_eq!(slice.newest_stamp, reading_frames(&slot));
    }

    fn reading_frames(slot: &crate::effects::EffectSlot) -> u64 {
        slot.readouts.envelope_phase().unwrap().frames
    }

    /// Audio trigger mode must follow the sidechain input, not song
    /// position (set to an arbitrary non-zero value to catch a
    /// regression), and pass unity between hits even though the default
    /// shape ends ducked.
    #[test]
    fn audio_trigger_mode_ducks_off_the_sidechain_input_not_song_position() {
        let (mut effect, controls) = hosted();
        assert!(
            effect
                .as_any_mut()
                .downcast_mut::<ClapEffect>()
                .unwrap()
                .has_sidechain_port(),
            "Slim Wummsgeber declares a second input port — the host must see it"
        );
        set(&controls, "Trigger Mode", 1.0); // Audio
        set(&controls, "Sensitivity", -20.0);
        set(&controls, "Smooth", 1.0);
        set(&controls, "Retrigger Guard", 10.0);

        // Arbitrary, deliberately non-zero and never varied — Audio
        // mode must ignore this entirely.
        let transport = crate::instrument::TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            playing: true,
            song_pos_beats: 37.5,
            ..Default::default()
        };
        effect.set_transport(&transport, 0);

        let frame_count = 64;
        let quiet_sidechain = vec![0.0f32; frame_count * 2];
        let loud_sidechain = vec![0.9f32; frame_count * 2];

        // No transient yet: unity gain.
        let mut main = vec![0.6f32; frame_count * 2];
        effect.process_with_sidechain(&mut main, Some(&quiet_sidechain), 2, 48_000);
        assert!(
            (main[0] - 0.6).abs() < 0.02,
            "expected unity gain before any sidechain transient, got {}",
            main[0]
        );

        // Feed a loud sidechain burst until the detector fires and the
        // duck actually kicks in on the main signal.
        let mut ducked = false;
        for _ in 0..200 {
            main.fill(0.6);
            effect.process_with_sidechain(&mut main, Some(&loud_sidechain), 2, 48_000);
            if main[0] < 0.6 * 0.9 {
                ducked = true;
                break;
            }
        }
        assert!(
            ducked,
            "expected a loud sidechain burst to eventually trigger and duck the main signal"
        );

        // Once the one-beat cycle (24,000 frames) has played out with no
        // new hit (plus the gain smoother's settling), the signal passes
        // untouched again.
        for _ in 0..(24_000 / frame_count + 20) {
            main.fill(0.6);
            effect.process_with_sidechain(&mut main, Some(&quiet_sidechain), 2, 48_000);
        }
        assert!(
            (main[frame_count * 2 - 1] - 0.6).abs() < 1e-3,
            "unity after the cycle, got {}",
            main[frame_count * 2 - 1]
        );
    }
}

/// Hosts the bundled Saturation through the real path.
#[cfg(test)]
mod saturation_hosting_tests {
    use super::*;

    fn find_saturation() -> ClapPluginInfo {
        super::bundled("slimphonic_saturation", "saturation.clap")
    }

    /// High Drive on Digital Clip must change the signal and stay finite.
    #[test]
    fn hosted_plugin_processes_audio_without_producing_non_finite_output() {
        let info = find_saturation();
        let sample_rate = 48_000u32;
        let (mut effect, controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let set = |name: &str, v: f32| {
            controls
                .iter()
                .find(|c| c.has_name(name))
                .unwrap_or_else(|| panic!("no control {name}"))
                .value
                .set(v)
        };
        set("Character", 4.0); // Digital Clip
        set("Drive", 20.0);
        set("Mix", 100.0);

        let mut block: Vec<f32> = (0..1024).map(|i| (i as f32 * 0.05).sin() * 0.5).collect();
        let original = block.clone();
        effect.process(&mut block, 2, sample_rate);
        assert!(
            block.iter().all(|s| s.is_finite()),
            "hosted plugin produced non-finite output"
        );
        let changed = block
            .iter()
            .zip(original.iter())
            .any(|(a, b)| (a - b).abs() > 1e-4);
        assert!(
            changed,
            "expected high-drive Digital Clip at 100% mix to audibly change the signal"
        );
    }

    /// `clap.latency` end to end: playback reports the 2x oversampler's latency.
    #[test]
    fn hosted_plugin_reports_latency_through_the_real_host_path() {
        let info = find_saturation();
        let sample_rate = 48_000u32;
        let (mut effect, _controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let mut dummy = vec![0.0f32; 256];
        effect.process(&mut dummy, 2, sample_rate);
        let clap_effect = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("Saturation is a real ClapEffect");
        let latency = crate::plugin_gui::NativeGui::query_latency(
            clap_effect
                .main_thread_mut()
                .expect("not taken in this test"),
        );
        assert_eq!(latency, waveshaping::Oversampler2x::latency_samples());
    }
}

/// Hosts the bundled Transient Shaper through the real path.
#[cfg(test)]
mod transient_shaper_hosting_tests {
    use super::*;

    fn find_shaper() -> ClapPluginInfo {
        super::bundled("slimphonic_transient_shaper", "transient_shaper.clap")
    }

    /// The 1.5 ms lookahead is reported through `clap.latency` (72 samples at 48 kHz), the
    /// value the engine's delay compensation reads to line the track up.
    #[test]
    fn hosted_plugin_reports_its_lookahead_as_latency() {
        let info = find_shaper();
        for (sample_rate, expected) in [(48_000u32, 72u32), (96_000, 144)] {
            let (mut effect, _controls) = instantiate(&info, sample_rate, 512)
                .expect("hosting our own plugin through our own host must succeed");
            let mut dummy = vec![0.0f32; 256];
            effect.process(&mut dummy, 2, sample_rate);
            let clap_effect = effect
                .as_any_mut()
                .downcast_mut::<ClapEffect>()
                .expect("Transient Shaper is a real ClapEffect");
            let latency = crate::plugin_gui::NativeGui::query_latency(
                clap_effect
                    .main_thread_mut()
                    .expect("not taken in this test"),
            );
            assert_eq!(latency, expected, "at {sample_rate} Hz");
        }
    }

    /// Untouched, the plugin is a pure delay: an impulse comes out at the reported latency, in
    /// both channels.
    #[test]
    fn an_impulse_arrives_after_the_reported_latency() {
        let info = find_shaper();
        let sample_rate = 48_000u32;
        let (mut effect, _controls) = instantiate(&info, sample_rate, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let frames = 512usize;
        let mut block = vec![0.0f32; frames * 2];
        block[0] = 0.5;
        block[1] = 0.5;
        effect.process(&mut block, 2, sample_rate);
        assert!(block.iter().all(|s| s.is_finite()));
        let peak_frame = (0..frames)
            .max_by(|&a, &b| block[a * 2].abs().total_cmp(&block[b * 2].abs()))
            .unwrap();
        assert_eq!(peak_frame, 72);
        assert!((block[72 * 2] - 0.5).abs() < 0.05, "{}", block[72 * 2]);
        assert!((block[72 * 2 + 1] - 0.5).abs() < 0.05);
    }

    /// The 14 controls come in the plan's order and the generic panel's text for each is the
    /// plugin's own.
    #[test]
    fn controls_carry_their_value_texts() {
        let info = find_shaper();
        let (mut effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let order = [
            "Transient gain",
            "Tail gain",
            "Sensitivity",
            "Transient length",
            "Tail length",
            "Bite ↔ Round",
            "Drop ↔ Fade",
            "Low band freq",
            "Low band share",
            "Drive",
            "Mix",
            "Output",
            "Ceiling",
        ];
        assert_eq!(controls.len(), order.len());
        for (control, name) in controls.iter().zip(order) {
            assert!(control.has_name(name), "{name} is out of order");
        }
        let clap_effect = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("Transient Shaper is a real ClapEffect");
        let main = clap_effect
            .main_thread_mut()
            .expect("not taken in this test");
        let mut text = |index: usize, v: f32| main.param_text(index, v);
        assert_eq!(text(0, 50.0).as_deref(), Some("+50%"));
        assert_eq!(text(1, -25.0).as_deref(), Some("-25%"));
        assert_eq!(text(2, 40.0).as_deref(), Some("40%"));
        assert_eq!(text(3, 3.0).as_deref(), Some("3.0 ms"));
        assert_eq!(text(3, 12.5).as_deref(), Some("12.5 ms"));
        assert_eq!(text(4, 300.0).as_deref(), Some("300 ms"));
        assert_eq!(text(5, -100.0).as_deref(), Some("-100%"));
        assert_eq!(text(7, 250.0).as_deref(), Some("250 Hz"));
        assert_eq!(text(11, 1.5).as_deref(), Some("+1.5 dB"));
        assert_eq!(text(12, 1.0).as_deref(), Some("On"));
        assert_eq!(text(12, 0.0).as_deref(), Some("Off"));
    }
}

/// Hosts the bundled Arpeggiatore, a MIDI effect, through the real path.
#[cfg(test)]
mod arpeggiatore_hosting_tests {
    use super::*;

    /// The app's own scan finds it among the bundled plugins and files it as a MIDI effect:
    /// never an instrument, never an audio effect.
    #[test]
    fn the_committed_arpeggiatore_scans_as_a_midi_effect_with_one_note_input_and_one_note_output_and_no_audio_ports(
    ) {
        let info = scan_plugins()
            .into_iter()
            .find(|p| p.plugin_id == "com.slimphonic.arpeggiatore")
            .expect("the app's scan finds the committed Arpeggiatore");
        let committed = super::bundled("slimphonic_arpeggiatore", "arpeggiatore.clap");
        assert_eq!(info.path, committed.path);
        assert!(
            is_bundled_plugin_path(&info.path),
            "{}",
            info.path.display()
        );
        assert_eq!(info.name, "Slim Arpeggiatore");
        assert_eq!(info.kind(), crate::HostedKind::MidiEffect);
        let core =
            unsafe { load_and_activate(&info.path, &info.plugin_id, &info.name, 48_000, 512) }
                .expect("it loads");
        let ports = core.query_ports();
        assert_eq!((ports.input_count(), ports.output_count()), (0, 0));
        assert!(core.has_note_input() && core.has_note_output());
        drop(core);
        let (effect, controls) = instantiate(&info, 48_000, 512).expect("it hosts as an effect");
        assert!(effect.has_note_output(), "its steps reach the chain");
        let names: Vec<Arc<str>> = controls.iter().map(|c| c.name()).collect();
        let expected = ["Pattern", "Rate", "Range", "Gate"];
        assert_eq!(names.iter().map(|n| &**n).collect::<Vec<_>>(), expected);
    }
}

mod flanger_hosting_tests {
    use super::*;

    /// The sweep extension is polled after each block into `PluginReadouts::sweep`: nothing
    /// before a block, the left delay in ms (Manual's 2 ms at Depth 0) after one.
    #[test]
    fn the_hosted_flanger_publishes_its_live_delay_after_a_block() {
        let info = super::bundled("slimphonic_flanger", "flanger.clap");
        let (mut effect, controls) = instantiate(&info, 48_000, 512).expect("it hosts");
        let readouts = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("a real ClapEffect")
            .readouts();
        assert_eq!(readouts.sweep(), None);
        crate::effects::find_control(&controls, "Depth")
            .unwrap()
            .value
            .set(0.0);
        let mut block = vec![0.1f32; 512 * 2];
        crate::audio_role::run_as_audio_role(|| {
            for _ in 0..4 {
                effect.process(&mut block, 2, 48_000);
            }
        });
        let ms = readouts.sweep().expect("polled after process");
        assert!((ms - 2.0).abs() < 0.05, "{ms} ms at Manual 2 ms, Depth 0");
    }
}

/// Hosts the bundled Slim Piano and Slim Wind Instruments through the real path: their sound sets are the
/// committed `sounds/` folders beside the plugin folder, found from the committed binary.
#[cfg(test)]
mod piano_hosting_tests {
    use super::*;
    use crate::instrument::TransportInfo;

    fn peak_of_a_note(sound: f32) -> f32 {
        peak_of_a_note_in("slimphonic_piano", "piano.clap", "Sound", sound)
    }

    /// The peak of a note of plugin `dir`/`file` with its choice parameter `choice` set to `value`.
    fn peak_of_a_note_in(dir: &str, file: &str, choice: &str, value: f32) -> f32 {
        let info = super::bundled(dir, file);
        assert_eq!(info.kind(), crate::HostedKind::Instrument);
        let (mut piano, controls) = instantiate_instrument(&info, 48_000, 256)
            .expect("hosting our own plugin through our own host must succeed");
        controls
            .iter()
            .find(|c| c.has_name(choice))
            .expect("a choice parameter")
            .value
            .set(value);
        let transport = TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            ..Default::default()
        };
        let mut out = vec![0.0f32; 256 * 2];
        let mut peak = 0.0f32;
        crate::audio_role::run_as_audio_role(|| {
            piano.note_on_at(60, 100, 0, 0, false);
            for _ in 0..40 {
                out.fill(0.0);
                piano.render(&mut out, 2, 48_000, 1.0, 1.0, &transport);
                peak = out.iter().fold(peak, |p, s| p.max(s.abs()));
            }
        });
        peak
    }

    #[test]
    fn the_bundled_piano_plays_each_of_its_four_committed_sounds() {
        for (sound, name) in [
            (0.0, "Grand"),
            (1.0, "Upright"),
            (2.0, "Electric"),
            (3.0, "Harpsichord"),
        ] {
            let peak = peak_of_a_note(sound);
            assert!(
                peak > 0.01,
                "{name} is silent: sounds/ not found? peak {peak}"
            );
        }
    }

    /// The synth's `com.slimphonic.param.motion` reaches the control its LFO row aims at.
    #[test]
    fn an_lfo_row_moves_the_shown_value_of_its_knob() {
        let info = super::bundled("slimphonic_triadic_synth", "triadic_synth.clap");
        let (mut synth, controls) = instantiate_instrument(&info, 48_000, 256).expect("hosts");
        let find = |name| controls.iter().find(|c| c.has_name(name)).expect(name);
        let level = find("Osc 1 Level");
        level.value.set(0.25);
        find("Osc 1 LFO Target").value.set(2.0); // Level
        find("Osc 1 LFO Depth").value.set(100.0);
        find("Osc LFO Rate").value.set(20.0);
        let transport = TransportInfo {
            block_serial: 7,
            ..Default::default()
        };
        crate::audio_role::run_as_audio_role(|| {
            synth.note_on_at(60, 100, 0, 0, false);
            synth.render(&mut [0.0f32; 256 * 2], 2, 48_000, 1.0, 1.0, &transport);
        });
        let shown = crate::atomic_value::with_shown_block(7, || level.shown_value());
        assert!(shown > 0.26, "moved by the row, got {shown}");
        assert_eq!(level.value.get(), 0.25);
    }

    /// A bundled winds instance with Instrument set to `value`.
    fn winds_with(value: f32) -> Box<dyn crate::instrument::Instrument> {
        let info = super::bundled("slimphonic_winds", "winds.clap");
        let (winds, controls) = instantiate_instrument(&info, 48_000, 256).expect("hosts");
        controls
            .iter()
            .find(|c| c.has_name("Instrument"))
            .expect("the Instrument choice")
            .value
            .set(value);
        winds
    }

    /// One round: a note struck, its peak, then released and rung out (so no round starts on a
    /// held one), then the host's main-thread callback, which starts a load the plugin asked for.
    fn winds_round(winds: &mut Box<dyn crate::instrument::Instrument>, key: u8) -> f32 {
        let transport = TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            ..Default::default()
        };
        let mut out = vec![0.0f32; 256 * 2];
        let mut peak = 0.0f32;
        crate::audio_role::run_as_audio_role(|| {
            winds.note_on_at(key, 100, 0, 0, false);
            for _ in 0..40 {
                out.fill(0.0);
                winds.render(&mut out, 2, 48_000, 1.0, 1.0, &transport);
                peak = out.iter().fold(peak, |p, s| p.max(s.abs()));
            }
            winds.note_off_at(key, 64, 0, 0, false);
            for _ in 0..40 {
                out.fill(0.0);
                winds.render(&mut out, 2, 48_000, 1.0, 1.0, &transport);
            }
        });
        let main = winds
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .and_then(|i| i.main_thread_mut())
            .expect("the main-thread half");
        main.run_requested_main_thread_callback();
        peak
    }

    /// The peak of a note of the instrument `value`, once it plays: the chosen instrument loads
    /// on a worker thread, so notes are struck in rounds beside a trumpet's (the trumpet's
    /// strike counter makes its later rounds differ from its first, so each round is compared
    /// with the trumpet's of the same round). Loaded: two rounds alike in a row, both unlike the
    /// trumpet's. `None` when it never did.
    fn winds_peak(value: f32, key: u8) -> Option<f32> {
        let (mut winds, mut trumpet) = (winds_with(value), winds_with(0.0));
        let unlike = |a: f32, b: f32| (a - b).abs() > 0.01 * b;
        let mut previous = (f32::NAN, f32::NAN);
        for _ in 0..2000 {
            let (peak, reference) = (winds_round(&mut winds, key), winds_round(&mut trumpet, key));
            if unlike(peak, reference)
                && unlike(previous.0, previous.1)
                && !unlike(peak, previous.0)
            {
                return Some(peak);
            }
            previous = (peak, reference);
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        None
    }

    #[test]
    fn the_bundled_winds_play_all_committed_instruments() {
        assert!(
            winds_round(&mut winds_with(0.0), 60) > 0.01,
            "Trumpet is silent: sounds/ not found?"
        );
        // The key struck lies inside the instrument's roots (the tuba's top root is B-flat 3).
        for (value, name, key) in [
            (1.0, "Sax", 60),
            (2.0, "Clarinet", 60),
            (3.0, "Flute", 60),
            (4.0, "Bassoon", 60),
            (5.0, "Oboe", 60),
            (6.0, "Horn", 60),
            (7.0, "Tuba", 58),
            (8.0, "Trombone", 60),
            (9.0, "Straight", 70),
            (10.0, "Harmon", 70),
        ] {
            let peak = winds_peak(value, key);
            assert!(
                peak.is_some_and(|p| p > 0.01),
                "{name} never played: sounds/ not found? {peak:?}"
            );
        }
        // The Generic tab shows the instrument's name, not its number.
        let info = super::bundled("slimphonic_winds", "winds.clap");
        let (mut winds, controls) = instantiate_instrument(&info, 48_000, 256).expect("hosts");
        let index = controls
            .iter()
            .position(|c| c.has_name("Instrument"))
            .unwrap();
        assert!(!controls[index].flags().automatable());
        let main = winds
            .as_any_mut()
            .downcast_mut::<ClapInstrument>()
            .and_then(|i| i.main_thread_mut())
            .expect("the main-thread half");
        assert_eq!(main.param_text(index, 1.0).as_deref(), Some("Sax"));
        assert_eq!(main.param_text(index, 3.0).as_deref(), Some("Flute"));
    }

    #[test]
    fn the_bundled_winds_report_the_keys_of_the_instrument_they_play() {
        let info = super::bundled("slimphonic_winds", "winds.clap");
        let (mut winds, controls) = instantiate_instrument(&info, 48_000, 256).expect("hosts");
        let instrument = controls
            .iter()
            .find(|c| c.has_name("Instrument"))
            .expect("the Instrument choice");
        let transport = TransportInfo {
            tempo_bpm: 120.0,
            time_sig_num: 4,
            time_sig_den: 4,
            ..Default::default()
        };
        let mut out = vec![0.0f32; 256 * 2];
        let range_of = |winds: &mut Box<dyn crate::instrument::Instrument>| {
            let main = winds
                .as_any_mut()
                .downcast_mut::<ClapInstrument>()
                .and_then(|i| i.main_thread_mut())
                .expect("the main-thread half");
            let keys = main.playable_keys();
            let lowest = keys.trailing_zeros();
            lowest..=127 - keys.leading_zeros()
        };
        assert_eq!(range_of(&mut winds), 53..=84, "the trumpet");
        for (value, range, name) in [
            (1.0, 44..=86, "the tenor sax"),
            (2.0, 50..=86, "the clarinet"),
            (3.0, 60..=93, "the flute"),
            (4.0, 34..=72, "the bassoon"),
            (5.0, 58..=89, "the oboe"),
            (6.0, 33..=77, "the horn"),
            (7.0, 34..=62, "the tuba"),
            (8.0, 41..=67, "the trombone"),
            (9.0, 58..=81, "the straight mute"),
            (10.0, 58..=81, "the Harmon mute"),
        ] {
            instrument.value.set(value);
            // The plugin applies the new value in its next block.
            crate::audio_role::run_as_audio_role(|| {
                winds.render(&mut out, 2, 48_000, 1.0, 1.0, &transport);
            });
            assert_eq!(range_of(&mut winds), range, "{name}");
        }
    }

    #[test]
    fn the_committed_sets_are_the_four_the_loader_reads() {
        let sounds = crate::plugin_library::bundled_plugin_dir("slimphonic_piano")
            .parent()
            .unwrap()
            .join("sounds");
        for set in ["grand", "upright", "electric", "harpsichord"] {
            assert!(sounds.join(set).join("manifest.json").is_file(), "{set}");
        }
    }
}

#[cfg(test)]
mod soundfont_hosting_tests {
    use crate::plugin_source::{PluginSource, SavedPluginState};

    /// A preset's and a song's values go by name, so the names must be the state's by then.
    #[test]
    fn a_soundfonts_knob_names_are_the_states_before_saved_values_are_applied() {
        let path = b"/no/such/instrument.sfz";
        let name = b"Vibrato";
        let mut state = Vec::new();
        for word in [0x5446_5353u32, 3, path.len() as u32] {
            state.extend_from_slice(&word.to_le_bytes());
        }
        state.extend_from_slice(path);
        // No preset, fingerprint, name, size (two words), source or values; one name: CC 21.
        for word in [0u32, 0, 0, 0, 0, 0, 0, 1, 21, name.len() as u32] {
            state.extend_from_slice(&word.to_le_bytes());
        }
        state.extend_from_slice(name);
        let info = super::bundled("slimphonic_soundfont", "soundfont.clap");
        let source = PluginSource::Clap {
            path: info.path,
            plugin_id: info.plugin_id,
        };
        let loaded = source
            .instantiate_instrument("player", 48_000, Some(&SavedPluginState::Clap(state)), None)
            .expect("hosts");
        assert!(!loaded.state_refused);
        assert!(loaded
            .controls
            .iter()
            .any(|c| c.has_name("Vibrato (CC 21)")));
    }
}

/// What the Generic tab does with a typed value: `param_value_from_text` on the plugin's own
/// `text_to_value`, so the plugin must read its own words (not the number it starts with).
#[cfg(test)]
mod typed_value_tests {
    use super::*;

    #[test]
    fn typing_a_division_on_the_delays_generic_tab_reads_the_division_not_its_first_number() {
        let info = super::bundled("slimphonic_delay", "delay.clap");
        let (mut effect, controls) = instantiate(&info, 48_000, 512)
            .expect("hosting our own plugin through our own host must succeed");
        let index = |name: &str| controls.iter().position(|c| c.has_name(name)).unwrap();
        let clap_effect = effect
            .as_any_mut()
            .downcast_mut::<ClapEffect>()
            .expect("the Delay is a real ClapEffect");
        let main = clap_effect
            .main_thread_mut()
            .expect("not taken in this test");

        let div = index("Div L");
        assert_eq!(main.param_value_from_text(div, "1/8"), Some(8.0));
        assert_eq!(main.param_text(div, 8.0).as_deref(), Some("1/8"));
        assert_eq!(main.param_value_from_text(div, "1/4 "), Some(5.0));
        assert_eq!(
            main.param_value_from_text(div, "1/7"),
            None,
            "refused, not read as 1"
        );
        assert_eq!(main.param_value_from_text(index("Sync"), "free"), Some(0.0));
        assert_eq!(
            main.param_value_from_text(index("Ping-Pong"), "On"),
            Some(1.0)
        );
    }
}
