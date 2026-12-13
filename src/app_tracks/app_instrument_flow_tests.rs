use super::*;

/// Slim Luthier through the app's own path: found by the plugin scan
/// under its bundled id and name, loaded onto a track, a note played
/// through the live-event ring, and its readouts published for the
/// panel.
#[test]
fn luthier_is_listed_loads_and_plays_a_note() {
    let listed = clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.plugin_id == crate::BUNDLED_LUTHIER_ID)
        .expect("the scan lists the bundled Luthier");
    assert_eq!(listed.kind(), crate::HostedKind::Instrument);
    assert_eq!(listed.name, "Slim Luthier");

    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let path = &crate::bundled_luthier_path();
    let idx = app.add_track_with_clap_plugin(path, crate::BUNDLED_LUTHIER_ID, &listed.name);
    assert_eq!(app.tracks[idx].name, "Luthier");
    app.tracks[idx].track.note_on(57, 100);
    let mut peak = 0.0f32;
    for _ in 0..40 {
        let mut block = vec![0.0f32; 512 * 2];
        app.tracks[idx]
            .track
            .render_for_test(&mut block, 2, 48_000, 1.0, 1.0);
        peak = block.iter().fold(peak, |m, v| m.max(v.abs()));
    }
    // The Init A3 at v100 peaks about -21 dBFS (0.09; the Luthier's
    // output headroom, `physmod_core::instrument::OUTPUT_HEADROOM_DB`).
    assert!(peak > 0.05, "the Init patch plays: peak {peak}");
    let readout = app.tracks[idx]
        .track
        .luthier_readouts()
        .expect("readouts published after process");
    assert_eq!(readout.voices, 1);
    assert!((8..=16).contains(&readout.voice_cap), "{readout:?}");
    assert_eq!(readout.hard_cuts, 0);
    assert!(readout.budget_used_ns > 0.0 && readout.budget_used_ns < readout.budget_ns);
}

/// A callback is serviced through the main-thread half, even while
/// the audio thread holds the effect's processor, and only once.
#[test]
fn a_callback_is_serviced_while_the_processor_is_busy() {
    let gate_path = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
    let info = clap_host::plugins_in_file(&gate_path)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Gate");
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let chain_owner = app.tracks[idx].track.clone();
    app.add_effect_to_chain(
        &chain_owner.effects,
        &AnyPluginInfo::from_arc(Arc::new(info)),
    );
    let slot = chain_owner.effects.snapshot()[0].clone();

    slot.with_clap_effect_mut(|e| e.simulate_callback_request());
    assert_eq!(
        slot.readouts.attention_pending(),
        crate::plugin_readouts::ATTENTION_CALLBACK
    );
    let _rendering = slot.processor.lock_for_test();
    app.service_plugin_callbacks();
    assert_eq!(
        slot.readouts.attention_pending(),
        0,
        "serviced without the processor"
    );
}

/// Loading any CLAP plugin creates the shared `clap.thread-pool`
/// eagerly; it must stay within the rtkit-friendly worker cap. Read
/// from the pool itself rather than `rt_status()`, whose counts are
/// process-wide and shared with the `thread_pool` tests' own pools.
#[test]
fn loading_a_clap_plugin_creates_a_capped_thread_pool() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    app.add_track(InstrumentKind::TriadicSynth);
    assert_eq!(
        crate::clap_host::global_thread_pool_worker_count(),
        crate::thread_pool::pool_size_for(crate::platform::cpu::performance_cores())
    );
    assert!(crate::clap_host::global_thread_pool_worker_count() <= 6);
}

/// Width was reported as doing nothing. Unison voices come in
/// symmetric L/R pairs, so per-channel energy never changes; the side
/// signal (L-R) is what reveals spread: zero at Width=0, clearly
/// nonzero at 100 (with Voices raised to 4 first).
#[test]
pub(crate) fn triadic_synth_unison_width_spreads_voices_across_the_stereo_field() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
        panic!("expected Clap slot")
    };
    let set = |name: &str, v: f32| {
        handle
            .controls
            .iter()
            .find(|c| c.has_name(name))
            .unwrap_or_else(|| panic!("no control {name}"))
            .value
            .set(v)
    };
    set("Osc 1 Level", 0.0);
    set("Osc 3 Level", 1.0);
    set("Osc 3 Unison Voices", 4.0);
    app.tracks[idx].track.note_on(60, 127);

    let side_channel_energy = |width: f32| -> f32 {
        set("Osc 3 Unison Width", width);
        let mut side_energy = 0.0f32;
        let mut block = vec![0.0f32; 512 * 2];
        // Block-sized calls, matching real callback usage.
        for _ in 0..(48000 * 2 / 512) {
            block.iter_mut().for_each(|s| *s = 0.0);
            app.tracks[idx]
                .track
                .render_for_test(&mut block, 2, 48000, 1.0, 1.0);
            for frame in 0..block.len() / 2 {
                let side = block[frame * 2] - block[frame * 2 + 1];
                side_energy += side * side;
            }
        }
        side_energy
    };
    let side_at_zero = side_channel_energy(0.0);
    let side_at_max = side_channel_energy(100.0);
    assert_eq!(side_at_zero, 0.0, "Width=0 should leave every voice dead center (L==R every sample), got side energy {side_at_zero}");
    assert!(side_at_max > 1.0, "Width=100 should clearly spread the 4 unison voices across the stereo field, got side energy {side_at_max}");
}

/// `plans/20260924.PitchBendModWheel.md`: pitch bend folds into the
/// existing vibrato-ratio calculation, always on, no toggle. Proxy
/// for "the fundamental actually rose": a sine's own zero-crossing
/// count over a fixed window is monotonic in frequency.
#[test]
pub(crate) fn triadic_synth_pitch_bend_raises_pitch_when_bent_up() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    let set = |app: &SlimphonicApp, name: &str, v: f32| {
        let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
            panic!("expected Clap slot")
        };
        handle
            .controls
            .iter()
            .find(|c| c.has_name(name))
            .unwrap_or_else(|| panic!("no control {name}"))
            .value
            .set(v);
    };
    set(&app, "Osc 1 Waveform", 0.0); // Sine, for a clean crossing count
    set(&app, "Osc 1 Attack", 0.0);
    set(&app, "Osc 1 Sustain", 1.0);
    app.tracks[idx].track.note_on(60, 127);

    let zero_crossings = |app: &SlimphonicApp, bend_14bit: u16| -> u32 {
        app.tracks[idx].track.push_live(
            crate::live_events::LiveEvent::PitchBend(bend_14bit),
            crate::live_events::LiveSource::NONE,
        );
        let mut block = vec![0.0f32; 8192 * 2];
        app.tracks[idx]
            .track
            .render_for_test(&mut block, 2, 48000, 1.0, 1.0);
        let mut crossings = 0u32;
        let mut prev = block[0];
        for frame in 1..block.len() / 2 {
            let s = block[frame * 2];
            if (s >= 0.0) != (prev >= 0.0) {
                crossings += 1;
            }
            prev = s;
        }
        crossings
    };

    let centered = zero_crossings(&app, 8192); // dead center, 14-bit
    let bent_up = zero_crossings(&app, 16383); // max, 14-bit
    assert!(
        bent_up > centered,
        "Bending pitch fully up should raise the fundamental (more zero crossings in the same window): centered={centered}, bent_up={bent_up}"
    );
}

/// `plans/20260924.PitchBendModWheel.md`'s mod-wheel toggle: when on,
/// a cross-mod slot's Amount is scaled live by the mod wheel (CC1),
/// 0 at wheel-down (the default) muting it regardless of the knob.
/// Two separate track instances, not two sequential renders on one:
/// a single voice's own phase/envelope keeps evolving between
/// `render_for_test` calls, which would make two sequential blocks
/// differ anyway even with no mod-wheel effect at all, telling
/// nothing. Configuring two identical fresh notes and moving the CC
/// differently *before* either one's first render isolates the one
/// real variable under test.
#[test]
pub(crate) fn triadic_synth_mod_wheel_toggle_scales_modulation_by_the_wheel() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx_muted = app.add_track(InstrumentKind::TriadicSynth);
    let idx_open = app.add_track(InstrumentKind::TriadicSynth);

    let configure = |app: &mut SlimphonicApp, idx: usize, cc_value: u8| {
        {
            let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
                panic!("expected Clap slot")
            };
            for (name, v) in [
                ("Osc 1 Waveform", 0.0), // Sine
                ("Osc 1 Attack", 0.0),
                ("Osc 1 Sustain", 1.0),
                ("Osc 2 Attack", 0.0),
                ("Osc 2 Sustain", 1.0),
                ("Osc 2 Level", 1.0),
                ("Mod Osc 1 -> Osc 2 Type", 1.0), // MOD_FM
                ("Mod Osc 1 -> Osc 2 Amount", 1.0),
                ("Mod Osc 1 -> Osc 2 Mod Wheel", 1.0), // toggle on
            ] {
                handle
                    .controls
                    .iter()
                    .find(|c| c.has_name(name))
                    .unwrap_or_else(|| panic!("no control {name}"))
                    .value
                    .set(v);
            }
        }
        app.tracks[idx].track.note_on(60, 127);
        app.tracks[idx].track.push_live(
            crate::live_events::LiveEvent::ControlChange {
                cc: 1,
                value: cc_value,
            },
            crate::live_events::LiveSource::NONE,
        );
    };
    configure(&mut app, idx_muted, 0);
    configure(&mut app, idx_open, 127);

    let render = |app: &SlimphonicApp, idx: usize| -> Vec<f32> {
        let mut block = vec![0.0f32; 1024 * 2];
        app.tracks[idx]
            .track
            .render_for_test(&mut block, 2, 48000, 1.0, 1.0);
        block
    };
    let muted = render(&app, idx_muted);
    let opened = render(&app, idx_open);
    let diff_energy: f32 = muted
        .iter()
        .zip(opened.iter())
        .map(|(a, b)| (a - b) * (a - b))
        .sum();
    assert!(diff_energy > 0.01, "With the mod-wheel toggle on, a wheel at 0 vs a wheel at max should audibly differ (FM muted vs FM at full Amount): diff energy {diff_energy}");
}

/// The other half of the mod-wheel toggle's own branch (`s->osc_mod_
/// wheel_enabled[slot] >= 0.5 ? amount * wheel : amount` in the C
/// plugin): only the ON case was covered above until an adversarial
/// review flagged the OFF branch as unverified -- a regression that
/// applied wheel-scaling unconditionally, ignoring the toggle,
/// would have silently muted every patch with the wheel untouched
/// and Amount set, and nothing would have caught it.
#[test]
pub(crate) fn triadic_synth_mod_wheel_toggle_off_ignores_the_wheel() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx_a = app.add_track(InstrumentKind::TriadicSynth);
    let idx_b = app.add_track(InstrumentKind::TriadicSynth);

    let configure = |app: &mut SlimphonicApp, idx: usize, cc_value: u8| {
        {
            let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot else {
                panic!("expected Clap slot")
            };
            for (name, v) in [
                ("Osc 1 Waveform", 0.0), // Sine
                ("Osc 1 Attack", 0.0),
                ("Osc 1 Sustain", 1.0),
                ("Osc 2 Attack", 0.0),
                ("Osc 2 Sustain", 1.0),
                ("Osc 2 Level", 1.0),
                ("Mod Osc 1 -> Osc 2 Type", 1.0), // MOD_FM
                ("Mod Osc 1 -> Osc 2 Amount", 1.0),
                // Mod Wheel left at its default (off) -- the point
                // of this test.
            ] {
                handle
                    .controls
                    .iter()
                    .find(|c| c.has_name(name))
                    .unwrap_or_else(|| panic!("no control {name}"))
                    .value
                    .set(v);
            }
        }
        app.tracks[idx].track.note_on(60, 127);
        app.tracks[idx].track.push_live(
            crate::live_events::LiveEvent::ControlChange {
                cc: 1,
                value: cc_value,
            },
            crate::live_events::LiveSource::NONE,
        );
    };
    configure(&mut app, idx_a, 0);
    configure(&mut app, idx_b, 127);

    let render = |app: &SlimphonicApp, idx: usize| -> Vec<f32> {
        let mut block = vec![0.0f32; 1024 * 2];
        app.tracks[idx]
            .track
            .render_for_test(&mut block, 2, 48000, 1.0, 1.0);
        block
    };
    let a = render(&app, idx_a);
    let b = render(&app, idx_b);
    assert_eq!(a, b, "With the mod-wheel toggle off, CC1 must be ignored entirely -- FM Amount should apply at full strength regardless of the wheel's own position");
}

#[test]
pub(crate) fn add_track_loads_bundled_sampler_and_produces_audio() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Sampler);
    assert!(
        matches!(app.tracks[idx].slot, InstrumentSlot::Plugin(_)),
        "expected the Sampler to load into a Clap slot"
    );

    // A synthesized one-cycle sine in place of a dropped .wav.
    let frames = 480;
    let mut samples = Vec::with_capacity(frames * 2);
    for i in 0..frames {
        let s = (2.0 * std::f32::consts::PI * i as f32 / frames as f32).sin();
        samples.push(s);
        samples.push(s);
    }
    let buffer = std::sync::Arc::new(audio::AudioBuffer { samples, frames });
    assert!(
        app.tracks[idx].track.instrument_load_sample(buffer),
        "expected the bundled Sampler to accept clap.state"
    );

    if let InstrumentSlot::Plugin(handle) = &app.tracks[idx].slot {
        let attack = handle
            .controls
            .iter()
            .find(|c| c.has_name("Attack"))
            .expect("Attack param");
        attack.value.set(0.0);
        let decay = handle
            .controls
            .iter()
            .find(|c| c.has_name("Decay"))
            .expect("Decay param");
        decay.value.set(0.0);
        let sustain = handle
            .controls
            .iter()
            .find(|c| c.has_name("Sustain"))
            .expect("Sustain param");
        sustain.value.set(1.0);
    } else {
        panic!("expected a Clap slot");
    }

    app.tracks[idx].track.note_on(60, 127);
    let mut out = vec![0.0f32; 256 * 2];
    app.tracks[idx]
        .track
        .render_for_test(&mut out, 2, 48000, 1.0, 1.0);
    let energy: f32 = out.iter().map(|s| s.abs()).sum();
    eprintln!("energy through the real app plumbing: {energy}");
    assert!(
        energy > 0.01,
        "expected audible output through add_track's own code path, got energy {energy}"
    );

    let idx2 = app.add_track(InstrumentKind::TriadicSynth);
    assert!(
        matches!(app.tracks[idx2].slot, InstrumentSlot::Plugin(_)),
        "expected the TriadicSynth to load into a Clap slot too"
    );
}

/// Loading a real instrument opens its editor right away.
#[test]
pub(crate) fn loading_a_real_instrument_opens_its_editor() {
    // Not Sampler: see `sampler_never_auto_opens_its_editor`.
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    assert!(
        app.tracks[idx].view.show_editor,
        "expected add_track to open the new instrument's editor"
    );
}

/// A second instrument closes the first one's editor (the one-open
/// rule).
#[test]
pub(crate) fn loading_a_second_instrument_closes_the_first_editor() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx_a = app.add_track(InstrumentKind::TriadicSynth);
    assert!(app.tracks[idx_a].view.show_editor);

    let idx_b = app.add_track(InstrumentKind::TriadicSynth);
    assert!(
        app.tracks[idx_b].view.show_editor,
        "the new instrument's editor should be open"
    );
    assert!(
        !app.tracks[idx_a].view.show_editor,
        "the previous one's editor should have been closed"
    );
}

/// The Sampler never auto-opens its editor: there's nothing to dial in
/// after a fresh load.
#[test]
pub(crate) fn sampler_never_auto_opens_its_editor() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Sampler);
    assert!(
        !app.tracks[idx].view.show_editor,
        "the Sampler must not auto-open its editor on load"
    );
}

/// Opening a synth unloads the clip cursor.
#[test]
pub(crate) fn opening_an_instrument_editor_unloads_the_clip_cursor() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::Sampler);
    app.tracks[idx].view.show_editor = false; // add_track itself already opened it — start clean

    app.loaded_clip = Some(crate::app_clips::LoadedClip::new(ClipRef::Midi(1)));
    app.open_editor_exclusively(idx);
    assert!(app.tracks[idx].view.show_editor);
    assert!(app.loaded_clip.is_none());
}

/// Opening a piano roll hides an open instrument editor.
#[test]
pub(crate) fn opening_a_piano_roll_hides_an_open_instrument_editor() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let idx = app.add_track(InstrumentKind::TriadicSynth);
    assert!(
        app.tracks[idx].view.show_editor,
        "add_track should have opened it"
    );

    app.create_midi_clip(None);
    assert!(
        !app.tracks[idx].view.show_editor,
        "opening the piano roll should hide the instrument editor"
    );
}

#[test]
pub(crate) fn recompute_daw_mutes_silences_every_other_track_while_one_is_soloed() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let a = app.add_track(InstrumentKind::Sampler);
    let b = app.add_track(InstrumentKind::Sampler);
    let c = app.add_track(InstrumentKind::Sampler);

    app.tracks[b].solo = true;
    app.recompute_daw_mutes();
    assert!(
        app.tracks[a].daw_muted && app.tracks[a].effective_muted(),
        "not soloed -> silenced"
    );
    assert!(
        !app.tracks[b].daw_muted && !app.tracks[b].effective_muted(),
        "the soloed track itself must stay audible"
    );
    assert!(app.tracks[c].daw_muted && app.tracks[c].effective_muted());

    // Unsoloing must un-silence everyone.
    app.tracks[b].solo = false;
    app.recompute_daw_mutes();
    assert!(!app.tracks[a].daw_muted);
    assert!(!app.tracks[c].daw_muted);
}

/// An Input Bus with its audio take track (right below it) and a Sampler track.
fn input_bus_with_take_track() -> (SlimphonicApp, usize, usize, usize) {
    use crate::app_bus_hardware::{BusHardware, HardwareKind};
    let mut app = SlimphonicApp::for_test();
    let bus = app.add_track(InstrumentKind::Bus);
    let bus_id = app.tracks[bus].id;
    app.tracks[bus].set_hardware(Some(BusHardware::new(HardwareKind::Input)));
    app.ensure_child_track(bus_id)
        .expect("an Input Bus holds a take track");
    let take = app.take_track_idx(bus_id).unwrap();
    let other = app.add_track(InstrumentKind::Sampler);
    (app, bus, take, other)
}

#[test]
pub(crate) fn a_soloed_input_bus_keeps_its_take_track() {
    let (mut app, bus, take, other) = input_bus_with_take_track();
    app.tracks[bus].solo = true;
    app.recompute_daw_mutes();
    assert!(!app.tracks[bus].daw_muted);
    assert!(
        !app.tracks[take].daw_muted,
        "the take track follows its Bus's solo"
    );
    assert!(app.tracks[other].daw_muted);
}

#[test]
pub(crate) fn a_take_track_follows_its_parents_silence() {
    let (mut app, bus, take, other) = input_bus_with_take_track();
    app.tracks[other].solo = true;
    app.recompute_daw_mutes();
    assert!(app.tracks[bus].daw_muted);
    assert!(app.tracks[take].daw_muted, "silenced with its Bus");
    app.tracks[other].solo = false;
    app.tracks[bus].muted = true;
    app.recompute_daw_mutes();
    assert!(
        !app.tracks[take].daw_muted,
        "the Bus's own Mute is not a solo silence"
    );
    assert!(app.tracks[take].muted, "its own Mute stays its own");
}

#[test]
pub(crate) fn recompute_daw_mutes_is_not_exclusive_two_soloed_tracks_both_stay_audible() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let a = app.add_track(InstrumentKind::Sampler);
    let b = app.add_track(InstrumentKind::Sampler);
    let c = app.add_track(InstrumentKind::Sampler);

    app.tracks[a].solo = true;
    app.tracks[c].solo = true;
    app.recompute_daw_mutes();
    assert!(!app.tracks[a].daw_muted);
    assert!(
        app.tracks[b].daw_muted,
        "the only non-soloed track of the three"
    );
    assert!(!app.tracks[c].daw_muted);
}

#[test]
pub(crate) fn toggle_solo_exclusive_replaces_the_previously_soloed_track() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let a = app.add_track(InstrumentKind::Sampler);
    let b = app.add_track(InstrumentKind::Sampler);

    app.toggle_solo_exclusive(a);
    assert!(app.tracks[a].solo);
    assert!(!app.tracks[b].solo);

    app.toggle_solo_exclusive(b);
    assert!(
        !app.tracks[a].solo,
        "soloing b should have replaced a's solo, not added to it"
    );
    assert!(app.tracks[b].solo);
    assert!(
        app.tracks[a].daw_muted,
        "daw_muted recomputed after the switch"
    );
    assert!(!app.tracks[b].daw_muted);
}

#[test]
pub(crate) fn toggle_solo_exclusive_on_the_sole_soloed_track_turns_solo_off() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let a = app.add_track(InstrumentKind::Sampler);
    let b = app.add_track(InstrumentKind::Sampler);

    app.toggle_solo_exclusive(a);
    app.toggle_solo_exclusive(a);
    assert!(!app.tracks[a].solo);
    assert!(!app.tracks[b].solo);
    assert!(
        !app.tracks[a].daw_muted && !app.tracks[b].daw_muted,
        "nothing soloed -> nothing daw-muted"
    );
}

#[test]
pub(crate) fn toggle_solo_exclusive_on_a_preexisting_multi_solo_set_collapses_to_one() {
    // A multi-solo set built some other way than the button (solo
    // itself stays additive at the model level, per
    // `recompute_daw_mutes`'s own doc comment) still collapses to
    // just the clicked track on the next button click.
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let a = app.add_track(InstrumentKind::Sampler);
    let b = app.add_track(InstrumentKind::Sampler);
    let c = app.add_track(InstrumentKind::Sampler);
    app.tracks[a].solo = true;
    app.tracks[b].solo = true;

    app.toggle_solo_exclusive(c);
    assert!(!app.tracks[a].solo);
    assert!(!app.tracks[b].solo);
    assert!(app.tracks[c].solo);
}

#[test]
pub(crate) fn soloing_a_muted_track_unmutes_it_and_unsoloing_leaves_mute_alone() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let a = app.add_track(InstrumentKind::Sampler);
    app.tracks[a].muted = true;
    for (solo_on, muted_after) in [(true, false), (false, false)] {
        app.toggle_solo_exclusive(a);
        assert_eq!(app.tracks[a].solo, solo_on);
        assert_eq!(app.tracks[a].muted, muted_after);
        assert!(!app.tracks[a].effective_muted());
    }
    // An unmuted track's Solo click leaves Mute alone.
    app.tracks[a].muted = false;
    app.toggle_solo_exclusive(a);
    assert!(!app.tracks[a].muted);
}

#[test]
pub(crate) fn a_users_own_mute_survives_soloing_a_different_track_and_unsoloing_it() {
    let ctx = egui::Context::default();
    let mut app = SlimphonicApp::new(ctx, None, None);
    let a = app.add_track(InstrumentKind::Sampler);
    let b = app.add_track(InstrumentKind::Sampler);

    app.tracks[a].muted = true; // user-muted, independent of any solo
    app.tracks[b].solo = true;
    app.recompute_daw_mutes();
    assert!(
        app.tracks[a].muted,
        "the user's own mute must never be touched by solo logic"
    );

    app.tracks[b].solo = false;
    app.recompute_daw_mutes();
    assert!(
        app.tracks[a].muted,
        "still muted by the user after solo is toggled off again"
    );
    assert!(app.tracks[a].effective_muted());
}
