//! Tests: resolving the slice table where the sample arrives, the detector's two ways in,
//! the base key, the zero-crossing snap, and handing tables to `process` (C1).

use super::*;
use crate::handoff_tests::{raw_pcm, shaped_pcm, state_blob, state_with_path, write_wav, SERIAL};
use crate::slices_tests::{default_values, get_settings, sampler, set_settings, slices_ext};
use clap_test_host::{param_event, TestPlugin};
use sample_asset::{SliceKnobs, SliceMethod, SliceTable, SLICE_SNAP_WINDOW_SECS};
use std::time::{Duration, Instant};

/// Bursts of noise this many frames apart in a second of silence: four clear onsets.
const BURSTS: [u32; 4] = [6_000, 18_000, 30_000, 42_000];

fn bursts_pcm() -> Vec<u8> {
    shaped_pcm(48_000, |i| {
        match BURSTS.iter().find(|&&b| (b..b + 400).contains(&i)) {
            Some(&b) => {
                let n = i.wrapping_mul(2_654_435_761) >> 16;
                let noise = (n & 0xFFFF) as f32 / 32_768.0 - 1.0;
                noise * 0.8 * (1.0 - (i - b) as f32 / 400.0)
            }
            None => 0.0,
        }
    })
}

fn shared_of(plugin: &TestPlugin) -> &Shared {
    // SAFETY: the plugin is alive for the borrow.
    unsafe { super::Plugin::shared_of(plugin.ptr()) }
}

fn audio_of(plugin: &TestPlugin) -> &AudioState {
    // SAFETY: nothing processes this instance while a test reads it.
    unsafe { super::Plugin::audio_of(plugin.ptr()) }
}

fn detector_runs(plugin: &TestPlugin) -> u64 {
    shared_of(plugin)
        .derive
        .detector_runs
        .load(Ordering::Relaxed)
}

fn resolves(plugin: &TestPlugin) -> u64 {
    shared_of(plugin).resolves.load(Ordering::Relaxed)
}

/// What `get_slices` reports: the counts and the slices.
pub(crate) fn get_slices(plugin: &TestPlugin) -> (ClapSamplerSlicesInfo, Vec<ClapSamplerSlice>) {
    let ext = slices_ext(plugin);
    let mut info = ClapSamplerSlicesInfo::default();
    let mut out = [ClapSamplerSlice::default(); CLAP_SAMPLER_MAX_SLICES as usize];
    // SAFETY: `out` holds the capacity passed.
    assert!(unsafe {
        (ext.get_slices)(
            plugin.ptr(),
            &mut info,
            out.as_mut_ptr(),
            CLAP_SAMPLER_MAX_SLICES,
        )
    });
    (info, out[..info.count as usize].to_vec())
}

fn get_onsets(plugin: &TestPlugin) -> i32 {
    let ext = slices_ext(plugin);
    // SAFETY: a null buffer with capacity 0 only asks for the count.
    unsafe { (ext.get_onsets)(plugin.ptr(), std::ptr::null_mut(), 0) }
}

fn block(plugin: &TestPlugin, keys: &[i16]) -> i32 {
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process(None, &mut l, &mut r, keys)
}

fn param_block(plugin: &TestPlugin, id: u32, value: f64) {
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_params(None, &mut l, &mut r, &[param_event(0, id, value)]);
}

fn table_with(method: SliceMethod, knobs: impl FnOnce(&mut SliceKnobs)) -> Vec<u8> {
    let mut table = SliceTable::default();
    table.set_method(method, &[]);
    let mut k = table.knobs();
    knobs(&mut k);
    table.set_knobs(k);
    table.to_bytes()
}

fn divisions(count: u8) -> Vec<u8> {
    table_with(SliceMethod::Divisions, |k| k.count = count)
}

/// Onsets at full Sensitivity: every burst a slice.
fn every_onset() -> Vec<u8> {
    table_with(SliceMethod::Onsets, |k| k.sensitivity = 1.0)
}

#[test]
fn a_slicer_mode_sampler_in_onsets_has_its_slices_before_the_first_block() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    assert!(set_settings(&plugin, &every_onset()));
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    assert!(plugin.load(&bursts_pcm()));
    assert_eq!(detector_runs(&plugin), 1, "found at the load");
    let (info, slices) = get_slices(&plugin);
    assert!(!info.provisional);
    assert_eq!(info.count, 5, "Play Start and the four bursts: {slices:?}");
    for (slice, burst) in slices[1..].iter().zip(BURSTS) {
        let frame = slice.point * 48_000.0;
        assert!((frame - burst as f32).abs() < 300.0, "{frame} near {burst}");
    }
    // The first block already holds them, before its first event.
    block(&plugin, &[60]);
    let audio = audio_of(&plugin);
    assert_eq!(audio.slices.len(), 5);
    assert_eq!(audio.slices.generation, audio.asset_generation);
    // The base key was written at that complete resolve: C3 up, one key each.
    assert_eq!(info.base_key, 48);
    assert_eq!(audio.slices.for_key(48).map(|s| s.start), Some(0.0));
    assert_eq!(
        audio.slices.for_key(52).map(|s| s.start),
        Some(slices[4].start)
    );
    assert!(audio.slices.for_key(53).is_none() && audio.slices.for_key(47).is_none());
}

#[test]
fn a_slicer_mode_sampler_in_divisions_has_them_too_and_ran_no_detector() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    assert!(set_settings(&plugin, &divisions(4)));
    assert!(plugin.load(&bursts_pcm()));
    block(&plugin, &[60]);
    assert_eq!(audio_of(&plugin).slices.len(), 4);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(detector_runs(&plugin), 0);
}

#[test]
fn a_playback_sampler_runs_no_detector_at_load() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    assert!(plugin.load(&bursts_pcm()));
    block(&plugin, &[60]);
    std::thread::sleep(Duration::from_millis(50));
    assert_eq!(detector_runs(&plugin), 0);
    let (info, _) = get_slices(&plugin);
    assert_eq!(info.count, 1, "Play Start alone until onsets are asked for");
}

/// A project load sends the state, then the sample as raw PCM: the points survive both.
#[test]
fn a_project_load_keeps_manual_points_state_then_raw_pcm() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut table = SliceTable::default();
    table.set_method(SliceMethod::Divisions, &[]);
    table.add_point(0.3);
    table.add_point(0.7);
    let mut values = default_values();
    values[PARAM_MODE as usize] = 1.0;
    let plugin = sampler();
    assert!(plugin.load(&state_blob(&values, "", &table.to_bytes())));
    assert!(plugin.load(&bursts_pcm()));
    let (kept, _) = SliceTable::from_bytes(&get_settings(&plugin));
    assert_eq!(kept.manual_points(), table.manual_points());
    let (_, slices) = get_slices(&plugin);
    let manual: Vec<f32> = slices
        .iter()
        .filter(|s| s.manual)
        .map(|s| s.point)
        .collect();
    assert_eq!(manual, [0.3, 0.7]);
    block(&plugin, &[]);
    assert_eq!(audio_of(&plugin).slices.len(), slices.len());
}

/// Undo reloads the state: the sample already playing keeps its asset and voices.
#[test]
fn a_state_load_on_the_playing_sample_cuts_no_voice() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let dir = test_tmp::TestDir::new("slim_sampler_same_state");
    let wav = dir.join("loop.wav");
    write_wav(&wav, 48_000, 8_000);
    let state = state_with_path(wav.to_str().unwrap());
    let plugin = sampler();
    assert!(plugin.load(&state));
    block(&plugin, &[60]);
    let generation = audio_of(&plugin).asset_generation;
    assert_eq!(audio_of(&plugin).voice_pool.active_voice_count(), 1);

    assert!(plugin.load(&state));
    block(&plugin, &[]);
    let audio = audio_of(&plugin);
    assert_eq!(audio.asset_generation, generation, "no new sample");
    assert_eq!(
        audio.voice_pool.active_voice_count(),
        1,
        "the voice plays on"
    );
    assert_eq!(
        audio.slices.generation, generation,
        "the table is installed"
    );
}

#[test]
fn a_sample_tempo_change_re_resolves_beats_once() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    assert!(set_settings(
        &plugin,
        &table_with(SliceMethod::Beats, |k| k.grid =
            sample_asset::BeatGrid::Quarter)
    ));
    // Two seconds at 120 BPM: four quarters.
    assert!(plugin.load(&raw_pcm(96_000, 0.1)));
    plugin.on_main_thread();
    block(&plugin, &[]);
    assert_eq!(audio_of(&plugin).slices.len(), 4);
    let before = resolves(&plugin);

    param_block(&plugin, PARAM_SAMPLE_TEMPO, 60.0);
    for _ in 0..4 {
        block(&plugin, &[]);
    }
    assert_eq!(
        resolves(&plugin),
        before,
        "resolved on the main thread, not in process"
    );
    plugin.on_main_thread();
    plugin.on_main_thread();
    block(&plugin, &[]);
    assert_eq!(resolves(&plugin), before + 1, "once");
    assert_eq!(audio_of(&plugin).slices.len(), 2, "two quarters at 60 BPM");
}

#[test]
fn a_provisional_table_writes_no_base_key_the_first_complete_one_does() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    assert!(set_settings(&plugin, &every_onset()));
    assert!(plugin.load(&bursts_pcm()));
    block(&plugin, &[]);
    let base_key = |plugin: &TestPlugin| SliceTable::from_bytes(&get_settings(plugin)).0.base_key();
    assert_eq!(base_key(&plugin), None, "Playback mode writes none");

    param_block(&plugin, PARAM_MODE, 1.0);
    plugin.on_main_thread();
    assert!(
        get_slices(&plugin).0.provisional,
        "the onsets are on their way"
    );
    assert_eq!(base_key(&plugin), None, "a provisional table writes none");

    let deadline = Instant::now() + Duration::from_secs(10);
    while get_onsets(&plugin) < 0 && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(detector_runs(&plugin), 1, "on the worker, once");
    plugin.on_main_thread();
    let (info, _) = get_slices(&plugin);
    assert!(!info.provisional);
    assert_eq!(info.count, 5);
    assert_eq!(base_key(&plugin), Some(48), "C3 holds five slices");
    block(&plugin, &[]);
    assert_eq!(audio_of(&plugin).slices.len(), 5);
}

#[test]
fn a_resolved_start_lies_on_a_zero_crossing_and_never_later_than_its_point() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    // Crossings every 50 frames, plus a DC offset Remove DC takes away.
    let wave = |i: u32| 0.5 * (std::f32::consts::TAU * i as f32 / 100.0).sin() + 0.05;
    let points = [0.300_23f32, 0.612_34, 0.800_17];
    let mut table = SliceTable::default();
    table.set_method(SliceMethod::Manual, &[]);
    for p in points {
        assert!(table.add_point(p));
    }
    let plugin = sampler();
    plugin.flush_values(&[(PARAM_MODE, 1.0), (PARAM_REMOVE_DC, 1.0)]);
    assert!(set_settings(&plugin, &table.to_bytes()));
    assert!(plugin.load(&shaped_pcm(48_000, wave)));
    let window = (SLICE_SNAP_WINDOW_SECS * 48_000.0).round();
    let (_, slices) = get_slices(&plugin);
    for slice in slices.iter().filter(|s| s.manual) {
        assert!(slice.start <= slice.point, "{slice:?}");
        let frame = (f64::from(slice.start) * 48_000.0).round() as u32;
        let (a, b) = (wave(frame - 1) - 0.05, wave(frame) - 0.05);
        assert!(
            a.signum() != b.signum() || a.abs() < 1e-3 || b.abs() < 1e-3,
            "{frame}: {a} {b}"
        );
        assert!(slice.point * 48_000.0 - frame as f32 <= window);
        assert!(slice.point * 48_000.0 - frame as f32 > 0.5, "it did move");
    }
}

#[test]
fn a_set_on_a_sleeping_plugin_is_installed_without_a_note() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    const CLAP_PROCESS_SLEEP: i32 = 4;
    let plugin = sampler();
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    assert!(plugin.load(&bursts_pcm()));
    assert_eq!(block(&plugin, &[]), CLAP_PROCESS_SLEEP);
    assert!(set_settings(&plugin, &divisions(8)));
    // The host wakes a sleeping plugin on `request_process`: one block, no note.
    block(&plugin, &[]);
    assert_eq!(audio_of(&plugin).slices.len(), 8);
}

fn asset(frames: usize) -> sample_asset::SampleAsset {
    sample_asset::SampleAsset::new(2, 48_000, vec![0.1; frames * 2])
}

/// C1: a raw-PCM load whose swap `process` cannot take yet, then a `set` for that sample:
/// the `set`'s table waits for the swap and wins over the one the swap carries.
#[test]
fn a_set_overtaking_a_refused_swap_is_installed_after_it() {
    let mut instance = new_instance(std::ptr::null());
    let (shared, audio) = instance.parts_mut();
    shared.offer_asset(asset(48_000));
    assert!(shared.install_pending_swap(audio));
    // The retired swap is not collected yet, so the next take is refused.
    shared.offer_asset(asset(24_000));
    assert!(
        !shared.install_pending_swap(audio),
        "the swap's take is refused"
    );
    assert!(shared.set_slice_settings(&divisions(4)));
    assert!(!shared.install_slices(audio), "it waits; nothing retired");
    assert_eq!(audio.slices_waiting.as_ref().map(|w| w.generation), Some(2));
    assert_eq!(audio.slices.generation, 1);

    shared.swap.collect_retired();
    assert!(shared.install_pending_swap(audio));
    assert_eq!(audio.asset_generation, 2);
    assert_eq!(audio.slices.generation, 2);
    assert_eq!(
        audio.slices.len(),
        4,
        "the set's table, not the swap's one slice"
    );
    assert!(audio.slices_waiting.is_none());
}

#[test]
fn an_older_generation_table_is_retired_not_installed() {
    let mut instance = new_instance(std::ptr::null());
    let (shared, audio) = instance.parts_mut();
    shared.offer_asset(asset(48_000));
    assert!(shared.install_pending_swap(audio));
    shared.swap.collect_retired();
    // Resolved for sample 1, then overtaken by sample 2 before `process` took it.
    assert!(shared.set_slice_settings(&divisions(4)));
    shared.offer_asset(asset(24_000));
    assert!(shared.install_pending_swap(audio));
    assert!(shared.install_slices(audio), "handed back to be freed");
    assert_eq!(audio.asset_generation, 2);
    assert_eq!(audio.slices.generation, 2);
    assert!(audio.slices_waiting.is_none());
    shared.slice_install.collect_retired();
}

/// `set` and the table's reads hammered from the main thread while another thread renders
/// notes: output stays finite and the last `set` is what plays.
#[test]
fn set_hammered_during_process_ends_on_the_last_set() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = std::sync::Arc::new(sampler());
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    assert!(plugin.load(&bursts_pcm()));
    let stop = std::sync::Arc::new(AtomicBool::new(false));
    let audio = {
        let (plugin, stop) = (plugin.clone(), stop.clone());
        std::thread::spawn(move || {
            let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
            let mut blocks = 0u64;
            while !stop.load(Ordering::Relaxed) {
                let keys: &[i16] = if blocks.is_multiple_of(8) { &[60] } else { &[] };
                plugin.process(None, &mut l, &mut r, keys);
                assert!(l.iter().chain(&r).all(|s| s.is_finite()));
                blocks += 1;
            }
            blocks
        })
    };
    let deadline = Instant::now() + Duration::from_secs(1);
    let mut sets = 0u32;
    while Instant::now() < deadline {
        sets += 1;
        assert!(set_settings(&plugin, &divisions(2 + (sets % 30) as u8)));
        get_slices(&plugin);
        plugin.on_main_thread();
    }
    assert!(set_settings(&plugin, &divisions(7)));
    std::thread::sleep(Duration::from_millis(20));
    stop.store(true, Ordering::Relaxed);
    let blocks = audio.join().unwrap();
    plugin.on_main_thread();
    block(&plugin, &[]);
    assert!(blocks > 100 && sets > 10, "{blocks} blocks, {sets} sets");
    assert_eq!(audio_of(&plugin).slices.len(), 7);
}

#[test]
fn installing_a_table_in_process_neither_allocates_nor_frees() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    assert!(plugin.load(&bursts_pcm()));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process(None, &mut l, &mut r, &[60]);
    plugin.on_main_thread();
    assert!(set_settings(&plugin, &divisions(8)));

    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    plugin.process(None, &mut l, &mut r, &[62]);
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "no allocation");
    assert_eq!(alloc_counter::thread_free_count(), frees, "no free");
    assert_eq!(audio_of(&plugin).slices.len(), 8, "installed in that block");
}

/// Two bars of a drum break at 120 BPM, 4 s at 48 kHz, as `key_tempo_test`'s generator
/// makes one: a pitch-swept kick on 1 and 3 (and the "and" of 3 in bar 2), a noise and
/// tone snare on 2 and 4, closed hats on the eighths, the last one open.
fn break_pcm() -> Vec<u8> {
    const BEAT: f32 = 24_000.0;
    const SR: f32 = 48_000.0;
    let mut out = vec![0.0f32; 8 * BEAT as usize];
    let mut seed = 7u32;
    let mut noise = move || {
        seed = seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
        (seed >> 8) as f32 / 8_388_608.0 - 1.0
    };
    let mut add = |at: f32, secs: f32, voice: &mut dyn FnMut(f32) -> f32| {
        let at = (at * BEAT) as usize;
        for i in 0..(secs * SR) as usize {
            let v = voice(i as f32 / SR);
            if let Some(o) = out.get_mut(at + i) {
                *o += v;
            }
        }
    };
    for bar in 0..2 {
        let b0 = bar as f32 * 4.0;
        let kicks: &[f32] = if bar == 1 {
            &[0.0, 2.0, 2.5]
        } else {
            &[0.0, 2.0]
        };
        for &k in kicks {
            let mut phase = 0.0f32;
            add(b0 + k, 0.45, &mut |t| {
                phase += std::f32::consts::TAU * (45.0 + 110.0 * (-t * 30.0).exp()) / SR;
                phase.sin() * (-t * 7.0).exp()
            });
        }
        for s in [1.0, 3.0] {
            let mut lp = 0.0f32;
            add(b0 + s, 0.35, &mut |t| {
                lp += 0.5 * (noise() - lp);
                0.55 * lp * (-t * 18.0).exp()
                    + 0.4 * (std::f32::consts::TAU * 185.0 * t).sin() * (-t * 25.0).exp()
            });
        }
        for e in 0..8 {
            let open = bar == 1 && e == 7;
            let (decay, secs) = if open { (9.0, 0.4) } else { (60.0, 0.08) };
            let mut prev = 0.0f32;
            add(b0 + e as f32 * 0.5, secs, &mut |t| {
                let n = noise();
                let hp = n - prev;
                prev = n;
                0.22 * hp * (-t * decay).exp()
            });
        }
    }
    let peak = out.iter().fold(0.0f32, |m, v| m.max(v.abs()));
    shaped_pcm(out.len() as u32, |i| out[i as usize] * 0.89 / peak)
}

/// The Sensitivity knob's whole travel on a break: from Play Start and the strongest hit to
/// every onset, never fewer as it rises, and in the middle about eight hits.
#[test]
fn sensitivity_sweeps_a_break_from_its_strongest_hit_to_every_onset() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    plugin.flush_values(&[(PARAM_MODE, 1.0)]);
    assert!(plugin.load(&break_pcm()));
    let count = |sensitivity: f32| {
        let table = table_with(SliceMethod::Onsets, |k| k.sensitivity = sensitivity);
        assert!(set_settings(&plugin, &table));
        plugin.on_main_thread();
        let (info, slices) = get_slices(&plugin);
        assert!(!info.provisional);
        (info.count, slices)
    };
    let counts: Vec<u32> = [0.0, 0.25, 0.5, 0.75, 1.0]
        .iter()
        .map(|&s| count(s).0)
        .collect();
    assert_eq!(counts[0], 2, "Play Start and the strongest hit");
    assert!(counts.windows(2).all(|w| w[0] < w[1]), "{counts:?}");
    let onsets = get_onsets(&plugin) as u32;
    assert!(
        counts[4] > 16 && counts[4] <= onsets + 1,
        "{counts:?} of {onsets} onsets"
    );

    // The default keeps eight of the hits (measured: 2, 4, 8, 19, 32 over the travel), each
    // within a tenth of an eighth of its own, no noise peak between them.
    let (default, slices) = count(SliceKnobs::DEFAULT.sensitivity);
    println!(
        "{:?}",
        slices.iter().map(|s| s.point * 16.0).collect::<Vec<_>>()
    );
    assert!((8..=12).contains(&default), "{default}");
    for s in &slices {
        let eighths = s.point * 16.0;
        assert!((eighths - eighths.round()).abs() < 0.1, "{eighths} eighths");
    }
}
