//! Tests: reverse per slice through the mirror (C3): every Slicer-mode build carries it and no
//! Playback one does, a reversed slice is its forward slice backwards, the interim before the
//! mirror lands, a Slicer loaded from state, a stretch landing, the way back to Playback mode,
//! undo, the readout, no allocation, and the memory given back.

use super::*;
use crate::derive::*;
use crate::handoff_tests::SERIAL;
use crate::slice_play_tests::{
    audio_of, fade_slope, level_pcm, noise_pcm, playback_render_hash, playback_sampler, ramp_at,
    ramp_pcm, render, sampler, slicer, BASE,
};
use crate::slices_tests::set_settings;
use clap_test_host::TimedEvent::{On, Param};
use clap_test_host::{EventList, TestPlugin};
use sample_asset::{SliceMethod, SliceTable};

/// A Divisions table of `count` slices from key `BASE`, the slices `reversed` reversed.
fn divisions_reversed(count: u8, reversed: &[usize]) -> Vec<u8> {
    let mut table = SliceTable::default();
    table.set_method(SliceMethod::Divisions);
    let mut knobs = table.knobs();
    knobs.count = count;
    table.set_knobs(knobs);
    table.set_base_key(Some(BASE as u8));
    for &i in reversed {
        let slice = table.resolve(&[], 1.0, 120.0, 0.0, 1.0).slices[i];
        assert!(table.set_slice_reverse(&slice, true));
    }
    table.to_bytes()
}

fn shared_of(plugin: &TestPlugin) -> &Shared {
    // SAFETY: `Shared` is made for reads from any thread.
    unsafe { Plugin::shared_of(plugin.ptr()) }
}

/// Silent 256-frame blocks a millisecond apart (so the worker runs) until `done`, at most 10 s.
fn run_until(plugin: &TestPlugin, done: impl Fn(&AudioState) -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    while std::time::Instant::now() < deadline {
        plugin.process(None, &mut l, &mut r, &[]);
        if done(audio_of(plugin)) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    false
}

/// Builds what `process` last asked for on this thread and offers it, as the worker would: a
/// build that lands at the next block start whatever the worker's speed, so a voice still
/// sounds when it does.
fn offer_requested_build(plugin: &TestPlugin) {
    let request = audio_of(plugin).requested.expect("a build asked for");
    let shared = shared_of(plugin);
    let source = lock(&shared.derive.source).clone().unwrap().1;
    let build = build_derived(request, &source, &|| false).unwrap();
    shared.derive.results.collect_retired();
    shared.derive.results.offer(Box::new(build));
}

/// With the build retired last not yet freed there is no room for another: a reset keeps the
/// stale one.
#[test]
fn a_reset_keeps_a_stale_build_while_the_retired_one_waits() {
    let plugin = crate::repeatability_tests::sampler(4);
    shared_of(&plugin).stop_worker();
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    for reverse in [1.0, 0.0] {
        plugin.flush_values(&[(PARAM_REVERSE, reverse)]);
        plugin.process(None, &mut l, &mut r, &[]);
        offer_requested_build(&plugin);
        plugin.process(None, &mut l, &mut r, &[]);
    }
    plugin.flush_values(&[(PARAM_REVERSE, 1.0)]);
    plugin.reset();
    assert!(audio_of(&plugin).derived.is_some());
}

/// Whether the build last asked for is installed (nothing in flight).
fn settled(audio: &AudioState) -> bool {
    audio.requested.is_none()
}

/// The newest voice's playhead, if one sounds.
fn playhead(plugin: &TestPlugin) -> Option<f64> {
    audio_of(plugin)
        .voice_pool
        .newest_voice_playhead()
        .map(|p| p.0)
}

/// The installed slice of `key` as the audio thread holds it.
fn slice_of(plugin: &TestPlugin, key: i16) -> crate::slices::PlayedSlice {
    *audio_of(plugin).slices.for_key(key as u8).expect("a slice")
}

/// `asset`'s frames `0..frames` followed by the same frames backwards, built frame by frame.
fn hand_mirrored(asset: &SampleAsset, frames: usize) -> SampleAsset {
    let channels = usize::from(asset.channels);
    let data = asset.raw_data();
    let mut out = data[..frames * channels].to_vec();
    for frame in (0..frames).rev() {
        for channel in 0..channels {
            out.push(data[frame * channels + channel]);
        }
    }
    SampleAsset::new(asset.channels, asset.sample_rate, out)
}

#[test]
fn a_slicer_build_carries_the_mirror_and_a_playback_build_none() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&noise_pcm(48_000), &divisions_reversed(4, &[]), &[]);
    let audio = audio_of(&plugin);
    let derived = audio
        .derived
        .as_ref()
        .expect("a build from the first block");
    assert!(derived.mirrored());
    assert_eq!(derived.sample_frames, 48_000);
    assert_eq!(derived.asset.frame_count(), 96_000);
    let data = derived.asset.raw_data();
    for k in [0usize, 1, 777, 47_999] {
        let (mirror, forward) = (2 * (48_000 + k), 2 * (47_999 - k));
        assert_eq!(
            data[mirror..mirror + 2],
            data[forward..forward + 2],
            "frame {k}"
        );
    }

    // A Playback build (band copies for a key above the root, on Cubic) has none.
    let plugin = sampler(&noise_pcm(48_000), &[(PARAM_INTERP_QUALITY, 1.0)]);
    render(&plugin, 1, |_| vec![On(0, 72, 1.0)]);
    assert!(run_until(&plugin, |a| a.derived.is_some() && settled(a)));
    let derived = audio_of(&plugin).derived.as_ref().unwrap();
    assert!(!derived.mirrored());
    assert_eq!(
        (derived.sample_frames, derived.asset.frame_count()),
        (48_000, 48_000)
    );

    // The band copies are filtered forward, then mirrored: never the mirrored buffer filtered.
    let source = audio_of(&plugin).asset.clone();
    let request = DeriveRequest {
        cutoff_hz: Some(4_000.0),
        slicer_mode: true,
        ..derived.request
    };
    let built = build_derived(request, &source, &|| false).unwrap();
    let band = built.band.as_ref().unwrap();
    let forward = &derived.asset;
    let left = build_band_limited_asset(forward, 0, 4_000.0, 48_000.0);
    assert_eq!(
        band.left.raw_data(),
        hand_mirrored(&left, 48_000).raw_data()
    );
    assert_eq!(band.right.frame_count(), 96_000);
}

/// At ratio 1 on Cubic, asset and session both at 48 kHz: the reversed slice plays the forward
/// slice's samples in the opposite order, bit for bit outside the fades and the attack.
#[test]
fn a_reversed_slice_at_ratio_1_is_its_forward_output_backwards() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let params = [(PARAM_INTERP_QUALITY, 1.0), (PARAM_ENVELOPE_ACTIVE, 0.0)];
    let forward = slicer(&noise_pcm(48_000), &divisions_reversed(4, &[]), &params);
    let reversed = slicer(&noise_pcm(48_000), &divisions_reversed(4, &[1]), &params);
    let (a, b) = {
        let audio = audio_of(&forward);
        audio.slice_span(&shared_of(&forward).params, &slice_of(&forward, BASE + 1))
    };
    let n = (b - a) as usize;
    assert!(n > 10_000, "slice of {n} frames");
    let play = |plugin: &TestPlugin| {
        render(plugin, 60, |b| {
            if b == 0 {
                vec![On(0, BASE + 1, 1.0)]
            } else {
                vec![]
            }
        })
    };
    let (fl, fr) = play(&forward);
    let (rl, rr) = play(&reversed);
    for i in 100..n - 100 {
        assert_eq!(fl[i].to_bits(), rl[n - 1 - i].to_bits(), "left at {i}");
        assert_eq!(fr[i].to_bits(), rr[n - 1 - i].to_bits(), "right at {i}");
    }
    assert!(rl[n..].iter().all(|&s| s == 0.0), "ends with its span");
}

/// Seven semitones up on Cubic (the band copies play) and stretched to the song: the worker's
/// mirror sounds exactly as a reversed copy of the same build made by hand.
#[test]
fn a_reversed_slice_up_7_and_stretched_plays_a_hand_reversed_copy_of_its_build() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(
        &noise_pcm(48_000),
        &divisions_reversed(4, &[1]),
        &[
            (PARAM_INTERP_QUALITY, 1.0),
            (PARAM_ENVELOPE_ACTIVE, 0.0),
            (PARAM_COARSE_TUNE, 7.0),
            (PARAM_STRETCH, 1.0),
            (PARAM_SAMPLE_TEMPO, 100.0),
        ],
    );
    plugin.set_transport_tempo(Some(120.0));
    // A note asks for the band copies and the stretch together.
    render(&plugin, 1, |_| vec![On(0, BASE + 1, 1.0)]);
    offer_requested_build(&plugin);
    render(&plugin, 1, |_| vec![]);
    let audio = audio_of(&plugin);
    assert!(settled(audio));
    let installed = audio.derived.as_ref().unwrap();
    assert!(installed.band.is_some() && installed.map.is_some() && installed.mirrored());
    let play = || {
        plugin.reset();
        render(&plugin, 40, |b| {
            if b == 0 {
                vec![On(0, BASE + 1, 1.0)]
            } else {
                vec![]
            }
        })
    };
    let built = play();
    assert!(built.0.iter().any(|s| s.abs() > 0.01), "it sounds");
    // SAFETY: nothing else processes this instance while the test runs.
    let audio = unsafe { Plugin::audio_of(plugin.ptr()) };
    let old = audio.derived.take().unwrap();
    let frames = old.sample_frames;
    let band = old.band.as_ref().unwrap();
    audio.derived = Some(Box::new(Derived {
        request: old.request,
        asset: hand_mirrored(&old.asset, frames),
        sample_frames: frames,
        band: Some(BandLimited {
            cutoff_hz: band.cutoff_hz,
            left: hand_mirrored(&band.left, frames),
            right: hand_mirrored(&band.right, frames),
        }),
        map: old.map.clone(),
    }));
    let by_hand = play();
    assert!(built == by_hand, "the worker's mirror is the hand-made one");
}

#[test]
fn a_reverse_toggle_or_a_moved_edge_starts_no_build() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&ramp_pcm(), &divisions_reversed(4, &[]), &[]);
    let builds = || {
        shared_of(&plugin)
            .derive
            .worker_builds
            .load(Ordering::Relaxed)
    };
    let blocks = |n| {
        render(&plugin, n, |b| {
            if b == 0 {
                vec![On(0, BASE, 1.0)]
            } else {
                vec![]
            }
        })
    };
    blocks(4);
    // The first reversed slice, a second, and a moved edge: table edits only.
    assert!(set_settings(&plugin, &divisions_reversed(4, &[0])));
    let (l, _) = blocks(4);
    assert!(l[100] > ramp_at(10_000), "reversed: {}", l[100]);
    assert!(set_settings(&plugin, &divisions_reversed(4, &[0, 2])));
    blocks(4);
    let mut table = SliceTable::from_bytes(&divisions_reversed(4, &[0, 2])).0;
    let second = table.resolve(&[], 1.0, 120.0, 0.0, 1.0).slices[1];
    assert!(table.move_slice(&second, 0.3));
    assert!(set_settings(&plugin, &table.to_bytes()));
    blocks(4);
    std::thread::sleep(std::time::Duration::from_millis(50));
    assert_eq!(
        builds(),
        0,
        "the worker built nothing, the first reverse included"
    );
    assert!(audio_of(&plugin).has_mirror());
}

/// The state of a Slicer with slice 1 reversed, as a host saves it (its sample comes as raw
/// PCM after it).
fn reversed_slicer_state() -> Vec<u8> {
    slicer(&ramp_pcm(), &divisions_reversed(4, &[0]), &[])
        .save()
        .unwrap()
}

/// A reversed slice 0 of the ramp starts near its top (12 000), not near 0.
fn plays_reversed(left: &[f32]) -> bool {
    (left[100] - ramp_at(12_000 - 101)).abs() < 2e-3
}

#[test]
fn a_slicer_loaded_from_state_plays_its_first_note_reversed_also_in_a_render() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let state = reversed_slicer_state();
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(plugin.load(&state));
    assert!(plugin.load(&ramp_pcm()));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_timed(None, &mut l, &mut r, &[On(0, BASE, 1.0)]);
    assert!(plays_reversed(&l), "first block: {}", l[100]);

    // An export renders from its first block the same way.
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(plugin.load(&state));
    assert!(plugin.load(&ramp_pcm()));
    let (l, _) = plugin.render(&[On(0, BASE, 1.0)], 512, 512);
    assert!(plays_reversed(&l), "rendered: {}", l[100]);
}

#[test]
fn a_reversed_slice_plays_forward_until_the_mirror_is_installed() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&ramp_pcm(), &[]);
    assert!(set_settings(&plugin, &divisions_reversed(4, &[0])));
    // Into Slicer mode and a note in the same block: the build is asked for at its end.
    let (l, _) = render(&plugin, 1, |_| {
        vec![Param(0, PARAM_MODE, 1.0), On(0, BASE, 1.0)]
    });
    assert!(
        (l[100] - ramp_at(100)).abs() < 2e-3,
        "forward meanwhile: {}",
        l[100]
    );
    assert!(run_until(&plugin, |a| a.has_mirror() && settled(a)));
    plugin.reset();
    let (l, _) = render(&plugin, 1, |_| vec![On(0, BASE, 1.0)]);
    assert!(plays_reversed(&l), "reversed after: {}", l[100]);
}

/// A reversed slice struck while a Playback voice still fades from the switch into Slicer
/// mode plays forward even with the mirror installed: Playback's loop, still held for that
/// voice, would wrap a read in the mirror back into the loop.
#[test]
fn a_reversed_slice_plays_forward_while_a_playback_voice_holds_its_loop() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(
        &ramp_pcm(),
        &[
            (PARAM_LOOP_MODE, 1.0),
            (PARAM_LOOP_START, 0.25),
            (PARAM_LOOP_END, 0.75),
        ],
    );
    assert!(set_settings(&plugin, &divisions_reversed(4, &[1])));
    let block = |events: &[clap_test_host::TimedEvent]| {
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        plugin.process_events(None, &mut l, &mut r, &EventList::new(events));
    };
    block(&[On(0, 60, 1.0)]);
    block(&[Param(0, PARAM_MODE, 1.0)]);
    offer_requested_build(&plugin);
    block(&[On(0, BASE + 1, 1.0)]);
    let audio = audio_of(&plugin);
    assert!(audio.has_mirror(), "the mirrored build is installed");
    assert_eq!(
        audio.voice_pool.active_voice_count(),
        2,
        "the Playback voice fades"
    );
    let len = audio.sample_frames() as f64;
    assert!(playhead(&plugin).unwrap() < len, "the slice plays forward");
}

/// A Slicer whose stretch lands while a note sounds (no tempo until `tempo`), the note started
/// in the first block.
fn stretch_lands_under(key: i16) -> (TestPlugin, f64, f64, usize, usize) {
    let plugin = slicer(
        &noise_pcm(96_000),
        &divisions_reversed(4, &[1]),
        &[
            (PARAM_STRETCH, 1.0),
            (PARAM_SAMPLE_TEMPO, 100.0),
            (PARAM_ENVELOPE_ACTIVE, 0.0),
        ],
    );
    render(&plugin, 4, |b| {
        if b == 0 {
            vec![On(0, key, 1.0)]
        } else {
            vec![]
        }
    });
    let old_len = audio_of(&plugin).sample_frames();
    plugin.set_transport_tempo(Some(120.0));
    render(&plugin, 1, |_| vec![]);
    offer_requested_build(&plugin);
    let before = playhead(&plugin).expect("sounding");
    let builds = audio_of(&plugin).installed_builds;
    render(&plugin, 1, |_| vec![]);
    assert_eq!(audio_of(&plugin).installed_builds, builds + 1, "landed");
    let after = playhead(&plugin).expect("still sounding");
    let new_len = audio_of(&plugin).sample_frames();
    (plugin, before, after, old_len, new_len)
}

/// The last slice ends at the sample's end, L: through the retime it stays in the forward half
/// and ends at the new L. A reversed slice's voice keeps its place in the mirror, frame f
/// going to 2L' - map(2L - f).
#[test]
fn a_stretch_landing_keeps_an_end_at_l_forward_and_a_mirror_voice_in_the_mirror() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let (plugin, before, after, old_len, new_len) = stretch_lands_under(BASE + 3);
    assert!(new_len < old_len, "stretched shorter");
    assert!(before < old_len as f64 && after < new_len as f64, "forward");
    let mut longest = after;
    while let Some(p) = playhead(&plugin) {
        longest = longest.max(p);
        render(&plugin, 1, |_| vec![]);
    }
    assert!(
        longest < new_len as f64,
        "ended at the new L, never in the mirror: {longest}"
    );

    let (plugin, before, after, old_len, new_len) = stretch_lands_under(BASE + 1);
    let (old_len, new_len) = (old_len as f64, new_len as f64);
    assert!(before >= old_len, "in the mirror before: {before}");
    let audio = audio_of(&plugin);
    let map = audio.derived.as_ref().unwrap().map.as_ref().unwrap();
    let expected = 2.0 * new_len - map.map_frame(2.0 * old_len - before.round()) + 256.0;
    assert!(
        (after - expected).abs() < 1e-6,
        "after {after}, expected {expected}"
    );
    assert!(after >= new_len, "still in the mirror");
}

#[test]
fn switching_to_playback_with_a_mirror_voice_fades_it_and_reads_nothing_past_the_sample() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&level_pcm(), &divisions_reversed(4, &[1]), &[]);
    let len = audio_of(&plugin).sample_frames() as f64;
    let mut out = render(&plugin, 10, |b| {
        if b == 0 {
            vec![On(0, BASE + 1, 1.0)]
        } else {
            vec![]
        }
    })
    .0;
    assert!(playhead(&plugin).unwrap() >= len, "in the mirror");
    // 64-frame blocks, so the Mode's 5 ms fade outlasts the switch block.
    let block = |events: &[clap_test_host::TimedEvent]| {
        let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
        plugin.process_events(None, &mut l, &mut r, &EventList::new(events));
        l
    };
    out.extend(block(&[Param(0, PARAM_MODE, 0.0)]));
    // The mirror-less build is here at once: it waits while the voice still fades.
    let request = audio_of(&plugin).requested.expect("asked for");
    assert!(!request.slicer_mode);
    let source = audio_of(&plugin).asset.clone();
    let shared = shared_of(&plugin);
    shared.derive.results.collect_retired();
    let build = build_derived(request, &source, &|| false).unwrap();
    shared.derive.results.offer(Box::new(build));
    let mut deferred = false;
    for _ in 0..20 {
        out.extend(block(&[]));
        let audio = audio_of(&plugin);
        if let Some(p) = playhead(&plugin) {
            assert!(
                audio.has_mirror(),
                "the mirror stays while a voice reads it"
            );
            deferred |= p >= len;
        }
    }
    assert!(
        deferred,
        "a voice was still in the mirror after the build arrived"
    );
    assert!(out.len() > 2_560 + 300);
    assert!(largest_step(&out, 2_000..out.len()) <= fade_slope());
    assert_eq!(audio_of(&plugin).voice_pool.active_voice_count(), 0);
    assert!(
        out[2_560 + 400..].iter().all(|&s| s == 0.0),
        "gone after the fade"
    );
    assert!(run_until(&plugin, settled));
    let audio = audio_of(&plugin);
    assert!(!audio.has_mirror());
    assert_eq!(audio.render_asset().frame_count(), 48_000);
}

fn largest_step(out: &[f32], range: std::ops::Range<usize>) -> f32 {
    crate::slice_play_tests::largest_step(out, range)
}

#[test]
fn playback_after_a_round_trip_through_slicer_mode_renders_bit_for_bit() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let never_left = playback_render_hash(&playback_sampler(1.0), [60, 55, 48, 57]);
    let plugin = playback_sampler(1.0);
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    assert!(run_until(&plugin, |a| a.has_mirror() && settled(a)));
    plugin.flush_values(&[(PARAM_MODE, 0.0)]);
    assert!(run_until(&plugin, |a| !a.has_mirror() && settled(a)));
    assert_eq!(audio_of(&plugin).render_asset().frame_count(), 24_000);
    assert_eq!(playback_render_hash(&plugin, [60, 55, 48, 57]), never_left);
}

/// The host's undo reloads the whole state and then the sample as raw PCM.
#[test]
fn undo_and_redo_of_the_mode_change_take_the_state_load_path_both_ways() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&ramp_pcm(), &[]);
    assert!(set_settings(&plugin, &divisions_reversed(4, &[0])));
    let playback = plugin.save().unwrap();
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    assert!(run_until(&plugin, |a| a.has_mirror() && settled(a)));
    let slicer = plugin.save().unwrap();

    assert!(plugin.load(&playback) && plugin.load(&ramp_pcm()));
    render(&plugin, 1, |_| vec![]);
    let audio = audio_of(&plugin);
    assert!(!audio.has_mirror() && audio.render_asset().frame_count() == 48_000);
    assert!(run_until(&plugin, settled));
    assert!(!audio_of(&plugin).has_mirror(), "and none asked for");

    assert!(plugin.load(&slicer) && plugin.load(&ramp_pcm()));
    let (l, _) = render(&plugin, 1, |_| vec![On(0, BASE, 1.0)]);
    assert!(plays_reversed(&l), "redo: {}", l[100]);
}

#[test]
fn a_mode_change_while_a_stretch_builds_ends_with_the_last_request_installed() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(
        &noise_pcm(480_000),
        &[(PARAM_STRETCH, 1.0), (PARAM_SAMPLE_TEMPO, 100.0)],
    );
    for (mode, tempo, ratio_q) in [(1.0, 120.0, 853), (0.0, 110.0, 931)] {
        // A new tempo starts a stretch, and the Mode changes right after it (whether the
        // build is still running by then is the machine's speed: only the end state counts).
        plugin.set_transport_tempo(Some(tempo));
        render(&plugin, 1, |_| vec![]);
        plugin.flush_values(&[(PARAM_MODE, mode)]);
        assert!(run_until(&plugin, settled));
        let derived = audio_of(&plugin).derived.as_ref().unwrap();
        assert_eq!(derived.request.ratio_q, ratio_q);
        assert_eq!(derived.mirrored(), mode == 1.0);
        let mirror = if mode == 1.0 { 2 } else { 1 };
        assert_eq!(derived.asset.frame_count(), mirror * derived.sample_frames);
    }
}

#[test]
fn the_readout_runs_right_to_left_over_a_reversed_slice() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = slicer(&level_pcm(), &divisions_reversed(4, &[1]), &[]);
    let ext = unsafe { plugin.extension::<ClapPluginSamplerPlayhead>(CLAP_EXT_SAMPLER_PLAYHEAD) }
        .expect("playhead extension");
    let mut readouts = Vec::new();
    for block in 0..40 {
        render(&plugin, 1, |_| {
            if block == 0 {
                vec![On(0, BASE + 1, 1.0)]
            } else {
                vec![]
            }
        });
        let mut at = 0.0f32;
        assert!(unsafe { (ext.get)(plugin.ptr(), &mut at) });
        readouts.push(at);
    }
    assert!(
        (readouts[0] - (24_000.0 - 256.0) / 48_000.0).abs() < 1e-4,
        "{}",
        readouts[0]
    );
    assert!(readouts.windows(2).all(|w| w[1] < w[0]), "right to left");
    assert!(readouts.iter().all(|r| (0.25..=0.5).contains(r)));
}

#[test]
fn process_neither_allocates_nor_frees_installing_a_mirrored_build_or_leaving_one() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&level_pcm(), &[]);
    assert!(set_settings(&plugin, &divisions_reversed(4, &[1])));
    let into_slicer = EventList::new(&[Param(0, PARAM_MODE, 1.0)]);
    let note = EventList::new(&[On(0, BASE + 1, 1.0)]);
    let out_of_slicer = EventList::new(&[Param(0, PARAM_MODE, 0.0)]);
    let none = EventList::new(&[]);
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    plugin.process_events(None, &mut l, &mut r, &none);
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    let wait_for = |events: &EventList, done: &dyn Fn(&AudioState) -> bool| {
        let (mut l, mut r) = ([0.0f32; 64], [0.0f32; 64]);
        plugin.process_events(None, &mut l, &mut r, events);
        for _ in 0..10_000 {
            if done(audio_of(&plugin)) {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_micros(500));
            plugin.process_events(None, &mut l, &mut r, &none);
        }
        false
    };
    assert!(wait_for(&into_slicer, &|a| a.has_mirror()));
    assert!(wait_for(&note, &|a| a.voice_pool.active_voice_count() == 1));
    for _ in 0..50 {
        plugin.process_events(None, &mut l, &mut r, &none);
    }
    assert!(playhead(&plugin).unwrap() >= 48_000.0, "in the mirror");
    assert!(wait_for(&out_of_slicer, &|a| !a.has_mirror()));
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "no allocation");
    assert_eq!(alloc_counter::thread_free_count(), frees, "no free");
}

#[test]
fn the_mirrored_build_is_freed_once_back_in_playback_mode() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let live = || LIVE_MIRRORS.load(Ordering::Relaxed);
    let before = live();
    let plugin = slicer(&noise_pcm(48_000), &divisions_reversed(4, &[]), &[]);
    assert_eq!(live(), before + 1, "the Slicer's build");
    plugin.flush_values(&[(PARAM_MODE, 0.0)]);
    assert!(run_until(&plugin, |a| !a.has_mirror() && settled(a)));
    plugin.on_main_thread();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while live() != before && std::time::Instant::now() < deadline {
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(live(), before, "freed off the audio thread");
}
