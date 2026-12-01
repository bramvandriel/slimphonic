use super::*;
use clap_test_host::{EventList, TestPlugin, TimedEvent};

/// `#[cfg(test)]`-only counting allocator (`crates/alloc_counter`).
#[global_allocator]
static ALLOC_COUNTER: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

fn plugin() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

/// Deterministic noise in -0.4..0.4, a different stream per `seed`.
fn noise(frames: usize, seed: u32) -> Vec<f32> {
    let mut x = seed.wrapping_mul(2_654_435_761).wrapping_add(12_345);
    (0..frames)
        .map(|_| {
            x = x.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            ((x >> 8) as f32 / (1u32 << 24) as f32 - 0.5) * 0.8
        })
        .collect()
}

/// `input` through `plugin` in blocks of `block` frames; `events` carry absolute frames.
fn render(
    plugin: &TestPlugin,
    input: (&[f32], &[f32]),
    events: &[TimedEvent],
    block: usize,
) -> (Vec<f32>, Vec<f32>) {
    let frames = input.0.len();
    let (mut out_l, mut out_r) = (vec![0.0; frames], vec![0.0; frames]);
    for start in (0..frames).step_by(block) {
        let end = (start + block).min(frames);
        let local: Vec<TimedEvent> = events
            .iter()
            .filter(|e| (start..end).contains(&(e.frame() as usize)))
            .map(|e| e.at(e.frame() - start as u32))
            .collect();
        plugin.process_events(
            Some((&input.0[start..end], &input.1[start..end])),
            &mut out_l[start..end],
            &mut out_r[start..end],
            &EventList::new(&local),
        );
    }
    (out_l, out_r)
}

fn set(id: u32, value: f64) -> TimedEvent {
    TimedEvent::Param(0, id, value)
}

fn bits(v: &[f32]) -> Vec<u32> {
    v.iter().map(|x| x.to_bits()).collect()
}

mod alloc_tests {
    use super::*;

    #[test]
    fn every_parameter_text_round_trips() {
        clap_plugin_support::assert_param_text_round_trips::<Shared>();
    }

    #[test]
    fn parameters_read_in_the_users_terms() {
        let text = |id, v| Shared::value_to_text(id, v).unwrap();
        assert_eq!(text(PARAM_WIDTH, 100.0), "100 %");
        assert_eq!(text(PARAM_PAN, -50.0), "L50");
        assert_eq!(text(PARAM_PAN, 0.0), "C");
        assert_eq!(text(PARAM_PAN, 100.0), "R100");
        assert_eq!(text(PARAM_HIGH_SPLIT, 3000.0), "3.00 kHz");
        assert_eq!(text(PARAM_OUTPUT, -6.0), "-6.0 dB");
        assert_eq!(text(PARAM_TIME, 50.0), "50 %");
        assert_eq!(text(PARAM_SHADOW, 100.0), "100 %");
        assert_eq!(text(PARAM_SOLO, 2.0), "Side");
        assert_eq!(Shared::text_to_value(PARAM_PAN, "l50"), Some(-50.0));
        assert_eq!(
            Shared::text_to_value(PARAM_HIGH_SPLIT, "3.5 kHz"),
            Some(3500.0)
        );
    }

    /// Once warmed up, `process` neither allocates nor frees, with every param moving
    /// mid-block.
    #[test]
    fn assert_process_never_allocates() {
        clap_test_host::assert_process_never_allocates(&clap_entry, PLUGIN_ID, false);
    }

    /// A block of 5000 param events (past `PARAM_EVENT_CAPACITY`) allocates nothing.
    #[test]
    fn process_with_5000_param_events_allocates_nothing() {
        clap_test_host::assert_dense_param_events_never_allocate(
            &clap_entry,
            PLUGIN_ID,
            false,
            5000,
        );
    }
}

mod thread_safety_tests {
    #[test]
    fn process_while_loading_states() {
        clap_test_host::process_while_loading_states(
            &super::clap_entry,
            super::PLUGIN_ID,
            false,
            std::time::Duration::from_secs(1),
        );
    }
}

mod timing_tests {
    use super::*;

    /// The shared check on a centred input, where Pan is audible.
    #[test]
    fn a_param_step_lands_on_its_own_frame() {
        let input = noise(1024, 1);
        clap_test_host::assert_param_step_lands_on_its_frame(plugin, PARAM_PAN, 60.0, &input);
    }

    /// The same check with different left and right (Width and Swap are silent on a mono
    /// input), on both channels.
    fn step_lands_on_its_frame(id: u32, value: f64) {
        const AT: usize = 700;
        let (l, r) = (noise(1024, 2), noise(1024, 3));
        let run = |events: &[TimedEvent], split: bool| {
            let p = plugin();
            if !split {
                return render(&p, (&l, &r), events, 1024);
            }
            let (mut a, mut b) = render(&p, (&l[..AT], &r[..AT]), &[], AT);
            let second = [TimedEvent::Param(0, id, value)];
            let (c, d) = render(&p, (&l[AT..], &r[AT..]), &second, 1024 - AT);
            a.extend(c);
            b.extend(d);
            (a, b)
        };
        let stepped = run(&[TimedEvent::Param(AT as u32, id, value)], false);
        let split = run(&[], true);
        let untouched = run(&[], false);
        assert_eq!(stepped, split, "param {id}: a step equals a split block");
        assert_eq!(
            stepped.0[..AT],
            untouched.0[..AT],
            "param {id}: not before it"
        );
        assert_ne!(
            stepped.0[AT..],
            untouched.0[AT..],
            "param {id}: audible after it"
        );
    }

    #[test]
    fn width_steps_land_on_their_own_frame() {
        step_lands_on_its_frame(PARAM_WIDTH, 0.0);
    }

    #[test]
    fn a_switch_step_lands_on_its_own_frame() {
        step_lands_on_its_frame(PARAM_SWAP, 1.0);
        step_lands_on_its_frame(PARAM_POLARITY_L, 1.0);
    }

    /// Every advanced control moved, the bands engaged and (48,000 frames later) released, a
    /// delay and a Solo change among them.
    fn advanced_events() -> Vec<TimedEvent> {
        let moves: [(u32, u32, f64); 21] = [
            (300, PARAM_MID_GAIN, -3.0),
            (400, PARAM_SIDE_GAIN, 4.0),
            (600, PARAM_PAN_L, -40.0),
            (650, PARAM_PAN_R, 70.0),
            (700, PARAM_TIME, 20.0),
            (800, PARAM_SHADOW, 32.0),
            (900, PARAM_TIME, 70.0),
            (1000, PARAM_LOW_WIDTH, 30.0),
            (1100, PARAM_HIGH_WIDTH, 170.0),
            (1200, PARAM_LOW_SPLIT, 300.0),
            (1300, PARAM_HIGH_SPLIT, 6000.0),
            (1400, PARAM_STEREOIZE, 60.0),
            (1500, PARAM_OUTPUT, -2.0),
            (2000, PARAM_SOLO, 3.0),
            (2400, PARAM_SOLO, 0.0),
            (2500, PARAM_SHADOW, 10.0),
            (3000, PARAM_LOW_WIDTH, 100.0),
            (3000, PARAM_HIGH_WIDTH, 100.0),
            (4000, PARAM_STEREOIZE, 0.0),
            (5000, PARAM_TIME, 0.0),
            (5000, PARAM_SHADOW, 0.0),
        ];
        moves
            .iter()
            .map(|&(frame, id, value)| TimedEvent::Param(frame, id, value))
            .collect()
    }

    #[test]
    fn a_block_cut_gives_the_same_bits() {
        let (l, r) = (noise(4096, 4), noise(4096, 5));
        let events = [
            TimedEvent::Param(500, PARAM_WIDTH, 150.0),
            TimedEvent::Param(1200, PARAM_SWAP, 1.0),
            TimedEvent::Param(2000, PARAM_POLARITY_L, 1.0),
            TimedEvent::Param(2600, PARAM_PAN, 40.0),
            TimedEvent::Param(3300, PARAM_SWAP, 0.0),
            TimedEvent::Param(3700, PARAM_WIDTH, 30.0),
        ];
        let whole = render(&plugin(), (&l, &r), &events, 4096);
        for block in [53, 1] {
            let cut = render(&plugin(), (&l, &r), &events, block);
            assert_eq!(bits(&whole.0), bits(&cut.0), "left, blocks of {block}");
            assert_eq!(bits(&whole.1), bits(&cut.1), "right, blocks of {block}");
        }

        // The advanced moves, the release (one second after the bands' return at 3000) and
        // the basic ones together.
        let (l, r) = (noise(60_000, 4), noise(60_000, 5));
        let mut events = advanced_events();
        events.extend([
            TimedEvent::Param(500, PARAM_WIDTH, 150.0),
            TimedEvent::Param(1200, PARAM_SWAP, 1.0),
            TimedEvent::Param(2600, PARAM_PAN, 40.0),
        ]);
        let whole = render(&plugin(), (&l, &r), &events, 60_000);
        for block in [4096, 53, 1] {
            let cut = render(&plugin(), (&l, &r), &events, block);
            assert_eq!(bits(&whole.0), bits(&cut.0), "left, blocks of {block}");
            assert_eq!(bits(&whole.1), bits(&cut.1), "right, blocks of {block}");
        }
    }
}

mod advanced;
mod head;

mod chain_tests {
    use super::*;

    #[test]
    fn defaults_are_bit_exact() {
        let (l, r) = (noise(2048, 6), noise(2048, 7));
        let (out_l, out_r) = render(&plugin(), (&l, &r), &[], 512);
        assert_eq!((bits(&out_l), bits(&out_r)), (bits(&l), bits(&r)));

        // Encoding and decoding mid/side would lose the 1e-8.
        let (l, r) = (vec![1.0f32; 256], vec![1e-8f32; 256]);
        let (out_l, out_r) = render(&plugin(), (&l, &r), &[], 100);
        assert_eq!((bits(&out_l), bits(&out_r)), (bits(&l), bits(&r)));
    }

    #[test]
    fn latency_is_reported_as_zero() {
        assert_eq!(plugin().latency(), Some(0));
    }

    /// Width 0 with Pan, Swap and Polarity set: the side stage leaves one point, Pan places
    /// it, so both channels are one signal (correlation +1) at the placement's ratio.
    #[test]
    fn width_zero_is_mono_whatever_else() {
        let (l, r) = (noise(16_000, 8), noise(16_000, 9));
        let events = [
            set(PARAM_WIDTH, 0.0),
            set(PARAM_PAN, 37.0),
            set(PARAM_SWAP, 1.0),
            set(PARAM_POLARITY_L, 1.0),
            // Neither adds anything once the side is gone.
            set(PARAM_STEREOIZE, 70.0),
            set(PARAM_SIDE_GAIN, 6.0),
        ];
        let (out_l, out_r) = render(&plugin(), (&l, &r), &events, 480);
        let (ll, lr, rl, rr) = stereo::image_gains(0.37, -1.0, 1.0);
        let (to_l, to_r) = (ll + rl, lr + rr);
        let (mut dot, mut pl, mut pr) = (0.0f64, 0.0f64, 0.0f64);
        for i in 8000..16_000 {
            // Polarity on the left, then Swap: (R, -L); its mid is (R - L) / 2.
            let mid = (r[i] - l[i]) * 0.5;
            assert!((out_l[i] - mid * to_l).abs() < 1e-5, "left at {i}");
            assert!((out_r[i] - mid * to_r).abs() < 1e-5, "right at {i}");
            let (a, b) = (out_l[i] as f64, out_r[i] as f64);
            (dot, pl, pr) = (dot + a * b, pl + a * a, pr + b * b);
        }
        assert!(dot / (pl * pr).sqrt() > 0.999_999, "correlation +1");
    }

    fn settled_peak(out: &[f32]) -> f32 {
        out[out.len() / 2..]
            .iter()
            .fold(0.0f32, |m, x| m.max(x.abs()))
    }

    #[test]
    fn pan_moves_a_hard_left_signal_to_the_right_without_silence() {
        let l = noise(16_000, 10);
        let silent = vec![0.0f32; l.len()];
        let (out_l, out_r) = render(&plugin(), (&l, &silent), &[set(PARAM_PAN, 100.0)], 480);
        assert!(settled_peak(&out_l) < 1e-6, "nothing stays on the left");
        for i in 8000..16_000 {
            assert!(
                (out_r[i] - l[i]).abs() < 1e-5,
                "the left signal arrives right at {i}"
            );
        }
        assert!(settled_peak(&out_r) > 0.3);
    }

    #[test]
    fn a_centred_signal_at_full_pan_peaks_6_db_up_on_one_side() {
        let sine: Vec<f32> = (0..16_000).map(|i| 0.5 * (i as f32 * 0.05).sin()).collect();
        let (out_l, out_r) = render(&plugin(), (&sine, &sine), &[set(PARAM_PAN, 100.0)], 480);
        assert!(settled_peak(&out_l) < 1e-6);
        let peak = settled_peak(&out_r);
        assert!(
            (peak - 1.0).abs() < 0.01,
            "twice the input's 0.5, got {peak}"
        );
    }

    /// The fade is 5 ms long, ends exactly on the new routing, and never steps.
    #[test]
    fn swap_and_polarity_flips_do_not_click() {
        let sine =
            |hz: f32, i: usize| 0.8 * (i as f32 * hz * std::f32::consts::TAU / 48_000.0).sin();
        let l: Vec<f32> = (0..12_000).map(|i| sine(1000.0, i)).collect();
        let r: Vec<f32> = (0..12_000).map(|i| sine(700.0, i)).collect();
        let events = [
            TimedEvent::Param(2000, PARAM_SWAP, 1.0),
            TimedEvent::Param(4000, PARAM_POLARITY_L, 1.0),
            TimedEvent::Param(6000, PARAM_POLARITY_R, 1.0),
            TimedEvent::Param(8000, PARAM_SWAP, 0.0),
        ];
        let (out_l, out_r) = render(&plugin(), (&l, &r), &events, 480);
        // The sources alone step at most 0.8 * 2 pi * 1000 / 48000 = 0.105; a fade adds at
        // most 1.6 / 240 = 0.007. A hard flip would step by more than 1.
        for out in [&out_l, &out_r] {
            let step = out
                .windows(2)
                .map(|w| (w[1] - w[0]).abs())
                .fold(0.0, f32::max);
            assert!(step < 0.12, "largest step {step}");
        }
        assert_eq!(out_l[2300], r[2300], "swapped once the fade has ended");
        assert_eq!(out_r[4300], -l[4300], "inverted once the fade has ended");
    }

    #[test]
    fn state_round_trips() {
        let source = plugin();
        let values: Vec<(u32, f64)> = (0..PARAM_COUNT)
            .map(|id| {
                let spec = &PARAM_SPECS[id as usize];
                let v = spec.min + (spec.max - spec.min) * 0.7;
                (id, if spec.is_stepped() { v.round() } else { v })
            })
            .collect();
        source.flush_values(&values);
        let bytes = source.save().expect("the plugin saves state");
        let target = plugin();
        assert!(target.load(&bytes));
        for &(id, value) in &values {
            let read = target.get_value(id).unwrap();
            assert!((read - value).abs() < 1e-3, "param {id}: {read} vs {value}");
        }
    }
}
