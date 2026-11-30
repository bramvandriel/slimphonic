//! Automation through the callback: clip-bound lanes, user overrides, plugin-parameter targets and knob tapers.

use super::*;

/// A flat clip-bound lane sends its value once, not every block; a
/// seek, a loop wrap, a Stop and a new instrument each re-send it once.
#[test]
fn clip_bound_automation_sends_only_on_change_seek_wrap_reset_or_new_instrument() {
    use crate::midi_clip::MidiAutomationTarget;
    let (track, calls) = spy_track(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.song_end_beats.set(4.0f32);
    harness.midi_automation.publish(vec![
        midi_lane(MidiAutomationTarget::Cc(74), &[(0.0, 100.0), (4.0, 100.0)]),
        midi_lane(MidiAutomationTarget::PitchBend, &[(0.0, 50.0), (4.0, 50.0)]),
    ]);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..20 {
        harness.render_block();
    }
    assert_eq!(
        controllers(&calls),
        vec![Spied::Cc(74, 127), Spied::Bend(8192)]
    );

    calls.lock_ignore_poison().clear();
    harness.post_seek(1.0);
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(
        controllers(&calls),
        vec![Spied::Cc(74, 127), Spied::Bend(8192)],
        "one re-send after a seek"
    );

    // 4 beats at 120 bpm = 96 000 samples: a block wrapping at 100
    // frames in, then the first block after it re-sends.
    calls.lock_ignore_poison().clear();
    harness
        .playhead_samples
        .store(96_000 - 100, Ordering::Relaxed);
    harness.render_block();
    assert_eq!(controllers(&calls), vec![], "the wrapping block itself");
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(
        controllers(&calls),
        vec![Spied::Cc(74, 127), Spied::Bend(8192)],
        "one re-send after a loop wrap"
    );

    // Stop resets the instrument; playing again re-sends.
    calls.lock_ignore_poison().clear();
    harness.playing.store(false, Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    harness.render_block();
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(
        controllers(&calls),
        vec![Spied::Cc(74, 127), Spied::Bend(8192)],
        "one re-send after a Stop"
    );

    let fresh = Arc::new(Mutex::new(Vec::new()));
    track.set_instrument(Some(Box::new(SpyInstrument {
        calls: fresh.clone(),
    })));
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(
        controllers(&fresh),
        vec![Spied::Cc(74, 127), Spied::Bend(8192)],
        "a new instrument gets the current values"
    );
}

/// A live CC 1 / pitch bend takes that controller over from the
/// clip's lane for the rest of the pass: the lane stays quiet on it,
/// other lanes and other live CCs carry on, and after the wrap the
/// lane sends its current value again.
#[test]
fn a_live_controller_silences_its_clip_lane_until_the_wrap() {
    use crate::midi_clip::MidiAutomationTarget;
    let (track, calls) = spy_track(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.song_end_beats.set(4.0f32);
    harness.midi_automation.publish(vec![
        midi_lane(
            MidiAutomationTarget::ModWheel,
            &[(0.0, 100.0), (4.0, 100.0)],
        ),
        midi_lane(MidiAutomationTarget::PitchBend, &[(0.0, 75.0), (4.0, 75.0)]),
        // Moving, so it keeps sending while the others are overridden.
        midi_lane(MidiAutomationTarget::Cc(74), &[(0.0, 0.0), (4.0, 100.0)]),
    ]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    let bend = controller_slot(MidiAutomationTarget::PitchBend, 75.0).1;
    let lane_sends = |calls: &Mutex<Vec<Spied>>| {
        let all = controllers(calls);
        (
            all.iter().filter(|c| **c == Spied::Cc(1, 127)).count(),
            all.iter().filter(|c| **c == Spied::Bend(bend)).count(),
            all.iter().filter(|c| matches!(c, Spied::Cc(74, _))).count(),
        )
    };
    assert_eq!(lane_sends(&calls), (1, 1, 1));

    calls.lock_ignore_poison().clear();
    track.push_live(
        crate::live_events::LiveEvent::ControlChange { cc: 1, value: 20 },
        crate::live_events::LiveSource::NONE,
    );
    track.push_live(
        crate::live_events::LiveEvent::PitchBend(1000),
        crate::live_events::LiveSource::NONE,
    );
    track.push_live(
        crate::live_events::LiveEvent::ControlChange { cc: 7, value: 90 },
        crate::live_events::LiveSource::NONE,
    );
    for _ in 0..100 {
        harness.render_block();
    }
    let seen = controllers(&calls);
    let not_cc74: Vec<_> = seen
        .iter()
        .filter(|c| !matches!(c, Spied::Cc(74, _)))
        .cloned()
        .collect();
    assert_eq!(
        &not_cc74[..3],
        &[Spied::Cc(1, 20), Spied::Bend(1000), Spied::Cc(7, 90)],
        "the live values reach the instrument"
    );
    let (mod_wheel, pitch, cc74) = lane_sends(&calls);
    assert_eq!((mod_wheel, pitch), (0, 0), "no lane re-send: {seen:?}");
    assert!(cc74 > 10, "CC74's lane keeps sending, got {cc74}");

    calls.lock_ignore_poison().clear();
    harness
        .playhead_samples
        .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
    for _ in 0..5 {
        harness.render_block();
    }
    // The wrap block itself may send too (the live CC left the lane's
    // cache empty), then the first block of the new pass re-sends.
    let (mod_wheel, pitch, _) = lane_sends(&calls);
    assert!(mod_wheel >= 1 && pitch >= 1, "the wrap hands both back");
    let last_mod_wheel = controllers(&calls)
        .into_iter()
        .rfind(|c| matches!(c, Spied::Cc(1, _)));
    assert_eq!(last_mod_wheel, Some(Spied::Cc(1, 127)));
}

/// A moving lane still sends every change, and only changes: a ramp
/// from 0 to 100% over 4 beats (96 000 samples) crosses each of the 128
/// CC values once, so 375 blocks of 256 send at most 128 messages, each
/// different from the previous.
#[test]
fn clip_bound_automation_sends_every_change_of_a_ramp() {
    use crate::midi_clip::MidiAutomationTarget;
    let (track, calls) = spy_track(1);
    let harness = MixHarness::new(vec![track]);
    harness.song_end_beats.set(8.0f32);
    harness.midi_automation.publish(vec![midi_lane(
        MidiAutomationTarget::ModWheel,
        &[(0.0, 0.0), (4.0, 100.0)],
    )]);
    harness.playing.store(true, Ordering::Relaxed);
    for _ in 0..(96_000 / 256) {
        harness.render_block();
    }
    let values: Vec<u8> = controllers(&calls)
        .into_iter()
        .map(|c| match c {
            Spied::Cc(1, v) => v,
            other => panic!("unexpected {other:?}"),
        })
        .collect();
    assert!(
        values.len() > 100 && values.len() <= 128,
        "{} sends",
        values.len()
    );
    assert!(
        values.windows(2).all(|w| w[1] > w[0]),
        "strictly rising: {values:?}"
    );
    assert_eq!(values[0], 0);
    assert!(*values.last().unwrap() >= 126);
}

/// 4 beats at 120 bpm / 48 kHz: the harness's loop in the override
/// tests below.
const FOUR_BEAT_LOOP_SAMPLES: u64 = 96_000;

/// A harness playing a 4-beat loop from 0, with track 1's Volume held
/// at 80% by automation.
fn volume_automated_harness() -> (Arc<TrackHandle>, MixHarness) {
    let track = TrackHandle::new(1);
    let harness = MixHarness::new(vec![track.clone()]);
    harness.song_end_beats.set(4.0f32);
    harness
        .automation_tracks
        .publish(vec![volume_automation(1, 80.0)]);
    harness.playing.store(true, Ordering::Relaxed);
    (track, harness)
}

fn automated_volume() -> f32 {
    80.0 / 100.0 * crate::VOLUME_MAX
}

/// The user's value wins over automation from the first touch to the
/// end of the pass, not just while the knob is held; the loop, a Stop
/// and a fresh Play each hand the parameter back.
#[test]
fn a_user_override_lasts_the_rest_of_the_pass() {
    let (track, harness) = volume_automated_harness();
    harness.render_block();
    assert!((track.output_gain() - automated_volume()).abs() < 0.01);

    // A drag: pressed, moved, released. Automation stays off it for
    // the rest of the pass, well after the release.
    track.volume_control.set_user_controlled(true);
    track.set_output_gain(30.0);
    harness.render_block();
    track.volume_control.set_user_controlled(false);
    for _ in 0..50 {
        harness.render_block();
    }
    assert_eq!(track.output_gain(), 30.0, "released, still the user's");
    assert!(track.volume_control.is_automation_overridden());

    // The loop wraps: automation drives it again from the wrap block.
    harness
        .playhead_samples
        .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
    harness.render_block();
    assert!(!track.volume_control.is_automation_overridden());
    assert!((track.output_gain() - automated_volume()).abs() < 0.01);

    // A scroll or typed value (a plain widget edit, no drag) latches
    // too; Stop then Play hands it back.
    crate::parameters::apply_user_edit(&track.volume_control, 30.0);
    let _ = crate::parameters::take_pending_touch();
    for _ in 0..5 {
        harness.render_block();
    }
    assert_eq!(track.output_gain(), 30.0);
    harness.playing.store(false, Ordering::Relaxed);
    harness.post_seek(0.0);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    harness.render_block();
    assert!(!track.volume_control.is_automation_overridden(), "Stop");
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert!((track.output_gain() - automated_volume()).abs() < 0.01);

    // A tweak while stopped doesn't carry into the next Play.
    harness.playing.store(false, Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    harness.render_block();
    track.volume_control.set_user_controlled(true);
    track.set_output_gain(30.0);
    track.volume_control.set_user_controlled(false);
    harness.render_block();
    assert_eq!(track.output_gain(), 30.0);
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert!((track.output_gain() - automated_volume()).abs() < 0.01);
}

/// A stream rebuild (buffer size change, watchdog) hands the callback a
/// fresh `RoutingScratch`; seeded as `build_stream` does, it continues
/// the transport rather than reading as a fresh Play, so an override
/// survives. Unseeded, the same rebuild would end it.
#[test]
fn a_stream_rebuild_keeps_user_overrides() {
    let (track, harness) = volume_automated_harness();
    harness.reset_generation.fetch_add(1, Ordering::Release); // an earlier Stop
    harness.render_block();
    crate::parameters::apply_user_edit(&track.volume_control, 30.0);
    let _ = crate::parameters::take_pending_touch();
    harness.render_block();
    assert_eq!(track.output_gain(), 30.0);

    let rebuild = |seeded: bool| {
        let mut fresh = RoutingScratch::new();
        if seeded {
            fresh.continue_transport(
                harness.playing.load(Ordering::Acquire),
                harness.reset_generation.load(Ordering::Acquire),
            );
        }
        harness.scratch.lock_ignore_poison().routing = fresh;
        harness.render_block();
    };
    rebuild(true);
    assert_eq!(track.output_gain(), 30.0, "kept across a rebuild");
    assert!(track.volume_control.is_automation_overridden());

    rebuild(false);
    assert!(
        !track.volume_control.is_automation_overridden(),
        "an unseeded scratch reads as a fresh Play"
    );
}

/// A drag held across the loop wrap stays the user's through it, and
/// its release latches the new pass.
#[test]
fn a_drag_held_across_the_wrap_owns_the_new_pass_after_release() {
    let (track, harness) = volume_automated_harness();
    harness.render_block();
    track.volume_control.set_user_controlled(true);
    track.set_output_gain(30.0);
    harness
        .playhead_samples
        .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
    for _ in 0..5 {
        harness.render_block(); // the wrap, then the new pass
    }
    assert_eq!(track.output_gain(), 30.0, "held through the wrap");

    track.volume_control.set_user_controlled(false);
    for _ in 0..50 {
        harness.render_block();
    }
    assert_eq!(track.output_gain(), 30.0, "released in the new pass");

    harness
        .playhead_samples
        .store(FOUR_BEAT_LOOP_SAMPLES - 100, Ordering::Relaxed);
    harness.render_block();
    assert!((track.output_gain() - automated_volume()).abs() < 0.01);
}

/// Automation targeting a hosted plugin's parameter (an effect-chain
/// slot here) must write into its control.
#[test]
fn plugin_param_automation_writes_into_the_targeted_effect_control() {
    let track = TrackHandle::new(1);
    let control = crate::effects::EffectControl::new(
        "Amount".to_string(),
        Arc::new(AtomicF32::new(0.0)),
        0.0,
        200.0,
        0.0,
    );
    let slot = crate::effects::EffectSlot::new(
        "Test".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        vec![control.clone()],
        Box::new(crate::effects::NoopEffect),
        None,
    );
    let slot_id = slot.id;
    track.effects.edit(|slots| slots.push(slot));

    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    // A flat 50% clip covering beat 0 (the harness never advances the
    // playhead).
    harness
        .automation_tracks
        .publish(vec![crate::automation::PlacedAutomationTrack {
            mode: Default::default(),
            target: Some(crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::TrackEffect(1, slot_id),
                0,
            )),
            clips: vec![crate::automation::PlacedAutomationClip {
                origin_beats: 0.0,
                fade_in_beats: 0.0,
                fade_out_beats: 0.0,
                start_beats: 0.0,
                length_beats: 4.0,
                points: vec![
                    crate::automation::AutomationPoint {
                        id: 1,
                        time_beats: 0.0,
                        value: 50.0,
                        tension: 0.0,
                    },
                    crate::automation::AutomationPoint {
                        id: 2,
                        time_beats: 4.0,
                        value: 50.0,
                        tension: 0.0,
                    },
                ]
                .into(),
            }],
        }]);

    harness.render_block();
    // 50% of 0..200 is 100: scaled into the control's native range.
    assert_eq!(control.value.get(), 100.0, "automation should have scaled its 50% value into the control's own 0..200 native range and written it");

    // A drag in progress wins over automation.
    control.set_user_controlled(true);
    control.value.set(7.0);
    harness.render_block();
    assert_eq!(control.value.get(), 7.0, "a manual edit in progress should win over automation, not get immediately overwritten on the next block");

    // Released: still the user's for the rest of the pass.
    control.set_user_controlled(false);
    harness.render_block();
    assert_eq!(control.value.get(), 7.0);

    // Stop, then Play: automation drives it again.
    harness.playing.store(false, Ordering::Relaxed);
    harness.reset_generation.fetch_add(1, Ordering::Release);
    harness.render_block();
    harness.playing.store(true, Ordering::Relaxed);
    harness.render_block();
    assert_eq!(
        control.value.get(),
        100.0,
        "automation should drive the control again in a new pass"
    );
}

/// Automation moves a tapered knob, not its value: on a log frequency
/// knob (20 Hz..20 kHz) two tracks at 25 % each sum in knob travel to
/// 50 %, the knob's middle, which is the geometric mean (~632 Hz), not
/// the arithmetic one (10 kHz). A linear control beside it is unchanged.
#[test]
fn automation_sums_in_knob_travel_and_follows_a_log_taper() {
    let track = TrackHandle::new(1);
    let control = |name: &str, min: f32, max: f32| {
        crate::effects::EffectControl::new(
            name.to_string(),
            Arc::new(AtomicF32::new(min)),
            min,
            max,
            min,
        )
    };
    let cutoff = control("Cutoff", 20.0, 20_000.0);
    cutoff.range.set_taper(crate::taper::Taper::Log);
    let amount = control("Amount", 0.0, 200.0);
    let slot = crate::effects::EffectSlot::new(
        "Test".to_string(),
        crate::plugin_source::PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        vec![cutoff.clone(), amount.clone()],
        Box::new(crate::effects::NoopEffect),
        None,
    );
    let slot_id = slot.id;
    track.effects.edit(|slots| slots.push(slot));

    let flat = |index: usize, value: f32| crate::automation::PlacedAutomationTrack {
        mode: Default::default(),
        target: Some(crate::parameters::ParameterId::PluginParam(
            crate::parameters::ParameterOwner::TrackEffect(1, slot_id),
            index,
        )),
        clips: vec![crate::automation::PlacedAutomationClip {
            origin_beats: 0.0,
            fade_in_beats: 0.0,
            fade_out_beats: 0.0,
            start_beats: 0.0,
            length_beats: 4.0,
            points: [0.0, 4.0]
                .into_iter()
                .enumerate()
                .map(|(id, time_beats)| crate::automation::AutomationPoint {
                    id: id as u64,
                    time_beats,
                    value,
                    tension: 0.0,
                })
                .collect(),
        }],
    };
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness
        .automation_tracks
        .publish(vec![flat(0, 25.0), flat(0, 25.0), flat(1, 50.0)]);
    harness.render_block();

    let geometric_mean = (20.0f32 * 20_000.0).sqrt();
    assert!(
        (cutoff.value.get() - geometric_mean).abs() < 0.5,
        "50 % of a log knob's travel is {geometric_mean} Hz, got {}",
        cutoff.value.get()
    );
    assert_eq!(amount.value.get(), 100.0, "a linear control stays linear");
}

/// The real path end to end: the bundled Parametric EQ loaded onto a
/// track by the app, an Automation track targeting Band 1 Freq, its clip
/// resolved by the app and applied by the callback. A clip value is knob
/// travel: 50 % is the knob's middle, the geometric mean of 20 Hz..20 kHz
/// (~632 Hz), and 10 % less travel is a tenth of the knob's three decades
/// lower (about one octave), not 2 kHz less.
#[test]
fn automating_the_real_parametric_eq_freq_turns_its_knob() {
    let Some(info) = crate::clap_host::scan_plugins()
        .into_iter()
        .find(|p| p.plugin_id == crate::BUNDLED_PARAMETRIC_EQ_ID)
    else {
        eprintln!("skipping: parametric_eq.clap not found");
        return;
    };
    let mut app = crate::SlimphonicApp::new(eframe::egui::Context::default(), None, None);
    let track_idx = app.add_track(crate::InstrumentKind::Bus);
    let track_id = app.tracks[track_idx].id;
    let handle = app.tracks[track_idx].track.clone();
    app.add_effect_to_chain(
        &handle.effects,
        &crate::AnyPluginInfo::from_arc(Arc::new(info)),
    );
    let slot = handle.effects.snapshot()[0].clone();
    let freq_index = slot
        .controls
        .iter()
        .position(|c| c.has_name("Band 1 Freq"))
        .expect("Band 1 Freq");
    let freq = slot.controls[freq_index].clone();

    let auto_idx = app.add_automation_track();
    app.tracks[auto_idx].automation_targets =
        crate::lane_targets(vec![crate::parameters::ParameterId::PluginParam(
            crate::parameters::ParameterOwner::TrackEffect(track_id, slot.id),
            freq_index,
        )]);
    app.resolve_targets();
    app.add_automation_clip_at(auto_idx, 0.0);
    // A new clip starts where the knob is: its travel, not its value.
    let knob_percent = (freq.value.get() / 20.0).ln() / 1000f32.ln() * 100.0;
    let seeded = app.automation_library[0].points[0].value;
    assert!(
        (seeded - knob_percent).abs() < 0.01,
        "a new clip seeds at the knob's {knob_percent} %, got {seeded} %"
    );

    let harness = MixHarness::new(app.tracks.iter().map(|t| t.track.clone()).collect());
    harness.playing.store(true, Ordering::Relaxed);
    let mut value_at = |percent: f32| {
        for clip in &mut app.automation_library {
            for p in &mut clip.points {
                p.value = percent;
            }
        }
        harness
            .automation_tracks
            .publish(app.resolve_automation_tracks());
        harness.render_block();
        freq.value.get()
    };
    let mid = value_at(50.0);
    let geometric_mean = (20.0f32 * 20_000.0).sqrt();
    assert!(
        (mid - geometric_mean).abs() < 1.0,
        "50 % of the Freq knob is {geometric_mean} Hz, got {mid}"
    );
    let ratio = mid / value_at(40.0);
    assert!(
        (ratio - 1000f32.powf(0.1)).abs() < 0.01,
        "10 % down the knob divides the frequency by 1000^0.1, got {ratio}"
    );
}

/// The instrument side of the same path: the bundled Triadic Synth on an
/// Instrument track, an Automation track on its Filter Cutoff (a
/// frequency knob) and on a Filter Fade In Time (an envelope time knob).
/// Each lands where its knob's travel puts it.
#[test]
fn automating_the_real_triadic_synth_turns_its_knobs() {
    let mut app = crate::SlimphonicApp::new(eframe::egui::Context::default(), None, None);
    let track_idx = app.add_track(crate::InstrumentKind::TriadicSynth);
    let track_id = app.tracks[track_idx].id;
    let controls = match &app.tracks[track_idx].slot {
        crate::InstrumentSlot::Plugin(handle) => handle.controls.clone(),
        _ => {
            eprintln!("skipping: the Triadic Synth didn't load");
            return;
        }
    };
    let index_of = |name: &str| {
        controls
            .iter()
            .position(|c| c.has_name(name))
            .unwrap_or_else(|| panic!("{name}"))
    };
    let targets = [
        (index_of("Filter Cutoff"), crate::taper::Taper::Log),
        (
            index_of("Filter Fade In Time"),
            crate::taper::Taper::AdsrTime,
        ),
    ];
    for (index, _) in targets {
        let auto_idx = app.add_automation_track();
        app.tracks[auto_idx].automation_targets =
            crate::lane_targets([crate::parameters::ParameterId::PluginParam(
                crate::parameters::ParameterOwner::Instrument(track_id),
                index,
            )]);
        app.resolve_targets();
        app.add_automation_clip_at(auto_idx, 0.0);
        // The next clip's editor would otherwise discard this untouched one.
        app.automation_library
            .last_mut()
            .unwrap()
            .discard_if_closed_untouched = None;
    }
    for clip in &mut app.automation_library {
        for p in &mut clip.points {
            p.value = 30.0;
        }
    }
    let harness = MixHarness::new(app.tracks.iter().map(|t| t.track.clone()).collect());
    harness.playing.store(true, Ordering::Relaxed);
    harness
        .automation_tracks
        .publish(app.resolve_automation_tracks());
    harness.render_block();
    for (index, taper) in targets {
        let control = &controls[index];
        let want = taper.value_at(0.3, control.min(), control.max());
        let linear = control.min() + 0.3 * (control.max() - control.min());
        let got = control.value.get();
        assert!(
            (got - want).abs() <= want.abs() * 1e-4,
            "'{}': 30 % of the knob is {want}, got {got} (linear would be {linear})",
            control.name()
        );
    }
}

// ---- A slot on a MIDI effects chain: found by its id like an audio slot ----

/// A slot on a track's MIDI chain and one on a Group's are targets like any audio slot: an
/// Absolute lane moves the knob, Add and Multiply lanes stamp the heard value and leave it.
#[test]
fn absolute_add_and_multiply_lanes_reach_a_slot_on_a_tracks_midi_chain_and_on_a_groups() {
    use super::adjust_tests::{control, effect_target, heard, long};
    use crate::automation::ClipMode;
    for is_group in [false, true] {
        let (abs, add, mul) = (control("Absolute"), control("Add"), control("Multiply"));
        let slot = super::sync_latency_tests::slot_of(
            Box::new(crate::effects::NoopEffect),
            0,
            vec![abs.clone(), add.clone(), mul.clone()],
        );
        let track = TrackHandle::new(1);
        track.set_is_group(is_group);
        track.midi_effects.edit(|s| s.push(slot.clone()));
        let harness = MixHarness::new(vec![track]);
        harness.playing.store(true, Ordering::Relaxed);
        harness.automation_tracks.publish(vec![
            long(effect_target(slot.id, 0), ClipMode::Absolute, 50.0),
            long(effect_target(slot.id, 1), ClipMode::Add, 80.0),
            long(effect_target(slot.id, 2), ClipMode::Multiply, 75.0),
        ]);
        harness.render_frames(64);
        assert_eq!(abs.value.get(), 50.0, "Absolute, group {is_group}");
        assert_eq!(
            heard(&harness, &add),
            Some(50.0),
            "20 + 30, group {is_group}"
        );
        let product = heard(&harness, &mul).expect("Multiply stamped");
        assert!(
            (product - 20.0 * 2f32.powf(0.5)).abs() < 1e-3,
            "group {is_group}"
        );
        assert_eq!(
            (add.value.get(), mul.value.get()),
            (20.0, 20.0),
            "knobs untouched"
        );
    }
}

/// A MIDI-chain slot's lane is read where its notes are: behind the MIDI slots before it (as
/// the transport the stage hands it is), and never behind the track's audio chain or the
/// MIDI chain's own total, which delay the audio after the instrument.
#[test]
fn a_midi_chain_slots_lane_lands_behind_the_midi_slots_before_it_and_not_behind_the_audio_chain() {
    use super::adjust_tests::{control, effect_target, heard, lane, BEAT};
    use super::sync_latency_tests::{chain_track, latency_slot, slot_of};
    use crate::automation::ClipMode;
    let (front, back) = (control("Front"), control("Back"));
    let noop = |c: &crate::effects::EffectControl| {
        slot_of(Box::new(crate::effects::NoopEffect), 0, vec![c.clone()])
    };
    let (front_slot, back_slot) = (noop(&front), noop(&back));
    let track = chain_track(1, vec![latency_slot(256)]);
    track.midi_effects.edit(|s| {
        s.extend([front_slot.clone(), latency_slot(512), back_slot.clone()]);
    });
    let harness = MixHarness::new(vec![track]);
    harness.playing.store(true, Ordering::Relaxed);
    harness.automation_tracks.publish(vec![
        lane(
            effect_target(front_slot.id, 0),
            ClipMode::Add,
            (1.0, 2.0),
            100.0,
        ),
        lane(
            effect_target(back_slot.id, 0),
            ClipMode::Add,
            (1.0, 2.0),
            100.0,
        ),
    ]);
    let (mut first_front, mut first_back) = (None, None);
    for block in 0..(BEAT + 2048) / 64 {
        harness.render_frames(64);
        if first_front.is_none() && heard(&harness, &front).is_some() {
            first_front = Some(block);
        }
        if first_back.is_none() && heard(&harness, &back).is_some() {
            first_back = Some(block);
        }
    }
    assert_eq!(
        first_front,
        Some(BEAT / 64),
        "the first MIDI slot: on the beat"
    );
    assert_eq!(
        first_back,
        Some((BEAT + 512).div_ceil(64)),
        "behind the 512 frames of the MIDI slot before it"
    );
}
