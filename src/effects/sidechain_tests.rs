use super::*;
use std::sync::atomic::AtomicUsize;

/// Records the sidechain slice it was handed (allocates; not for the
/// allocation test).
struct RecordingEffect {
    last_sidechain: Mutex<Option<Vec<f32>>>,
}
impl Effect for RecordingEffect {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn process_with_sidechain(
        &mut self,
        _buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        _channels: usize,
        _sample_rate: u32,
    ) {
        *self.last_sidechain.lock_ignore_poison() = sidechain.map(|s| s.to_vec());
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

/// Alloc-free: records only the sidechain length.
struct LenRecordingEffect {
    last_sidechain_len: AtomicUsize,
}
impl Effect for LenRecordingEffect {
    fn process(&mut self, _buffer: &mut [f32], _channels: usize, _sample_rate: u32) {}
    fn process_with_sidechain(
        &mut self,
        _buffer: &mut [f32],
        sidechain: Option<&[f32]>,
        _channels: usize,
        _sample_rate: u32,
    ) {
        self.last_sidechain_len
            .store(sidechain.map(|s| s.len()).unwrap_or(0), Ordering::Relaxed);
    }
    fn as_any_mut(&mut self) -> &mut dyn std::any::Any {
        self
    }
}

fn chain_with_sidechain_slot(processor: Box<dyn Effect>, sidechain_source: u64) -> EffectChain {
    let chain = EffectChain::new();
    let slot = EffectSlot::new(
        "Test".to_string(),
        PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        processor,
        None,
    );
    slot.set_live(crate::effects::SlotInput::Sidechain, Some(sidechain_source));
    chain.edit(|slots| slots.push(slot));
    chain
}

#[test]
fn process_reports_every_missed_lock() {
    let effect = RecordingEffect {
        last_sidechain: Mutex::new(None),
    };
    let chain = chain_with_sidechain_slot(Box::new(effect), 42);
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: false,
        song_pos_beats: 0.0,
        ..Default::default()
    };
    let mut buffer = vec![0.0f32; 8];
    let mut scratch = Vec::new();
    let mut process = |chain: &EffectChain| {
        chain.process(
            &mut buffer,
            2,
            48_000,
            &transport,
            0,
            InputLateness::NONE,
            &mut scratch,
            &mut |_, _| None,
        )
    };
    assert_eq!(process(&chain), 0);

    let slot = chain.snapshot()[0].clone();
    {
        let _busy = slot.processor.lock_for_test();
        assert_eq!(process(&chain), 1, "a busy slot is one miss");
    }
    let _busy = chain.slots.lock_for_test();
    assert_eq!(process(&chain), 1, "a busy chain is one miss");
}

/// Latency never needs a slot's processor, and a busy chain reads the
/// last sum, never 0.
#[test]
fn latency_sums_the_slot_atomics_and_survives_a_busy_chain() {
    let effect = RecordingEffect {
        last_sidechain: Mutex::new(None),
    };
    let chain = chain_with_sidechain_slot(Box::new(effect), 42);
    let slot = chain.snapshot()[0].clone();
    slot.store_latency(128);
    {
        let _busy = slot.processor.lock_for_test();
        assert_eq!(chain.total_latency_samples(), 128);
    }
    slot.set_bypassed(true);
    assert_eq!(
        chain.total_latency_samples(),
        128,
        "a bypassed slot keeps its latency"
    );
    slot.set_bypassed(false);
    assert_eq!(chain.total_latency_samples(), 128);
    let _busy = chain.slots.lock_for_test();
    assert_eq!(chain.total_latency_samples(), 128, "the last sum");
}

#[test]
fn sidechain_slice_reaches_the_processor_with_the_right_values() {
    let effect = RecordingEffect {
        last_sidechain: Mutex::new(None),
    };
    let chain = chain_with_sidechain_slot(Box::new(effect), 42);
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: false,
        song_pos_beats: 0.0,
        ..Default::default()
    };
    let mut buffer = vec![0.0f32; 8];
    let mut scratch = Vec::new();
    let source_signal = vec![0.5f32; 8];
    let mut lookup = |id: u64, scratch: &mut Vec<f32>| -> Option<u32> {
        if id != 42 {
            return None;
        }
        scratch.clear();
        scratch.extend_from_slice(&source_signal);
        Some(0)
    };
    chain.process(
        &mut buffer,
        2,
        48_000,
        &transport,
        0,
        InputLateness::NONE,
        &mut scratch,
        &mut lookup,
    );

    let slots = chain.snapshot();
    let captured = slots[0]
        .processor
        .lock_for_test()
        .as_any_mut()
        .downcast_mut::<RecordingEffect>()
        .unwrap()
        .last_sidechain
        .lock_ignore_poison()
        .clone();
    assert_eq!(
        captured,
        Some(vec![0.5f32; 8]),
        "expected the exact sidechain samples the lookup provided to reach the processor"
    );
}

/// The tap waits four frames for a late input; what it held before a gap in the blocks (a
/// mute, a bypass) or before an export never keys the slot.
#[test]
fn the_sidechain_line_plays_nothing_from_before_a_gap_or_a_render() {
    for (what, serial, render) in [("a gap", 3, false), ("a render", 2, true)] {
        let effect = RecordingEffect {
            last_sidechain: Mutex::new(None),
        };
        let chain = chain_with_sidechain_slot(Box::new(effect), 42);
        let run = |block_serial: u64, level: f32| {
            let transport = crate::instrument::TransportInfo {
                block_serial,
                ..Default::default()
            };
            let lateness = InputLateness {
                frames: 4,
                frames_since_wrap: u64::MAX,
            };
            chain.process(
                &mut [0.0; 8],
                2,
                48_000,
                &transport,
                0,
                lateness,
                &mut Vec::new(),
                &mut |_, scratch: &mut Vec<f32>| {
                    scratch.clear();
                    scratch.extend_from_slice(&[level; 8]);
                    Some(0)
                },
            );
        };
        run(1, 0.5);
        if render {
            chain.clear_latency_lines();
        }
        run(serial, 0.0);
        let heard = chain.snapshot()[0]
            .processor
            .lock_for_test()
            .as_any_mut()
            .downcast_mut::<RecordingEffect>()
            .unwrap()
            .last_sidechain
            .lock_ignore_poison()
            .clone();
        assert_eq!(heard, Some(vec![0.0; 8]), "{what}");
    }
}

#[test]
fn no_sidechain_source_means_the_processor_sees_none() {
    let effect = RecordingEffect {
        last_sidechain: Mutex::new(None),
    };
    let chain = EffectChain::new();
    let slot = EffectSlot::new(
        "Test".to_string(),
        PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        Box::new(effect),
        None,
    );
    // No `set_sidechain_source` call — this slot never asks for one.
    chain.edit(|slots| slots.push(slot));
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: false,
        song_pos_beats: 0.0,
        ..Default::default()
    };
    let mut buffer = vec![0.0f32; 8];
    let mut scratch = Vec::new();
    let mut lookup = |_id: u64, _scratch: &mut Vec<f32>| -> Option<u32> {
        panic!("the lookup must never be called for a slot with no sidechain_source")
    };
    chain.process(
        &mut buffer,
        2,
        48_000,
        &transport,
        0,
        InputLateness::NONE,
        &mut scratch,
        &mut lookup,
    );
}

/// After the first call grows `sidechain_scratch`, later calls with
/// the same block size must not allocate — proven with the counting
/// allocator.
#[test]
fn sidechain_scratch_reuse_allocates_nothing_after_the_first_call() {
    let effect = LenRecordingEffect {
        last_sidechain_len: AtomicUsize::new(0),
    };
    let chain = chain_with_sidechain_slot(Box::new(effect), 7);
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: false,
        song_pos_beats: 0.0,
        ..Default::default()
    };
    let source_signal = vec![0.25f32; 1024];
    let mut lookup = |id: u64, scratch: &mut Vec<f32>| -> Option<u32> {
        if id != 7 {
            return None;
        }
        if scratch.len() != source_signal.len() {
            scratch.resize(source_signal.len(), 0.0);
        }
        scratch.copy_from_slice(&source_signal);
        Some(0)
    };
    let mut scratch = Vec::new();

    // Warm-up: `scratch` grows once, deliberately excluded from the count.
    let mut buffer = vec![0.0f32; 1024];
    chain.process(
        &mut buffer,
        2,
        48_000,
        &transport,
        0,
        InputLateness::NONE,
        &mut scratch,
        &mut lookup,
    );

    let before = alloc_counter::thread_alloc_count();
    for _ in 0..50 {
        // Reused, not reallocated, so the count measures only `process`.
        buffer.fill(0.0);
        chain.process(
            &mut buffer,
            2,
            48_000,
            &transport,
            0,
            InputLateness::NONE,
            &mut scratch,
            &mut lookup,
        );
    }
    let after = alloc_counter::thread_alloc_count();
    assert_eq!(before, after, "expected zero heap allocations across 50 repeated calls with a stable block size — the reused sidechain_scratch buffer should never need to grow again after the first call");
}

/// A sidechain tap carries the exact sidechain signal the slot was
/// handed (mono-downmixed), frame-aligned with pre and post, flags
/// whether one was connected, and allocates nothing on the audio
/// side.
#[test]
fn a_sidechain_tap_carries_the_sidechain_samples() {
    let tap = SpectrumTap::new(TapLayout::Sidechain);
    let chain = EffectChain::new();
    let slot = EffectSlot::new(
        "Test".to_string(),
        PluginSource::Ladspa {
            path: std::path::PathBuf::new(),
            index: 0,
        },
        Vec::new(),
        Box::new(LenRecordingEffect {
            last_sidechain_len: AtomicUsize::new(0),
        }),
        Some(tap.clone()),
    );
    slot.set_live(crate::effects::SlotInput::Sidechain, Some(9));
    chain.edit(|slots| slots.push(slot));
    let transport = crate::instrument::TransportInfo {
        tempo_bpm: 120.0,
        time_sig_num: 4,
        time_sig_den: 4,
        playing: false,
        song_pos_beats: 0.0,
        ..Default::default()
    };
    const FRAMES: usize = 64;
    // Stereo sidechain: left `i`, right `i + 2`, so the downmix is
    // `i + 1`, told apart from the main signal (`0.5`).
    let source: Vec<f32> = (0..FRAMES)
        .flat_map(|i| [i as f32, i as f32 + 2.0])
        .collect();
    let connected = std::cell::Cell::new(true);
    let mut lookup = |id: u64, scratch: &mut Vec<f32>| -> Option<u32> {
        if id != 9 || !connected.get() {
            return None;
        }
        if scratch.len() != source.len() {
            scratch.resize(source.len(), 0.0);
        }
        scratch.copy_from_slice(&source);
        Some(0)
    };
    let mut scratch = Vec::new();
    let mut buffer = vec![0.5f32; FRAMES * 2];
    let mut run = |lookup: &mut dyn FnMut(u64, &mut Vec<f32>) -> Option<u32>| {
        buffer.fill(0.5);
        chain.process(
            &mut buffer,
            2,
            48_000,
            &transport,
            0,
            InputLateness::NONE,
            &mut scratch,
            lookup,
        )
    };
    run(&mut lookup);
    let before = alloc_counter::thread_alloc_count();
    for _ in 0..10 {
        run(&mut lookup);
    }
    assert_eq!(
        alloc_counter::thread_alloc_count(),
        before,
        "the tap allocates nothing on the audio side"
    );
    assert!(tap.sidechain_connected());

    let (mut pre, mut post, mut sc) = ([0.0f32; FRAMES], [0.0f32; FRAMES], [0.0f32; FRAMES]);
    assert_eq!(
        tap.copy_latest_with_sidechain(&mut pre, &mut post, &mut sc),
        FRAMES
    );
    for i in 0..FRAMES {
        assert_eq!(sc[i], i as f32 + 1.0, "sidechain[{i}]");
        assert_eq!((pre[i], post[i]), (0.5, 0.5), "pre/post[{i}]");
    }

    connected.set(false);
    run(&mut lookup);
    assert!(!tap.sidechain_connected());
    tap.copy_latest_with_sidechain(&mut pre, &mut post, &mut sc);
    assert_eq!(sc, [0.0; FRAMES], "no sidechain this block: zeros");
}
