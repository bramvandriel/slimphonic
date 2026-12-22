//! The parameter layout, its texts and state, and the reference render's pinned
//! hash (`EQ_REFERENCE_HASH`, checked in `mid_side_tests.rs`).

use super::*;
use clap_test_host::{TestPlugin, TimedEvent};

const BLOCK: usize = 256;
const BLOCKS: usize = 160;

/// Band settings that exercise every filter kind, the cascade slopes and,
/// through the swept band, the switch into and out of 2x.
pub(crate) fn band_settings() -> Vec<(u32, f64)> {
    let mut v = Vec::new();
    for band in 0..BAND_COUNT {
        let kind = 1.0 + (band % 7) as f64;
        v.push((band_param_id(band, SLOT_TYPE), kind));
        v.push((
            band_param_id(band, SLOT_FREQ),
            90.0 * 2.2f64.powi(band as i32),
        ));
        v.push((band_param_id(band, SLOT_GAIN), (band as f64 - 3.0) * 2.5));
        v.push((band_param_id(band, SLOT_Q), 0.6 + band as f64 * 0.4));
        v.push((band_param_id(band, SLOT_SLOPE), 1.0 + (band % 3) as f64));
    }
    v.push((PARAM_OUTPUT_GAIN, -1.5));
    v
}

/// FNV-1a over the bits of both channels of a fixed noise-plus-sweep render
/// through `band_settings`, with events mid-block (gain and Q moves, a band
/// swept across the 2x threshold) plus `extra_setup` before and `extra_events`
/// (id, value) on the same three frames (a new frame would split the block
/// and change the old EQ's bits too).
pub(crate) fn render_hash(extra_setup: &[(u32, f64)], extra_events: &[(u32, f64)]) -> u64 {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&band_settings());
    plugin.flush_values(extra_setup);
    let (mut noise, mut phase) = (0x1234_5678u32, 0.0f32);
    let mut hash = 0xcbf2_9ce4_8422_2325u64;
    for block in 0..BLOCKS {
        let mut input = [vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]];
        let [left, right] = &mut input;
        for (i, (l, r)) in left.iter_mut().zip(right.iter_mut()).enumerate() {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            let n = (noise >> 8) as f32 / (1u32 << 24) as f32 - 0.5;
            let hz = 40.0 + (block * BLOCK + i) as f32 * 0.9;
            phase += 2.0 * std::f32::consts::PI * hz / 48_000.0;
            *l = 0.3 * n + 0.4 * phase.sin();
            *r = 0.25 * n - 0.4 * phase.sin();
        }
        let sweep = if block % 40 < 20 { 14_000.0 } else { 3_000.0 };
        let mut events = vec![
            TimedEvent::Param(17, band_param_id(2, SLOT_GAIN), (block % 9) as f64 - 4.0),
            TimedEvent::Param(100, band_param_id(3, SLOT_Q), 0.5 + (block % 5) as f64),
            TimedEvent::Param(200, band_param_id(5, SLOT_FREQ), sweep),
        ];
        for (k, &(id, value)) in extra_events.iter().enumerate() {
            events.push(TimedEvent::Param([17, 100, 200][k % 3], id, value));
        }
        events.sort_by_key(|e| e.frame());
        let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
        plugin.process_timed(Some((&input[0], &input[1])), &mut l, &mut r, &events);
        for s in l.iter().chain(&r) {
            for byte in s.to_bits().to_le_bytes() {
                hash = (hash ^ byte as u64).wrapping_mul(0x0000_0100_0000_01b3);
            }
        }
    }
    hash
}

/// The hash `render_hash(&[], &[])` gives: every band Stereo, both gains at 0 dB.
/// Re-pin it only when the EQ's sound is meant to change. It moved once, when the 2x path's
/// halfband pair went from 15 taps to 63 (the 63-tap Blackman pair alone; the reference
/// render sweeps a band through 14 kHz). It moved again when the latency became sticky: the
/// render sweeps through 2x and back, and 1x after the first 2x pass is delayed 31 frames. And
/// once more when that delay moved from the 1x path's output to its input: after each 2x to 1x
/// switch the fresh 1x filter starts on real delayed input (not 31 zeros plus a step), and
/// parameter events reach it on the same timeline as the 2x path. Frames differ from each switch
/// through the following 1x stretch, settling over a few thousand frames; 2x stretches are
/// bit-identical.
pub(crate) const EQ_REFERENCE_HASH: u64 = 0x225a_faea_07ee_d785;

pub(crate) fn channel_id(band: usize) -> u32 {
    band_param_id(band, SLOT_CHANNEL)
}

#[test]
fn the_parameters_are_grouped_six_per_band_then_the_three_globals() {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let listed = plugin.params();
    assert_eq!(listed.len(), 45);
    let slots = ["Type", "Freq", "Gain", "Q", "Slope", "Channel"];
    for (position, &(id, min, max)) in listed.iter().enumerate() {
        let spec = param_spec(id).expect("every listed id has a spec");
        let shown = Shared::names(id).expect("every listed id has a name").0;
        assert_eq!((min, max), (spec.min, spec.max));
        assert!(spec.default >= min && spec.default <= max);
        if position < 42 {
            let (band, slot) = (position / 6, position % 6);
            assert_eq!(id, (band * 10 + slot) as u32, "position {position}");
            assert_eq!(shown, format!("Band {} {}", band + 1, slots[slot]));
            assert_eq!(spec.module, BAND_ZONE_NAMES[band]);
            let stepped = matches!(slot, 0 | 4 | 5);
            assert_eq!(spec.is_stepped(), stepped, "position {position}");
            if slot == 5 {
                assert_eq!(
                    (min, max, spec.default),
                    (0.0, 2.0, 0.0),
                    "Stereo by default"
                );
            }
        } else {
            let (want_id, name, range) = [
                (1000, "Output Gain", GAIN_MAX_DB),
                (1001, "Mid Gain", 16.0),
                (1002, "Side Gain", 16.0),
            ][position - 42];
            assert_eq!((id, shown.as_ref()), (want_id, name));
            assert_eq!(
                (min, max, spec.default),
                (-range.min(GAIN_MAX_DB), range, 0.0)
            );
            assert!(!spec.is_stepped());
        }
    }
}

#[test]
fn channel_text_reads_back() {
    for band in 0..BAND_COUNT {
        for (value, label) in [(0.0, "Stereo"), (1.0, "Mid"), (2.0, "Side")] {
            let id = channel_id(band);
            assert_eq!(Shared::value_to_text(id, value).as_deref(), Some(label));
            assert_eq!(Shared::text_to_value(id, label), Some(value));
        }
    }
    assert_eq!(Shared::text_to_value(channel_id(3), " side "), Some(2.0));
    assert_eq!(Shared::text_to_value(channel_id(3), "Both"), None);
}

#[test]
fn mid_and_side_gain_print_in_db() {
    assert_eq!(
        Shared::value_to_text(PARAM_MID_GAIN, 6.0).as_deref(),
        Some("+6.0 dB")
    );
    assert_eq!(
        Shared::value_to_text(PARAM_SIDE_GAIN, -16.0).as_deref(),
        Some("-16.0 dB")
    );
    assert_eq!(
        Shared::value_to_text(PARAM_OUTPUT_GAIN, 0.0).as_deref(),
        Some("+0.0 dB")
    );
    assert_eq!(Shared::text_to_value(PARAM_MID_GAIN, "-3.5 dB"), Some(-3.5));
}

#[test]
fn state_round_trips_with_the_new_parameters() {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    plugin.flush_values(&[
        (channel_id(0), 1.0),
        (channel_id(6), 2.0),
        (PARAM_MID_GAIN, 5.5),
        (PARAM_SIDE_GAIN, -7.25),
        (PARAM_OUTPUT_GAIN, 2.0),
    ]);
    let saved = plugin.save().expect("save");
    let fresh = TestPlugin::new(&clap_entry, PLUGIN_ID);
    assert!(fresh.load(&saved));
    for (id, _, _) in plugin.params() {
        assert_eq!(fresh.get_value(id), plugin.get_value(id), "id {id}");
    }
    assert_eq!(fresh.get_value(channel_id(6)), Some(2.0));
    assert_eq!(fresh.get_value(PARAM_SIDE_GAIN), Some(-7.25));
}

#[test]
fn an_older_state_is_refused() {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let mut old = plugin.save().expect("save");
    old[4..8].copy_from_slice(&2u32.to_le_bytes());
    old.truncate(8 + 8 * 35);
    let target = TestPlugin::new(&clap_entry, PLUGIN_ID);
    target.flush_values(&[(PARAM_MID_GAIN, 4.0), (channel_id(1), 2.0)]);
    let before: Vec<_> = target
        .params()
        .iter()
        .map(|p| target.get_value(p.0))
        .collect();
    assert!(!target.load(&old));
    let after: Vec<_> = target
        .params()
        .iter()
        .map(|p| target.get_value(p.0))
        .collect();
    assert_eq!(before, after);
}
