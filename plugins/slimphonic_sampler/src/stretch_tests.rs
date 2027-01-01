//! Tests: Stretch with the transport tempo: the derived asset and voices across installs.
//! Stretch to the song tempo, through the real C ABI against
//! `clap_test_host`'s host (which can send a transport tempo).

use super::*;
use crate::derive::*;
use clap_test_host::TestPlugin;

const BLOCK: usize = 256;

/// Stereo raw PCM of `frames` frames, `value_at(i)` on both channels.
fn pcm_of(frames: u32, mut value_at: impl FnMut(u32) -> f32) -> Vec<u8> {
    let mut bytes = CLAP_SAMPLER_SAMPLE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&frames.to_le_bytes());
    for i in 0..frames {
        for _ in 0..2 {
            bytes.extend_from_slice(&value_at(i).to_le_bytes());
        }
    }
    bytes
}

fn sine_pcm(frames: u32, hz: f32) -> Vec<u8> {
    pcm_of(frames, |i| {
        0.5 * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin()
    })
}

fn audio(plugin: &TestPlugin) -> &AudioState {
    // SAFETY: the test thread is the only one processing this instance.
    unsafe { Plugin::audio_of(plugin.ptr()) }
}

fn shared(plugin: &TestPlugin) -> &Shared {
    // SAFETY: as above; `Shared` is made for concurrent reads.
    unsafe { Plugin::shared_of(plugin.ptr()) }
}

/// One block of `BLOCK` frames (note-ons for `keys` on its first
/// frame); the left channel.
fn block(plugin: &TestPlugin, keys: &[i16]) -> Vec<f32> {
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    plugin.process(None, &mut l, &mut r, keys);
    l
}

/// Blocks (a millisecond apart, so the worker runs) until `done` holds,
/// at most 5 s.
fn run_until(plugin: &TestPlugin, done: impl Fn(&AudioState) -> bool) -> bool {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while std::time::Instant::now() < deadline {
        block(plugin, &[]);
        if done(audio(plugin)) {
            return true;
        }
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    false
}

fn installed_ratio(a: &AudioState) -> u32 {
    a.current_key().2
}

/// A Sampler holding `pcm` with `params` set and a transport at `tempo`
/// BPM, rested until its first block has run.
fn sampler(pcm: &[u8], params: &[(u32, f64)], tempo: Option<f64>) -> TestPlugin {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(plugin.load(pcm));
    plugin.flush_values(params);
    plugin.set_transport_tempo(tempo);
    block(&plugin, &[]);
    block(&plugin, &[]);
    plugin
}

const STRETCH_100: [(u32, f64); 3] = [
    (PARAM_STRETCH, 1.0),
    (PARAM_SAMPLE_TEMPO, 100.0),
    (PARAM_ENVELOPE_ACTIVE, 0.0),
];

/// Blocks of the note on `key` until no voice is left (at most 5 s of
/// audio); the left channel.
fn play_out(plugin: &TestPlugin, key: i16) -> Vec<f32> {
    let mut out = block(plugin, &[key]);
    while audio(plugin).voice_pool.active_voice_count() > 0 && out.len() < 240_000 {
        out.extend(block(plugin, &[]));
    }
    out
}

#[test]
fn stretch_off_renders_as_before() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let pcm = {
        // Noise, the harshest signal for a changed render path.
        let mut seed = 0x2468_ace1u32;
        pcm_of(20_000, |_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5
        })
    };
    // A Step is there too: with Stretch off it stays a rate.
    let untouched = sampler(&pcm, &[(PARAM_COARSE_TUNE, 7.0)], Some(120.0));
    let stretch_off = sampler(
        &pcm,
        &[
            (PARAM_STRETCH, 0.0),
            (PARAM_SAMPLE_TEMPO, 100.0),
            (PARAM_KEEP_ONSETS, 0.0),
            (PARAM_COARSE_TUNE, 7.0),
        ],
        Some(90.0),
    );
    assert_eq!(play_out(&untouched, 60), play_out(&stretch_off, 60));
    assert_eq!(audio(&stretch_off).installed_builds, 0, "nothing built");
}

/// Stretch switched with a note struck before the new build lands: the note ends up at the
/// pitch of one struck after it, with Step counted once whether the build carries it or not.
#[test]
fn a_note_struck_before_the_build_lands_takes_step_once() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let pcm = sine_pcm(96_000, 440.0);
    let cycles = |plugin: &TestPlugin| {
        let out: Vec<f32> = (0..16).flat_map(|_| block(plugin, &[])).collect();
        out.windows(2)
            .filter(|w| (w[0] < 0.0) != (w[1] < 0.0))
            .count()
    };
    for to in [1.0, 0.0] {
        let params = [
            (PARAM_STRETCH, 1.0 - to),
            (PARAM_SAMPLE_TEMPO, 120.0),
            (PARAM_ENVELOPE_ACTIVE, 0.0),
            (PARAM_COARSE_TUNE, 12.0),
            (PARAM_LOOP_MODE, 1.0),
        ];
        let plugin = sampler(&pcm, &params, Some(120.0));
        let landed = |stretch: bool| {
            move |a: &AudioState| a.requested.is_none() && a.current_key().5.is_some() == stretch
        };
        assert!(run_until(&plugin, landed(to == 0.0)));
        plugin.flush_values(&[(PARAM_STRETCH, to)]);
        block(&plugin, &[60]);
        assert!(run_until(&plugin, landed(to == 1.0)));
        let heard = cycles(&plugin);
        // 880 Hz over 4096 frames.
        assert!((148..=153).contains(&heard), "Stretch to {to}: {heard}");
    }
}

#[test]
fn a_100_bpm_loop_at_120_plays_shorter_by_100_over_120() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
    assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
    let frames = play_out(&plugin, 60).len();
    // 853/1024, the quantised 100/120, of one second; the playing
    // length is only seen to a block.
    let expected = (48_000.0 * 853.0 / 1024.0) as usize;
    assert!(
        frames.abs_diff(expected) <= BLOCK,
        "{frames} frames, expected about {expected} (100/120 of 48000 is 40000)"
    );
    assert!(frames < 41_000);
}

#[test]
fn the_pitch_is_unchanged_by_stretch() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
    assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
    let hz = tone_hz(&play_out(&plugin, 60), 4_800..33_600);
    assert!((hz - 440.0).abs() < 2.0, "{hz} Hz");
}

/// A tone's frequency in `x[range]` at 48 kHz, from its rising zero crossings, interpolated.
fn tone_hz(x: &[f32], range: std::ops::Range<usize>) -> f64 {
    let mut crossings = Vec::new();
    for i in range {
        if x[i] <= 0.0 && x[i + 1] > 0.0 {
            crossings.push(i as f64 + (-x[i] / (x[i + 1] - x[i])) as f64);
        }
    }
    assert!(
        crossings.len() > 100,
        "a tone: {} crossings",
        crossings.len()
    );
    let span = crossings.last().unwrap() - crossings[0];
    (crossings.len() - 1) as f64 * 48_000.0 / span
}

/// A build of a one second 440 Hz mono tone at `ratio_q` with `tune_cents` baked in.
fn tuned_build(ratio_q: u32, tune_cents: i32) -> Derived {
    let tone: Vec<f32> = (0..48_000)
        .map(|i| 0.5 * (std::f32::consts::TAU * 440.0 * i as f32 / 48_000.0).sin())
        .collect();
    let source = SampleAsset::new(1, 48_000, tone);
    let request = DeriveRequest {
        generation: 0,
        toggles: source.edits(),
        cutoff_hz: None,
        ratio_q,
        keep_onsets: false,
        tune_cents: Some(tune_cents),
        slicer_mode: false,
    };
    build_derived(request, &source, &|| false).unwrap()
}

#[test]
fn a_tune_under_stretch_moves_the_pitch_and_keeps_the_length() {
    for ratio_q in [RATIO_ONE, 853, 1500] {
        let plain = tuned_build(ratio_q, 0);
        let up = tuned_build(ratio_q, 700);
        assert_eq!(up.sample_frames, plain.sample_frames, "ratio_q {ratio_q}");
        assert_eq!(up.asset.frame_count(), plain.asset.frame_count());
        let hz = tone_hz(up.asset.raw_data(), 4_800..up.sample_frames - 4_800);
        let cents = 1200.0 * (hz / (440.0 * 2f64.powf(7.0 / 12.0))).log2();
        assert!(
            cents.abs() < 2.0,
            "ratio_q {ratio_q}: {hz} Hz, {cents} cents off"
        );
    }
}

#[test]
fn a_slices_place_in_played_time_is_unchanged_by_the_tune() {
    let (plain, up_build) = (tuned_build(853, 0), tuned_build(853, 700));
    let (plain, up) = (plain.map.as_ref().unwrap(), up_build.map.as_ref().unwrap());
    // The map ends where the resampled asset does, or a sounding voice is retimed wrongly.
    assert_eq!(up.knots().last().unwrap().1, up_build.sample_frames as f64);
    for p in [0.1, 0.25, 0.5, 0.9] {
        let (a, b) = (plain.map_fraction(p), up.map_fraction(p));
        assert!((a - b).abs() * 40_000.0 < 1.0, "{p}: {a} against {b}");
    }
}

#[test]
fn a_tune_change_under_one_cent_does_not_rebuild_and_a_cent_does() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
    assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
    let builds = audio(&plugin).installed_builds;
    plugin.flush_values(&[(PARAM_FINE_TUNE, 0.4)]);
    for _ in 0..100 {
        block(&plugin, &[]);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(audio(&plugin).installed_builds, builds);
    assert!(lock(&shared(&plugin).derive.request).is_none());
    plugin.flush_values(&[(PARAM_FINE_TUNE, 1.0)]);
    assert!(run_until(&plugin, |a| a.current_key().5 == Some(1)));
}

#[test]
fn a_tempo_change_under_one_1024th_does_not_rebuild() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
    assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
    let builds = audio(&plugin).installed_builds;
    // 100/120.05 is still 853/1024.
    plugin.set_transport_tempo(Some(120.05));
    for _ in 0..100 {
        block(&plugin, &[]);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(audio(&plugin).installed_builds, builds);
    assert!(audio(&plugin).requested.is_none());
    assert!(lock(&shared(&plugin).derive.request).is_none());
}

#[test]
fn a_tempo_change_over_it_rebuilds_once() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
    assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
    let builds = audio(&plugin).installed_builds;
    // 100/125 is 819/1024.
    plugin.set_transport_tempo(Some(125.0));
    assert!(run_until(&plugin, |a| installed_ratio(a) == 819));
    for _ in 0..100 {
        block(&plugin, &[]);
        std::thread::sleep(std::time::Duration::from_millis(1));
    }
    assert_eq!(audio(&plugin).installed_builds, builds + 1);
}

#[test]
fn a_non_positive_transport_tempo_keeps_the_last_ratio() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, Some(120.0));
    assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
    let builds = audio(&plugin).installed_builds;
    for bad in [0.0, -90.0, f64::NAN, f64::INFINITY] {
        plugin.set_transport_tempo(Some(bad));
        for _ in 0..50 {
            block(&plugin, &[]);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        assert_eq!(audio(&plugin).song_tempo, Some(120.0), "tempo {bad}");
    }
    assert_eq!(audio(&plugin).installed_builds, builds);
    assert_eq!(installed_ratio(audio(&plugin)), 853);
}

#[test]
fn no_tempo_from_the_host_means_no_stretch() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let plugin = sampler(&sine_pcm(48_000, 440.0), &STRETCH_100, None);
    for _ in 0..100 {
        block(&plugin, &[]);
    }
    assert_eq!(audio(&plugin).song_tempo, None);
    assert_eq!(audio(&plugin).installed_builds, 0);
}

#[test]
fn the_loop_follows_the_stretch() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut params = STRETCH_100.to_vec();
    params.extend([
        (PARAM_LOOP_MODE, 1.0),
        (PARAM_LOOP_START, 0.25),
        (PARAM_LOOP_END, 0.5),
    ]);
    let plugin = sampler(&sine_pcm(48_000, 440.0), &params, Some(120.0));
    assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
    let (loop_settings, len, map) = {
        let a = audio(&plugin);
        let params = &shared(&plugin).params;
        let map = a.derived.as_ref().unwrap().map.clone().expect("stretched");
        (a.loop_settings(params), a.render_asset().frame_count(), map)
    };
    let mapped = |p: f64| (map.map_fraction(p) * len as f64).round() as usize;
    assert_eq!(
        (loop_settings.start, loop_settings.end),
        (mapped(0.25), mapped(0.5))
    );
    // Two seconds of a note is longer than the stretched sample: it
    // has wrapped, and the panel's playhead sits inside the loop.
    let mut out = block(&plugin, &[60]);
    while out.len() < 96_000 {
        out.extend(block(&plugin, &[]));
    }
    assert_eq!(audio(&plugin).voice_pool.active_voice_count(), 1);
    let mut at = 0.0f32;
    let ext = unsafe { plugin.extension::<ClapPluginSamplerPlayhead>(CLAP_EXT_SAMPLER_PLAYHEAD) }
        .expect("playhead extension");
    assert!(unsafe { (ext.get)(plugin.ptr(), &mut at) });
    assert!((0.24..=0.51).contains(&at), "playhead at {at}");
}

#[test]
fn a_voice_playing_when_the_stretched_asset_lands_continues_at_the_same_place() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut params = STRETCH_100.to_vec();
    params.extend([(PARAM_KEEP_ONSETS, 0.0), (PARAM_LOOP_MODE, 1.0)]);
    // No tempo yet: the note starts on the unstretched sample. It loops
    // so it outlasts the build, however slow.
    let plugin = sampler(&sine_pcm(384_000, 440.0), &params, None);
    let mut out = block(&plugin, &[60]);
    for _ in 0..10 {
        out.extend(block(&plugin, &[]));
    }
    plugin.set_transport_tempo(Some(120.0));
    let mut before = (0.0, 384_000usize);
    let mut after = None;
    let mut install_at = 0;
    for _ in 0..2_000 {
        before = (
            audio(&plugin).voice_pool.newest_voice_playhead().unwrap().0,
            audio(&plugin).render_asset().frame_count(),
        );
        let builds = audio(&plugin).installed_builds;
        install_at = out.len();
        out.extend(block(&plugin, &[]));
        if audio(&plugin).installed_builds > builds {
            after = Some((
                audio(&plugin).voice_pool.newest_voice_playhead().unwrap().0,
                audio(&plugin).render_asset().frame_count(),
            ));
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(4));
    }
    let after = after.expect("the stretched asset landed under a playing note");
    assert!(after.1 < before.1, "the new asset is shorter");
    // One block later, in the same place of the sample.
    let moved = (after.0 - BLOCK as f64) / after.1 as f64;
    assert!(
        (moved - before.0 / before.1 as f64).abs() < 0.002,
        "before {before:?} after {after:?}"
    );
    for _ in 0..40 {
        out.extend(block(&plugin, &[]));
    }
    // The one step into the install block is the old signal's level
    // down to the fade-in's silence (the accepted residual: at most the
    // tone's peak); every other step is the tone's own, bounded by
    // 2*pi*440/48000*0.5 = 0.029.
    let steps: Vec<f32> = out.windows(2).map(|w| (w[1] - w[0]).abs()).collect();
    let boundary = install_at - 1;
    assert!(
        steps[boundary] <= 0.5 + 1e-3,
        "boundary step {}",
        steps[boundary]
    );
    let worst = (0..steps.len())
        .filter(|&i| i != boundary)
        .map(|i| steps[i])
        .fold(0.0, f32::max);
    assert!(worst < 0.1, "largest step {worst}");
}

#[test]
fn a_looping_voice_far_past_the_sample_end_survives_the_install() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let mut params = STRETCH_100.to_vec();
    params.push((PARAM_LOOP_MODE, 1.0));
    let plugin = sampler(&sine_pcm(48_000, 440.0), &params, None);
    // Two and a half loops: the raw playhead is far past the end.
    let mut blocks = 0;
    while blocks < 470 {
        block(&plugin, if blocks == 0 { &[60] } else { &[] });
        blocks += 1;
    }
    plugin.set_transport_tempo(Some(120.0));
    assert!(run_until(&plugin, |a| installed_ratio(a) == 853));
    let a = audio(&plugin);
    let (head, _) = a
        .voice_pool
        .newest_voice_playhead()
        .expect("still sounding");
    assert!(
        head < a.render_asset().frame_count() as f64,
        "playhead {head}"
    );
}

#[test]
fn the_derived_asset_reads_raw() {
    let data = (0..2000).map(|i| ((i * 37 % 101) as f32 - 50.0) / 60.0);
    let mut source = SampleAsset::new(2, 48_000, data.collect());
    let mut request = DeriveRequest {
        generation: 0,
        toggles: Default::default(),
        cutoff_hz: None,
        ratio_q: RATIO_ONE,
        keep_onsets: false,
        tune_cents: None,
        slicer_mode: false,
    };
    request.toggles.reverse = true;
    request.toggles.normalize = Some(sample_asset::NormalizeMode::Peak);
    let derived = build_derived(request, &source, &|| false).unwrap();
    assert!(derived.asset.edits_are_identity());
    source.set_edits(request.toggles);
    let edited = (0..2000).map(|i| source.read_edited(i % 2, i as i64 / 2));
    assert!(derived.asset.raw_data().iter().copied().eq(edited));
}

#[test]
fn a_stale_build_is_aborted() {
    let _serial = crate::handoff_tests::SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let source = SampleAsset::new(1, 48_000, vec![0.25; 48_000]);
    let request = DeriveRequest {
        generation: 0,
        toggles: source.edits(),
        cutoff_hz: None,
        ratio_q: 853,
        keep_onsets: false,
        tune_cents: None,
        slicer_mode: false,
    };
    assert!(build_derived(request, &source, &|| true).is_none());
    assert!(build_derived(request, &source, &|| false).is_some());

    // Two requests in quick succession: only the newer one installs.
    let noise = {
        let mut seed = 7u32;
        pcm_of(480_000, |_| {
            seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (seed >> 9) as f32 / (1u32 << 23) as f32 - 0.5
        })
    };
    let plugin = sampler(&noise, &STRETCH_100, Some(120.0));
    plugin.set_transport_tempo(Some(150.0));
    assert!(run_until(&plugin, |a| a.installed_builds > 0));
    let installed = installed_ratio(audio(&plugin));
    assert!(installed == 683 || installed == 853, "{installed}");
    assert!(run_until(&plugin, |a| installed_ratio(a) == 683));
    assert!(audio(&plugin).installed_builds <= 2);
}

#[test]
fn a_ratio_past_four_is_kept_and_a_zero_tempo_never_asks_for_a_zero_ratio() {
    let plugin = sampler(&sine_pcm(4_800, 440.0), &STRETCH_100, Some(40.0));
    let params = &shared(&plugin).params;
    params.sample_tempo.set(300.0);
    assert_eq!(audio(&plugin).wanted_ratio_q(params), 7680);
    params.sample_tempo.set(0.0);
    assert_eq!(audio(&plugin).wanted_ratio_q(params), RATIO_ONE);
}
