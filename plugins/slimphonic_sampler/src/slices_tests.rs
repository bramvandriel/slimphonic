//! Tests: the slice table as state, `com.slimphonic.sampler.slices`, and the Slicer's params.

use super::*;
use crate::handoff_tests::{state_blob, SERIAL};
use crate::state::*;
use clap_test_host::TestPlugin;
use sample_asset::{SliceMethod, SliceTable};

pub(crate) fn sampler() -> TestPlugin {
    TestPlugin::new(&clap_entry, PLUGIN_ID)
}

pub(crate) fn slices_ext(plugin: &TestPlugin) -> &ClapPluginSamplerSlices {
    // SAFETY: the Sampler answers this id with this struct.
    unsafe { plugin.extension::<ClapPluginSamplerSlices>(CLAP_EXT_SAMPLER_SLICES) }
        .expect("the Sampler offers the slices extension")
}

/// The settings `get_settings` reports, read in two calls as a host would.
pub(crate) fn get_settings(plugin: &TestPlugin) -> Vec<u8> {
    let ext = slices_ext(plugin);
    // SAFETY: a null buffer with capacity 0 only asks for the length.
    let len = unsafe { (ext.get_settings)(plugin.ptr(), std::ptr::null_mut(), 0) };
    let mut bytes = vec![0u8; len as usize];
    // SAFETY: `bytes` holds `len` bytes.
    let again = unsafe { (ext.get_settings)(plugin.ptr(), bytes.as_mut_ptr(), len) };
    assert_eq!(again, len);
    bytes
}

pub(crate) fn set_settings(plugin: &TestPlugin, bytes: &[u8]) -> bool {
    let ext = slices_ext(plugin);
    // SAFETY: `bytes` is valid for its length.
    unsafe { (ext.set_settings)(plugin.ptr(), bytes.as_ptr(), bytes.len() as u32) }
}

/// A table with something in every field.
fn edited_table() -> SliceTable {
    let mut table = SliceTable::default();
    table.set_method(SliceMethod::Divisions, &[]);
    table.add_point(0.25);
    table.add_point(0.6);
    table.set_base_key(Some(36));
    table.set_white_keys(true);
    table
}

pub(crate) fn default_values() -> Vec<f64> {
    let params = Params::new();
    (0..PARAM_COUNT)
        .map(|id| params.value(id).unwrap())
        .collect()
}

#[test]
fn set_then_get_returns_the_same_settings() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    assert_eq!(
        get_settings(&plugin),
        SliceTable::default().to_bytes(),
        "a new Sampler has the default table"
    );
    let bytes = edited_table().to_bytes();
    assert!(set_settings(&plugin, &bytes));
    assert_eq!(get_settings(&plugin), bytes);
}

#[test]
fn a_set_that_does_not_read_whole_changes_nothing() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    let good = edited_table().to_bytes();
    assert!(set_settings(&plugin, &good));
    assert!(!set_settings(&plugin, b"garbage"));
    assert!(!set_settings(&plugin, &good[..good.len() - 2]), "cut short");
    assert_eq!(get_settings(&plugin), good);
}

#[test]
fn a_short_buffer_gets_the_first_bytes_and_the_full_length() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    let bytes = edited_table().to_bytes();
    assert!(set_settings(&plugin, &bytes));
    let mut out = [0u8; 4];
    let ext = slices_ext(&plugin);
    // SAFETY: `out` holds 4 bytes.
    let len = unsafe { (ext.get_settings)(plugin.ptr(), out.as_mut_ptr(), 4) };
    assert_eq!(len as usize, bytes.len());
    assert_eq!(&out, &bytes[..4]);
}

#[test]
fn the_table_round_trips_through_the_state() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let first = sampler();
    let table = edited_table().to_bytes();
    assert!(set_settings(&first, &table));
    let saved = first.save().expect("state saves");
    assert!(saved.ends_with(&table), "the table closes the state");
    let second = sampler();
    assert!(second.load(&saved));
    assert_eq!(get_settings(&second), table);
    assert_eq!(second.save(), Some(saved));
}

/// A state cut inside its table keeps the params, the path and the table's valid prefix.
#[test]
fn a_state_cut_short_in_its_table_keeps_the_valid_prefix() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut values = default_values();
    values[PARAM_ATTACK as usize] = 9.0;
    let table = edited_table();
    let full = state_blob(&values, "", &table.to_bytes());
    // The second manual point's last bytes are gone, and the suppressed list with them.
    let cut = &full[..full.len() - 6];
    let plugin = sampler();
    assert!(plugin.load(cut));
    assert_eq!(plugin.get_value(PARAM_ATTACK), Some(9.0));
    let (kept, _) = SliceTable::from_bytes(&get_settings(&plugin));
    assert_eq!(kept.method(), SliceMethod::Divisions);
    assert_eq!(kept.base_key(), Some(36));
    assert!(kept.white_keys());
    assert_eq!(
        kept.manual_points()
            .iter()
            .map(|p| p.position)
            .collect::<Vec<_>>(),
        [0.25],
        "the whole first point stays, the cut one goes"
    );

    // No table at all: the default one.
    let no_table = &full[..full.len() - table.to_bytes().len() - 4];
    let plugin = sampler();
    assert!(set_settings(&plugin, &edited_table().to_bytes()));
    assert!(plugin.load(no_table));
    assert_eq!(get_settings(&plugin), SliceTable::default().to_bytes());
}

#[test]
fn a_state_with_a_garbage_table_loads_its_params_and_a_default_table() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let mut values = default_values();
    values[PARAM_ATTACK as usize] = 9.0;
    let plugin = sampler();
    let garbage = [0xA5u8; 40];
    assert!(plugin.load(&state_blob(&values, "", &garbage)));
    assert_eq!(plugin.get_value(PARAM_ATTACK), Some(9.0));
    assert_eq!(get_settings(&plugin), SliceTable::default().to_bytes());

    // A length past any real table reads no more than the cap and never panics.
    let mut huge = state_blob(&values, "", &[]);
    let at = huge.len() - 4;
    huge[at..].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(plugin.load(&huge));
}

/// Version 5 (and older) is refused and leaves the instance as it was; the host then
/// brings the params back by name and the sample as raw PCM.
#[test]
fn a_version_5_state_is_refused_and_leaves_the_instance_untouched() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let plugin = sampler();
    plugin.flush_values(&[(PARAM_ATTACK, 0.5)]);
    let table = edited_table().to_bytes();
    assert!(set_settings(&plugin, &table));
    let mut bytes = STATE_MAGIC.to_le_bytes().to_vec();
    bytes.extend_from_slice(&5u32.to_le_bytes());
    for id in 0..PARAM_SLICE_TRIGGER {
        let v = if id == PARAM_ATTACK { 9.0 } else { 0.0 };
        bytes.extend_from_slice(&f64::to_le_bytes(v));
    }
    bytes.extend_from_slice(&0u32.to_le_bytes());
    assert!(!plugin.load(&bytes));
    assert_eq!(plugin.get_value(PARAM_ATTACK), Some(0.5));
    assert_eq!(get_settings(&plugin), table);
}

#[test]
fn the_four_slicer_params_have_their_names_ranges_and_defaults() {
    let _serial = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    let expect = [
        (PARAM_SLICE_TRIGGER, "Slice Trigger", "One-shot", "Gate"),
        (PARAM_SLICE_VOICES, "Slice Voices", "Poly", "Mono"),
        (PARAM_PLAY_THROUGH, "Play Through", "Off", "On"),
        (PARAM_MODE, "Mode", "Playback", "Slicer"),
    ];
    let plugin = sampler();
    for (id, name, at_0, at_1) in expect {
        let spec = &PARAM_SPECS[id as usize];
        assert_eq!(spec.name, name);
        assert_eq!(
            (spec.min, spec.max, spec.default),
            (0.0, 1.0, 0.0),
            "{name}"
        );
        assert!(spec.is_stepped(), "{name}");
        assert_eq!(plugin.get_value(id), Some(0.0), "{name}");
        assert_eq!(params::value_to_text(id, 0.0).as_deref(), Some(at_0));
        assert_eq!(params::value_to_text(id, 1.0).as_deref(), Some(at_1));
    }
    assert_eq!(
        PARAM_MODE,
        PARAM_COUNT - 1,
        "appended: every older id stays"
    );
}

/// Mode rebuilds the sample, so a host must not automate it; the other three may be.
#[test]
fn only_mode_is_not_automatable() {
    for id in [PARAM_SLICE_TRIGGER, PARAM_SLICE_VOICES, PARAM_PLAY_THROUGH] {
        assert_ne!(
            PARAM_SPECS[id as usize].flags & CLAP_PARAM_IS_AUTOMATABLE,
            0
        );
    }
    assert_eq!(
        PARAM_SPECS[PARAM_MODE as usize].flags & CLAP_PARAM_IS_AUTOMATABLE,
        0
    );
}

#[test]
fn every_parameter_text_round_trips() {
    clap_plugin_support::assert_param_text_round_trips::<super::Shared>();
}
