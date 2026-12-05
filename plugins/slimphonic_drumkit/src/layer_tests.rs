//! Pads with several layers (`pad.rs`) through the real C ABI: which
//! layer a hit plays, the exclusive groups, the controllers, the state.

use super::*;
use clap_test_host::TestPlugin;
use clap_test_host::TimedEvent::{Midi, Off, On};

/// Every layer here is a constant at `level` for a second, so the output's
/// level names the layer that played.
fn dc_wav(dir: &std::path::Path, level: f32) -> String {
    let name = format!("dc_{}.wav", (level * 1000.0).round());
    shaped_wav(dir, &name, |_| level)
}

/// A second of mono 16-bit PCM at 48 kHz, `value_at(frame)` each frame.
pub(super) fn shaped_wav(
    dir: &std::path::Path,
    name: &str,
    value_at: impl Fn(u32) -> f32,
) -> String {
    let path = dir.join(name);
    let frames = 48_000u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + frames * 2).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&96_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(frames * 2).to_le_bytes());
    for i in 0..frames {
        let value = (value_at(i) * i16::MAX as f32).round() as i16;
        bytes.extend_from_slice(&value.to_le_bytes());
    }
    std::fs::write(&path, bytes).unwrap();
    path.to_str().unwrap().to_string()
}

pub(super) fn temp_dir(tag: &str) -> test_tmp::TestDir {
    test_tmp::TestDir::new(&format!("slim_drumkit_layers_{tag}"))
}

/// A layer at full gain whatever the velocity, so levels compare exactly.
pub(super) fn layer(path: &str) -> ClapDrumkitLayer {
    ClapDrumkitLayer {
        path: path.as_ptr(),
        path_len: path.len() as u32,
        velocity_gain: [1.0; 128],
        ..ClapDrumkitLayer::default()
    }
}

/// A kit without its bus, so a pad's output is its layers' sum.
pub(super) fn kit() -> TestPlugin {
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    // SAFETY: nothing processes this instance while it's set.
    unsafe { super::Plugin::audio_of(plugin.ptr()) }.voices_only = true;
    plugin
}

pub(super) fn load(plugin: &TestPlugin, pad: u32, layers: &[ClapDrumkitLayer]) {
    assert!(unsafe {
        drumkit_pad_load_layers(plugin.ptr(), pad, layers.as_ptr(), layers.len() as u32)
    });
}

/// The level 200 frames into a block that starts with `events`.
fn level_after(plugin: &TestPlugin, events: &[clap_test_host::TimedEvent]) -> f32 {
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_timed(None, &mut l, &mut r, events);
    l[200]
}

/// A hit on pad `pad` at `velocity`, choking whatever still rings first
/// so each hit's level is its own.
fn hit(plugin: &TestPlugin, pad: i16, velocity: f64) -> f32 {
    let key = FIRST_PAD_NOTE as i16 + pad;
    let level = level_after(plugin, &[On(0, key, velocity)]);
    level_after(plugin, &[clap_test_host::TimedEvent::Choke(0, key)]);
    level
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 1e-3
}

#[test]
fn velocity_picks_the_layer() {
    let dir = temp_dir("velocity");
    let (soft, loud) = (dc_wav(&dir, 0.1), dc_wav(&dir, 0.4));
    let plugin = kit();
    load(
        &plugin,
        0,
        &[
            ClapDrumkitLayer {
                hivel: 63,
                ..layer(&soft)
            },
            ClapDrumkitLayer {
                lovel: 64,
                ..layer(&loud)
            },
        ],
    );
    assert!(close(hit(&plugin, 0, 0.3), 0.1));
    assert!(close(hit(&plugin, 0, 0.9), 0.4));
}

#[test]
fn a_pad_without_a_velocity_table_plays_louder_at_a_higher_velocity() {
    let dir = temp_dir("default_law");
    let path = dc_wav(&dir, 0.5);
    let plugin = kit();
    let plain = ClapDrumkitLayer {
        velocity_gain: [-1.0; 128],
        ..layer(&path)
    };
    load(&plugin, 0, &[plain]);
    assert!(close(hit(&plugin, 0, 0.2), 0.1));
    assert!(close(hit(&plugin, 0, 1.0), 0.5));
}

#[test]
fn round_robin_cycles_and_a_reset_starts_it_again() {
    let dir = temp_dir("round_robin");
    let paths: Vec<String> = [0.1, 0.2, 0.3].iter().map(|l| dc_wav(&dir, *l)).collect();
    let plugin = kit();
    let layers: Vec<_> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| ClapDrumkitLayer {
            seq_length: 3,
            seq_position: i as u32 + 1,
            ..layer(p)
        })
        .collect();
    load(&plugin, 0, &layers);
    let levels: Vec<f32> = (0..4).map(|_| hit(&plugin, 0, 1.0)).collect();
    for (level, expected) in levels.iter().zip([0.1, 0.2, 0.3, 0.1]) {
        assert!(close(*level, expected), "{levels:?}");
    }
    plugin.reset();
    assert!(
        close(hit(&plugin, 0, 1.0), 0.1),
        "a reset starts at the first"
    );
}

#[test]
fn random_layers_split_the_hits_and_never_double() {
    let dir = temp_dir("random");
    let (a, b) = (dc_wav(&dir, 0.1), dc_wav(&dir, 0.3));
    let plugin = kit();
    load(
        &plugin,
        0,
        &[
            ClapDrumkitLayer {
                hirand: 0.5,
                ..layer(&a)
            },
            ClapDrumkitLayer {
                lorand: 0.5,
                ..layer(&b)
            },
        ],
    );
    let levels: Vec<f32> = (0..40).map(|_| hit(&plugin, 0, 1.0)).collect();
    assert!(
        levels.iter().all(|l| close(*l, 0.1) || close(*l, 0.3)),
        "{levels:?}"
    );
    let a_hits = levels.iter().filter(|l| close(**l, 0.1)).count();
    assert!((8..=32).contains(&a_hits), "{a_hits} of 40");
}

#[test]
fn a_controller_range_follows_its_default_then_the_controller() {
    let dir = temp_dir("controller");
    let (closed, open) = (dc_wav(&dir, 0.1), dc_wav(&dir, 0.3));
    let range = |lo, hi| {
        let mut cc = [ClapDrumkitCcRange::default(); CLAP_DRUMKIT_LAYER_CC_RANGES];
        cc[0] = ClapDrumkitCcRange {
            cc: 4,
            lo,
            hi,
            _reserved: 0,
        };
        cc
    };
    let plugin = kit();
    load(
        &plugin,
        0,
        &[
            ClapDrumkitLayer {
                cc_count: 1,
                cc: range(90, 127),
                ..layer(&closed)
            },
            ClapDrumkitLayer {
                cc_count: 1,
                cc: range(0, 10),
                ..layer(&open)
            },
        ],
    );
    assert!(
        close(hit(&plugin, 0, 1.0), 0.3),
        "every controller starts at 0"
    );
    assert!(unsafe { drumkit_set_cc_default(plugin.ptr(), 4, 127) });
    assert!(close(hit(&plugin, 0, 1.0), 0.1), "the kit's starting value");
    let key = FIRST_PAD_NOTE as i16;
    let level = level_after(&plugin, &[Midi(0, 0xB0, 4, 0), On(1, key, 1.0)]);
    assert!(close(level, 0.3), "a pedal moved before the hit");
    plugin.reset();
    assert!(
        close(hit(&plugin, 0, 1.0), 0.1),
        "a reset returns to the default"
    );
}

#[test]
fn a_release_layer_plays_on_the_note_off_at_the_note_on_velocity() {
    let dir = temp_dir("release");
    let (attack, release) = (dc_wav(&dir, 0.1), dc_wav(&dir, 0.5));
    let plugin = kit();
    load(
        &plugin,
        0,
        &[
            layer(&attack),
            ClapDrumkitLayer {
                trigger_release: 1,
                velocity_gain: std::array::from_fn(|v| v as f32 / 127.0),
                ..layer(&release)
            },
        ],
    );
    let key = FIRST_PAD_NOTE as i16;
    assert!(close(level_after(&plugin, &[On(0, key, 1.0)]), 0.1));
    let both = level_after(&plugin, &[Off(0, key)]);
    assert!(
        close(both, 0.6),
        "Run keeps the attack, the release joins: {both}"
    );
    level_after(&plugin, &[clap_test_host::TimedEvent::Choke(0, key)]);
    level_after(&plugin, &[On(0, key, 0.5)]);
    let both = level_after(&plugin, &[Off(0, key)]);
    assert!(close(both, 0.1 + 0.5 * 64.0 / 127.0), "{both}");
}

#[test]
fn an_exclusive_group_silences_its_off_by_layers_on_any_pad() {
    let dir = temp_dir("off_by");
    let (open, closed) = (dc_wav(&dir, 0.3), dc_wav(&dir, 0.1));
    let plugin = kit();
    load(
        &plugin,
        0,
        &[ClapDrumkitLayer {
            group: 2,
            off_by: 1,
            ..layer(&open)
        }],
    );
    load(
        &plugin,
        1,
        &[ClapDrumkitLayer {
            group: 1,
            ..layer(&closed)
        }],
    );
    // A silent layer: plays nothing, still silences group 1's targets.
    let pedal = ClapDrumkitLayer {
        group: 1,
        ..ClapDrumkitLayer::default()
    };
    load(&plugin, 2, &[pedal]);
    let (open_key, closed_key, pedal_key) = (36, 37, 38);
    assert!(close(level_after(&plugin, &[On(0, open_key, 1.0)]), 0.3));
    let after = level_after(&plugin, &[On(0, closed_key, 1.0)]);
    assert!(
        close(after, 0.1),
        "the closed hat cut the open one: {after}"
    );
    level_after(&plugin, &[clap_test_host::TimedEvent::Choke(0, closed_key)]);
    level_after(&plugin, &[On(0, open_key, 1.0)]);
    assert!(close(level_after(&plugin, &[On(0, pedal_key, 1.0)]), 0.0));
    // The closed hat's own group is not its off_by: it rings on.
    level_after(&plugin, &[On(0, closed_key, 1.0)]);
    assert!(close(level_after(&plugin, &[On(0, closed_key, 1.0)]), 0.2));
}

#[test]
fn layer_gain_offset_end_and_tune_shape_the_hit() {
    let dir = temp_dir("shape");
    let path = dc_wav(&dir, 0.5);
    let plugin = kit();
    load(
        &plugin,
        0,
        &[ClapDrumkitLayer {
            gain_db: -6.0206,
            end: 99,
            ..layer(&path)
        }],
    );
    let key = FIRST_PAD_NOTE as i16;
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_timed(None, &mut l, &mut r, &[On(0, key, 1.0)]);
    assert!(close(l[50], 0.25), "{}", l[50]);
    assert!(l[120].abs() < 1e-6, "ends after frame 99");
    let unloaded = unsafe { super::Plugin::audio_of(plugin.ptr()) }.pads[0]
        .first_sample()
        .map(|s| s.frame_count());
    assert_eq!(unloaded, Some(100));
}

#[test]
fn layers_and_controller_defaults_round_trip_through_state() {
    let dir = temp_dir("state");
    let (a, b) = (dc_wav(&dir, 0.1), dc_wav(&dir, 0.3));
    let plugin = kit();
    load(
        &plugin,
        3,
        &[
            ClapDrumkitLayer {
                hivel: 63,
                seq_length: 2,
                ..layer(&a)
            },
            ClapDrumkitLayer {
                lovel: 64,
                group: 7,
                ..layer(&b)
            },
            ClapDrumkitLayer::default(),
        ],
    );
    assert!(unsafe { drumkit_set_cc_default(plugin.ptr(), 64, 100) });
    let saved = plugin.save().unwrap();
    let reloaded = kit();
    assert!(reloaded.load(&saved));
    assert_eq!(reloaded.save().unwrap(), saved);
    assert!(close(hit(&reloaded, 3, 0.9), 0.3));
    let shared = unsafe { super::Plugin::shared_of(reloaded.ptr()) };
    assert_eq!(shared.cc_defaults[64].load(Ordering::Relaxed), 100);
    assert_eq!(shared.pad_info()[3].layers.len(), 3);
}

#[test]
fn a_layered_kit_neither_allocates_nor_frees_while_it_plays() {
    let dir = temp_dir("alloc");
    let paths: Vec<String> = [0.1, 0.2].iter().map(|l| dc_wav(&dir, *l)).collect();
    let plugin = kit();
    let layers: Vec<_> = paths
        .iter()
        .enumerate()
        .map(|(i, p)| ClapDrumkitLayer {
            seq_length: 2,
            seq_position: i as u32 + 1,
            group: 1,
            off_by: 1,
            trigger_release: (i == 1) as u8,
            polyphony: 1,
            region_polyphony: 1,
            offset_random: 10,
            pan: if i == 0 { 0.6 } else { -0.4 },
            width: 0.5,
            filters: [
                ClapDrumkitFilter {
                    kind: CLAP_DRUMKIT_FILTER_LP4,
                    cutoff_hz: 2_000.0,
                    resonance_db: 3.0,
                    gain_db: 0.0,
                    veltrack_cents: 1_200.0,
                },
                ClapDrumkitFilter::default(),
            ],
            eq: [
                ClapDrumkitEq {
                    freq_hz: 500.0,
                    bw_octaves: 1.0,
                    gain_db: 3.0,
                    vel2gain_db: 0.0,
                    vel2freq_hz: 0.0,
                },
                ClapDrumkitEq::default(),
                ClapDrumkitEq::default(),
            ],
            off_fade_secs: 0.003,
            ..layer(p)
        })
        .collect();
    load(&plugin, 0, &layers);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let key = FIRST_PAD_NOTE as i16;
    let events = [
        Midi(0, 0xB0, 4, 64),
        On(1, key, 0.8),
        Off(50, key),
        On(100, key, 0.5),
        clap_test_host::TimedEvent::Expression(100, key, CLAP_NOTE_EXPRESSION_PAN, 0.2),
        clap_test_host::TimedEvent::Expression(180, key, CLAP_NOTE_EXPRESSION_PAN, 0.5),
    ];
    plugin.process_timed(None, &mut l, &mut r, &events);
    let before = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    for _ in 0..8 {
        plugin.process_timed(None, &mut l, &mut r, &events);
    }
    let after = (
        alloc_counter::thread_alloc_count(),
        alloc_counter::thread_free_count(),
    );
    assert_eq!(before, after, "(allocations, frees)");
}

#[test]
fn a_pad_plays_on_its_own_key_and_past_the_panels_sixteen() {
    let dir = temp_dir("keys");
    let (kick, bell) = (dc_wav(&dir, 0.1), dc_wav(&dir, 0.3));
    let plugin = kit();
    load(&plugin, 0, &[layer(&kick)]);
    load(&plugin, 40, &[layer(&bell)]);
    assert!(unsafe { drumkit_set_pad_key(plugin.ptr(), 40, 81) });
    assert!(unsafe { drumkit_set_pad_key(plugin.ptr(), 0, 35) });
    assert_eq!(unsafe { drumkit_get_pad_key(plugin.ptr(), 40) }, 81);
    assert!(close(level_after(&plugin, &[On(0, 81, 1.0)]), 0.3));
    level_after(&plugin, &[clap_test_host::TimedEvent::Choke(0, 81)]);
    assert!(close(level_after(&plugin, &[On(0, 35, 1.0)]), 0.1));
    level_after(&plugin, &[clap_test_host::TimedEvent::Choke(0, 35)]);
    assert!(
        close(level_after(&plugin, &[On(0, 36, 1.0)]), 0.0),
        "36 left with the pad"
    );
    // A key taken by another pad leaves the pad that had it.
    assert!(unsafe { drumkit_set_pad_key(plugin.ptr(), 1, 81) });
    assert_eq!(unsafe { drumkit_get_pad_key(plugin.ptr(), 40) }, -1);
    assert!(unsafe { drumkit_set_pad_key(plugin.ptr(), 40, 81) });

    let shared = unsafe { super::Plugin::shared_of(plugin.ptr()) };
    let names: Vec<(u8, String)> = named_pads(&shared.pad_info(), &shared.pad_keys).collect();
    assert_eq!(
        names,
        [(35, "dc_100".to_string()), (81, "dc_300".to_string())]
    );

    let saved = plugin.save().unwrap();
    let reloaded = kit();
    assert!(reloaded.load(&saved));
    assert_eq!(unsafe { drumkit_get_pad_key(reloaded.ptr(), 40) }, 81);
    assert_eq!(unsafe { drumkit_get_pad_key(reloaded.ptr(), 1) }, -1);
    assert_eq!(unsafe { drumkit_get_pad_key(reloaded.ptr(), 2) }, 38);
    assert!(close(level_after(&reloaded, &[On(0, 81, 1.0)]), 0.3));
}

/// A 48 kHz 16-bit stereo WAV, `left` and `right` constants.
fn stereo_wav(dir: &std::path::Path, left: f32, right: f32) -> String {
    let path = dir.join("stereo.wav");
    let frames = 4_800u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + frames * 4).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&192_000u32.to_le_bytes());
    bytes.extend_from_slice(&4u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(frames * 4).to_le_bytes());
    let value = |v: f32| (v * i16::MAX as f32).round() as i16;
    for _ in 0..frames {
        bytes.extend_from_slice(&value(left).to_le_bytes());
        bytes.extend_from_slice(&value(right).to_le_bytes());
    }
    std::fs::write(&path, bytes).unwrap();
    path.to_str().unwrap().to_string()
}

#[test]
fn width_zero_plays_a_stereo_sample_in_mono() {
    let dir = temp_dir("width");
    let path = stereo_wav(&dir, 0.4, 0.0);
    let plugin = kit();
    load(
        &plugin,
        0,
        &[ClapDrumkitLayer {
            width: 0.0,
            ..layer(&path)
        }],
    );
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_timed(None, &mut l, &mut r, &[On(0, FIRST_PAD_NOTE as i16, 1.0)]);
    assert!(
        close(l[200], 0.2) && close(r[200], 0.2),
        "{} {}",
        l[200],
        r[200]
    );
}

#[test]
fn an_off_fade_ramps_the_silenced_layer_out() {
    let dir = temp_dir("off_fade");
    let (open, closed) = (dc_wav(&dir, 0.3), dc_wav(&dir, 0.1));
    let plugin = kit();
    load(
        &plugin,
        0,
        &[ClapDrumkitLayer {
            off_by: 1,
            off_fade_secs: 0.002,
            ..layer(&open)
        }],
    );
    load(
        &plugin,
        1,
        &[ClapDrumkitLayer {
            group: 1,
            ..layer(&closed)
        }],
    );
    level_after(&plugin, &[On(0, 36, 1.0)]);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_timed(None, &mut l, &mut r, &[On(0, 37, 1.0)]);
    // 96 frames of fade at 48 kHz: the open hat is about half way at 48.
    assert!(l[48] > 0.2 && l[48] < 0.3, "{}", l[48]);
    assert!(close(l[150], 0.1), "{}", l[150]);
}

#[test]
fn a_start_delay_and_an_envelope_delay_hold_the_hit_back() {
    let dir = temp_dir("delays");
    let (room, late) = (dc_wav(&dir, 0.2), dc_wav(&dir, 0.4));
    let plugin = kit();
    load(
        &plugin,
        0,
        &[ClapDrumkitLayer {
            // 100 frames at 48 kHz.
            start_delay_secs: 100.0 / 48_000.0,
            ..layer(&room)
        }],
    );
    let flat = [0.0, 0.0, 0.0, 1.0, 0.0];
    load(
        &plugin,
        1,
        &[ClapDrumkitLayer {
            envelope: flat,
            envelope_delay_secs: 100.0 / 48_000.0,
            ..layer(&late)
        }],
    );
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_timed(None, &mut l, &mut r, &[On(0, 36, 1.0), On(0, 37, 1.0)]);
    assert!(l[..99].iter().all(|v| *v == 0.0), "both still waiting");
    assert!(close(l[200], 0.6), "both playing: {}", l[200]);
}

/// A full-velocity hit on `key`, then one more block: the level 200
/// frames into that second block, past a steal's 6 ms fade.
fn level_a_block_later(plugin: &TestPlugin, key: i16) -> f32 {
    level_after(plugin, &[On(0, key, 1.0)]);
    level_after(plugin, &[])
}

#[test]
fn note_polyphony_fades_the_oldest_hits_of_the_pad() {
    let dir = temp_dir("note_polyphony");
    let (a, b) = (dc_wav(&dir, 0.1), dc_wav(&dir, 0.3));
    let round_robin = |polyphony: u32| {
        [(&a, 1u32), (&b, 2)].map(|(path, position)| ClapDrumkitLayer {
            seq_length: 2,
            seq_position: position,
            polyphony,
            ..layer(path)
        })
    };
    let free = kit();
    load(&free, 0, &round_robin(0));
    level_a_block_later(&free, 36);
    assert!(
        close(level_a_block_later(&free, 36), 0.4),
        "both ring without a limit"
    );

    let limited = kit();
    load(&limited, 0, &round_robin(1));
    level_a_block_later(&limited, 36);
    assert!(
        close(level_a_block_later(&limited, 36), 0.3),
        "the first hit faded"
    );
    let limited2 = kit();
    load(&limited2, 0, &round_robin(2));
    level_a_block_later(&limited2, 36);
    level_a_block_later(&limited2, 36);
    // A third hit (A again) over a limit of 2: the first faded, the second rings.
    assert!(close(level_a_block_later(&limited2, 36), 0.4));
}

/// Four hits ringing on one pad (its pool's polyphony), then two more on one frame: the two
/// oldest fade out over the pool's steal fade where a cut would drop their 0.5 in one step. The
/// sample's silent head keeps the new hits quiet while the old ones fade.
#[test]
fn a_burst_past_a_pads_polyphony_fades_the_stolen_hits() {
    const HEAD: u32 = 1_000;
    const STOP: usize = 8 * 256;
    let dir = temp_dir("steal_burst");
    let wav = shaped_wav(&dir, "late_dc.wav", |i| if i < HEAD { 0.0 } else { 0.25 });
    let plugin = kit();
    load(&plugin, 0, &[layer(&wav)]);
    let mut out = Vec::new();
    for block in 0..12 {
        let events: &[_] = match block {
            0..=3 => &[On(0, 36, 1.0)],
            8 => &[On(0, 36, 1.0), On(0, 36, 1.0)],
            _ => &[],
        };
        let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
        plugin.process_timed(None, &mut l, &mut r, events);
        out.extend_from_slice(&l);
    }
    assert!(
        close(out[STOP - 1], 1.0),
        "four hits ring: {}",
        out[STOP - 1]
    );
    let fade = (resampling::STEAL_FADE_SECS * 48_000.0).round() as usize;
    let cut = 0.5;
    let step = (out[STOP - 100..STOP + HEAD as usize - 100].windows(2))
        .map(|w| (w[1] - w[0]).abs())
        .fold(0.0, f32::max);
    assert!(
        step <= cut / fade as f32 * 1.01,
        "a step of {step}, a cut's {cut}"
    );
    assert!(close(out[STOP + fade + 10], 0.5), "two faded, two ring");
}

#[test]
fn the_layers_of_one_hit_start_together_under_a_limit_of_one() {
    let dir = temp_dir("mics");
    let (close_mic, room) = (dc_wav(&dir, 0.1), dc_wav(&dir, 0.2));
    let plugin = kit();
    let mics = [&close_mic, &room].map(|path| ClapDrumkitLayer {
        polyphony: 1,
        ..layer(path)
    });
    load(&plugin, 0, &mics);
    assert!(
        close(level_a_block_later(&plugin, 36), 0.3),
        "both mics of the hit"
    );
    assert!(
        close(level_a_block_later(&plugin, 36), 0.3),
        "the old hit's two gone, not more"
    );
}

#[test]
fn region_polyphony_counts_its_group_only() {
    let dir = temp_dir("region_polyphony");
    let (a, b, c) = (dc_wav(&dir, 0.1), dc_wav(&dir, 0.2), dc_wav(&dir, 0.4));
    let plugin = kit();
    // A and B alternate in group 5 limited to one hit; C rings on every hit.
    let layers = [
        ClapDrumkitLayer {
            seq_length: 2,
            seq_position: 1,
            group: 5,
            region_polyphony: 1,
            ..layer(&a)
        },
        ClapDrumkitLayer {
            seq_length: 2,
            seq_position: 2,
            group: 5,
            region_polyphony: 1,
            ..layer(&b)
        },
        ClapDrumkitLayer {
            seq_length: 4,
            seq_position: 1,
            ..layer(&c)
        },
    ];
    load(&plugin, 0, &layers);
    assert!(close(level_a_block_later(&plugin, 36), 0.5), "A and C");
    assert!(
        close(level_a_block_later(&plugin, 36), 0.6),
        "A faded for B, C rings on"
    );
}

/// A 48 kHz 16-bit mono WAV of a sine at `hz`, amplitude `level`.
fn sine_wav(dir: &std::path::Path, hz: f32, level: f32) -> String {
    let path = dir.join(format!("sine_{hz}.wav"));
    let frames = 48_000u32;
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&(36 + frames * 2).to_le_bytes());
    bytes.extend_from_slice(b"WAVEfmt ");
    bytes.extend_from_slice(&16u32.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&1u16.to_le_bytes());
    bytes.extend_from_slice(&48_000u32.to_le_bytes());
    bytes.extend_from_slice(&96_000u32.to_le_bytes());
    bytes.extend_from_slice(&2u16.to_le_bytes());
    bytes.extend_from_slice(&16u16.to_le_bytes());
    bytes.extend_from_slice(b"data");
    bytes.extend_from_slice(&(frames * 2).to_le_bytes());
    for i in 0..frames {
        let v = level * (std::f32::consts::TAU * hz * i as f32 / 48_000.0).sin();
        bytes.extend_from_slice(&((v * i16::MAX as f32).round() as i16).to_le_bytes());
    }
    std::fs::write(&path, bytes).unwrap();
    path.to_str().unwrap().to_string()
}

/// The peak of the left channel over blocks 2..6 of a hit on pad 0 at
/// `velocity`, past the filters' settling.
fn settled_peak(plugin: &TestPlugin, velocity: f64) -> f32 {
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_timed(None, &mut l, &mut r, &[On(0, 36, velocity)]);
    let mut peak = 0.0f32;
    for block in 1..6 {
        plugin.process_timed(None, &mut l, &mut r, &[]);
        if block > 1 {
            peak = l.iter().fold(peak, |p, v| p.max(v.abs()));
        }
    }
    level_after(plugin, &[clap_test_host::TimedEvent::Choke(0, 36)]);
    peak
}

#[test]
fn a_layer_filter_shapes_its_hit_and_velocity_moves_the_cutoff() {
    let dir = temp_dir("filter");
    let tone = sine_wav(&dir, 4_000.0, 0.5);
    let plugin = kit();
    load(
        &plugin,
        0,
        &[ClapDrumkitLayer {
            filters: [
                ClapDrumkitFilter {
                    kind: CLAP_DRUMKIT_FILTER_LP2,
                    cutoff_hz: 500.0,
                    resonance_db: 0.0,
                    gain_db: 0.0,
                    veltrack_cents: 2_400.0,
                },
                ClapDrumkitFilter::default(),
            ],
            ..layer(&tone)
        }],
    );
    // 500 Hz lets 4 kHz through about -36 dB; at full velocity two
    // octaves up, 2 kHz, about -12 dB.
    let soft = settled_peak(&plugin, 0.0);
    let loud = settled_peak(&plugin, 1.0);
    assert!(soft < 0.5 * 0.03, "soft {soft}");
    assert!(loud > 0.5 * 0.15 && loud < 0.5 * 0.4, "loud {loud}");
    let plain = kit();
    load(&plain, 0, &[layer(&tone)]);
    assert!((settled_peak(&plain, 1.0) - 0.5).abs() < 0.01, "unfiltered");
}

#[test]
fn an_eq_band_lifts_its_frequency_and_vel2gain_adds_with_velocity() {
    let dir = temp_dir("eq");
    let tone = sine_wav(&dir, 1_000.0, 0.25);
    let plugin = kit();
    let band = ClapDrumkitEq {
        freq_hz: 1_000.0,
        bw_octaves: 1.0,
        gain_db: 6.0,
        vel2gain_db: 6.0,
        vel2freq_hz: 0.0,
    };
    load(
        &plugin,
        0,
        &[ClapDrumkitLayer {
            eq: [band, ClapDrumkitEq::default(), ClapDrumkitEq::default()],
            ..layer(&tone)
        }],
    );
    let db = |peak: f32| 20.0 * (peak / 0.25).log10();
    let soft = db(settled_peak(&plugin, 0.0));
    let loud = db(settled_peak(&plugin, 1.0));
    assert!((soft - 6.0).abs() < 0.3, "soft {soft}");
    assert!((loud - 12.0).abs() < 0.3, "loud {loud}");
}

fn pan_id(pad: u32) -> u32 {
    pad * SLOTS_PER_PAD + SLOT_PAN
}

/// A NaN, an infinite or an out-of-range value must not reach a pad's Pan
/// or Tune (a NaN pan once silenced the pad for good).
#[test]
fn a_nan_param_value_is_ignored() {
    use clap_test_host::param_event;
    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let tune_id = SLOT_TUNE_SEMITONES;
    let before = (plugin.get_value(pan_id(0)), plugin.get_value(tune_id));
    let (mut l, mut r) = (vec![0.0f32; 64], vec![0.0f32; 64]);
    let events = [
        param_event(0, pan_id(0), f64::NAN),
        param_event(1, tune_id, f64::INFINITY),
    ];
    plugin.process_params(None, &mut l, &mut r, &events);
    assert_eq!(
        (plugin.get_value(pan_id(0)), plugin.get_value(tune_id)),
        before
    );
    let events = [
        param_event(0, pan_id(0), 40.0),
        param_event(1, tune_id, -1e9),
    ];
    plugin.process_params(None, &mut l, &mut r, &events);
    assert_eq!(plugin.get_value(pan_id(0)), Some(1.0));
    assert_eq!(plugin.get_value(tune_id), Some(TUNE_MIN_SEMITONES));
}

/// A state cut short is declined whole: the params it already held stay as
/// they were, not half-applied.
#[test]
fn a_truncated_state_changes_nothing() {
    let source = TestPlugin::new(&clap_entry, PLUGIN_ID);
    source.flush_values(&[(pan_id(0), 0.5)]);
    let saved = source.save().unwrap();

    let plugin = TestPlugin::new(&clap_entry, PLUGIN_ID);
    let before = plugin.get_value(pan_id(0));
    assert!(!plugin.load(&saved[..saved.len() - 10]));
    assert_eq!(plugin.get_value(pan_id(0)), before);
    assert!(plugin.load(&saved));
    assert_eq!(plugin.get_value(pan_id(0)), Some(0.5));
}

/// A layer's gain, pan or tuning that is not a number plays as the default.
#[test]
fn a_nan_layer_gain_loads_as_the_default() {
    let dir = temp_dir("nan_rules");
    let wav = dc_wav(&dir, 0.2);
    let plugin = kit();
    load(
        &plugin,
        0,
        &[ClapDrumkitLayer {
            gain_db: f32::NAN,
            pan: f32::INFINITY,
            tune_cents: f32::NAN,
            ..layer(&wav)
        }],
    );
    assert!(close(hit(&plugin, 0, 1.0), 0.2));
    let rules = LayerRules::new(ClapDrumkitLayer {
        gain_db: f32::INFINITY,
        tune_cents: 1e9,
        pan: -5.0,
        ..ClapDrumkitLayer::default()
    });
    assert_eq!(rules.0.gain_db, 0.0);
    assert_eq!((rules.0.pan, rules.0.tune_cents), (-1.0, 2400.0));
}

/// A note-off whose key, channel and note id are all wildcards releases
/// every pad that is held.
#[test]
fn a_wildcard_note_off_releases_the_pad() {
    use clap_test_host::TimedEvent::Param;
    let dir = temp_dir("wildcard_off");
    let wav = dc_wav(&dir, 0.3);
    let plugin = kit();
    load(&plugin, 0, &[layer(&wav)]);
    let key = FIRST_PAD_NOTE as i16;
    let mode = MODE_BASE_ID;
    // Gate: the pad rings until its key is released.
    assert!(close(
        level_after(&plugin, &[Param(0, mode, 1.0), On(0, key, 1.0)]),
        0.3
    ));
    assert!(close(level_after(&plugin, &[]), 0.3));
    assert!(close(level_after(&plugin, &[Off(0, -1)]), 0.0));
}

/// A choke removes the pad's voices at once and tells the host the key's
/// note ended; a wildcard key chokes every sounding pad.
#[test]
fn a_choke_ends_its_voices_and_reports_note_end() {
    use clap_test_host::{EventList, TimedEvent::Choke};
    let dir = temp_dir("choke_end");
    let wav = dc_wav(&dir, 0.3);
    let plugin = kit();
    load(&plugin, 0, &[layer(&wav)]);
    load(&plugin, 1, &[layer(&wav)]);
    let key = FIRST_PAD_NOTE as i16;
    level_after(&plugin, &[On(0, key, 1.0), On(0, key + 1, 1.0)]);
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    let ends = |events: &[clap_test_host::TimedEvent], l: &mut [f32], r: &mut [f32]| {
        plugin.note_ends(l, r, &EventList::new(events))
    };
    assert_eq!(ends(&[Choke(0, key)], &mut l, &mut r), vec![(key, -1)]);
    assert!(close(l[200], 0.3), "pad 1 plays on");
    assert_eq!(ends(&[Choke(0, -1)], &mut l, &mut r), vec![(key + 1, -1)]);
    assert!(close(level_after(&plugin, &[]), 0.0));
    // Nothing sounds, nothing to report.
    assert!(ends(&[Choke(0, -1)], &mut l, &mut r).is_empty());
}

/// A block of thousands of note events allocates nothing: none is collected.
#[test]
fn a_block_with_thousands_of_events_allocates_nothing() {
    use clap_test_host::{EventList, TimedEvent};
    const BLOCK: usize = 256;
    const EVENTS: usize = 4_000;
    let dir = temp_dir("dense_notes");
    let wav = dc_wav(&dir, 0.3);
    let plugin = kit();
    load(&plugin, 0, &[layer(&wav)]);
    let key = FIRST_PAD_NOTE as i16;
    let events: Vec<TimedEvent> = (0..EVENTS)
        .map(|i| {
            let time = (i * BLOCK / EVENTS) as u32;
            match i % 3 {
                0 => TimedEvent::On(time, key, 0.8),
                1 => TimedEvent::Choke(time, key),
                _ => TimedEvent::Off(time, key),
            }
        })
        .collect();
    let list = EventList::new(&events);
    let (mut l, mut r) = (vec![0.0f32; BLOCK], vec![0.0f32; BLOCK]);
    for _ in 0..4 {
        plugin.process_events(None, &mut l, &mut r, &list);
    }
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    for _ in 0..8 {
        plugin.process_events(None, &mut l, &mut r, &list);
        assert!(l.iter().chain(&r).all(|s| s.is_finite()));
    }
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
}

/// Thousands of events in a block stay on their frames: the one hit sounds from its frame, no
/// event is moved to the block's start.
#[test]
fn thousands_of_events_in_a_block_stay_on_their_frames() {
    use clap_test_host::{EventList, TimedEvent};
    let dir = temp_dir("dense_late");
    let wav = dc_wav(&dir, 0.3);
    let plugin = kit();
    load(&plugin, 0, &[layer(&wav)]);
    let key = FIRST_PAD_NOTE as i16;
    // Releases and chokes of a pad that is not sounding do nothing; the only hit is at frame 200.
    let mut events: Vec<TimedEvent> = (0..4_000u32)
        .map(|i| match i % 2 {
            0 => TimedEvent::Choke(1 + i / 40, key),
            _ => TimedEvent::Off(1 + i / 40, key),
        })
        .collect();
    events.push(TimedEvent::On(200, key, 0.8));
    let (mut l, mut r) = (vec![0.0f32; 256], vec![0.0f32; 256]);
    plugin.process_events(None, &mut l, &mut r, &EventList::new(&events));
    assert!(l[..200].iter().chain(&r[..200]).all(|&s| s == 0.0));
    assert!(
        l[200..].iter().any(|&s| s.abs() > 0.1),
        "the hit sounds from frame 200"
    );
}

/// Every hit of a dense Gate block has its release in the same block: no event is dropped, so
/// once the 3 ms release has run out nothing sounds, and the block allocates nothing.
#[test]
fn ten_thousand_events_in_one_block_lose_none() {
    use clap_test_host::{EventList, TimedEvent};
    const FRAMES: usize = 4096;
    let dir = temp_dir("ten_thousand");
    let wav = dc_wav(&dir, 0.3);
    let plugin = kit();
    load(&plugin, 0, &[layer(&wav)]);
    let key = FIRST_PAD_NOTE as i16;
    let mut events = vec![TimedEvent::Param(0, MODE_BASE_ID, 1.0)];
    for i in 0..5_000u32 {
        let frame = i * 3 / 10;
        events.push(TimedEvent::On(frame, key, 0.7));
        events.push(TimedEvent::Off(frame + 1, key));
    }
    events.sort_by_key(TimedEvent::frame);
    let list = EventList::new(&events);
    let (mut l, mut r) = (vec![0.0f32; FRAMES], vec![0.0f32; FRAMES]);
    let allocs = alloc_counter::thread_alloc_count();
    let frees = alloc_counter::thread_free_count();
    plugin.process_events(None, &mut l, &mut r, &list);
    assert_eq!(alloc_counter::thread_alloc_count(), allocs, "allocations");
    assert_eq!(alloc_counter::thread_free_count(), frees, "frees");
    // The notes sound to the end of the event span: a dropped note-on would leave it silent.
    let span_end = events.last().unwrap().frame() as usize;
    assert!(
        (span_end.saturating_sub(100)..span_end).any(|i| l[i].abs() > 0.001 || r[i].abs() > 0.001),
        "the dense block sounds in its last 100 frames"
    );
    let quiet = EventList::new(&[]);
    for _ in 0..4 {
        plugin.process_events(None, &mut l, &mut r, &quiet);
    }
    assert!(
        l.iter().chain(&r).all(|&s| s == 0.0),
        "a release was lost: a voice still sounds"
    );
}
