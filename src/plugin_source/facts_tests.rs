//! `detach_effect` and `detach_instrument` give what the old downcasts in `EffectSlot::new`
//! and `TrackHandle::set_instrument` gave, for CLAP; the VST3 side is in `vst3_host`'s
//! `lifecycle_tests`.

use super::*;
use crate::clap_host::fake_plugin::{fake_effect_sized, fake_instrument, FakeState};
use crate::clap_host::{instantiate, plugins_in_file, ClapEffect, ClapPluginInfo};
use crate::lock::LockIgnorePoison;
use clap_abi::{CLAP_AUDIO_PORT_IS_MAIN, CLAP_NOTE_DIALECT_CLAP};
use std::sync::atomic::Ordering;

const BLOCK: usize = 256;
const STEREO_MAIN: (u32, u32) = (2, CLAP_AUDIO_PORT_IS_MAIN);

/// A fake effect with a main input, a sidechain input and (if asked) a note port.
fn fake_fx(note_port: bool, sidechain: bool) -> Box<dyn Effect> {
    let state = Arc::new(FakeState::default());
    {
        let mut answers = state.answers.lock_ignore_poison();
        answers.push(c"clap.audio-ports");
        if note_port {
            answers.push(c"clap.note-ports");
        }
    }
    state
        .note_dialects
        .store(CLAP_NOTE_DIALECT_CLAP, Ordering::Relaxed);
    let mut inputs = vec![STEREO_MAIN];
    if sidechain {
        inputs.push((2, 0));
    }
    *state.ports_in.lock_ignore_poison() = inputs;
    *state.ports_out.lock_ignore_poison() = vec![STEREO_MAIN];
    fake_effect_sized(state, "Fake FX", BLOCK).0
}

#[test]
fn a_fake_clap_effect_with_a_sidechain_and_a_note_port_reports_both_and_hands_over_its_gui() {
    let mut plugin = fake_fx(true, true);
    let (gui, facts) = detach_effect(&mut plugin);
    assert!(gui.is_some(), "the main-thread half moved out");
    assert!(facts.has_sidechain_port && facts.has_note_port);
    let clap = plugin.as_any_mut().downcast_mut::<ClapEffect>().unwrap();
    assert!(clap.main_thread_mut().is_none(), "nothing left behind");
}

#[test]
fn a_fake_clap_effect_without_those_ports_reports_neither() {
    let mut plugin = fake_fx(false, false);
    let (_, facts) = detach_effect(&mut plugin);
    assert!(!facts.has_sidechain_port && !facts.has_note_port);
}

#[test]
fn the_bundled_gate_s_facts_equal_what_its_clap_effect_answers() {
    let file = crate::plugin_library::bundled_clap("slimphonic_gate", "gate.clap");
    let info: ClapPluginInfo = plugins_in_file(&file)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the bundled Gate");
    let (mut plugin, _) = instantiate(&info, 48_000, BLOCK).expect("Gate loads");
    let clap = plugin.as_any_mut().downcast_mut::<ClapEffect>().unwrap();
    let expected = (
        clap.has_sidechain_port(),
        clap.has_note_port(),
        clap.loads_files(),
        clap.context_menu_supported(),
        Arc::as_ptr(&clap.readouts()),
    );
    let (gui, facts) = detach_effect(&mut plugin);
    assert!(gui.is_some());
    assert_eq!(
        (
            facts.has_sidechain_port,
            facts.has_note_port,
            facts.loads_files,
            facts.context_menu_supported,
            Arc::as_ptr(&facts.readouts),
        ),
        expected
    );
}

#[test]
fn a_fake_clap_instrument_hands_over_its_gui_and_leaves_the_effect_only_facts_false() {
    let (mut plugin, _) = fake_instrument(Arc::new(FakeState::default()), "Fake Synth", BLOCK);
    let (gui, facts) = detach_instrument(&mut plugin);
    assert!(gui.is_some());
    assert!(!facts.has_sidechain_port && !facts.has_note_port && !facts.context_menu_supported);
}

#[test]
fn a_plugin_of_no_host_format_has_no_gui_and_default_facts() {
    let mut plugin: Box<dyn Effect> = Box::new(crate::effects::NoopEffect);
    let (gui, facts) = detach_effect(&mut plugin);
    assert!(gui.is_none());
    assert!(!facts.has_sidechain_port && !facts.has_note_port && !facts.loads_files);
}

/// What a plugin's preset providers declare reaches the facts of an effect and of an
/// instrument, lowercase and without the dot; a plugin with no factory declares none.
#[test]
fn the_facts_carry_the_file_types_the_plugin_declares() {
    let declaring = || {
        let state = Arc::new(FakeState::default());
        *state.discovery.lock_ignore_poison() =
            Some(crate::clap_host::fake_plugin::FakeDiscovery {
                types: vec![
                    (None, Some("FXP".to_string())),
                    (None, Some(".h2p".to_string())),
                    (None, Some("fxp".to_string())),
                    (None, None),
                ],
            });
        state
    };
    let (mut effect, _) = crate::clap_host::fake_plugin::fake_effect(declaring(), "Fake");
    assert_eq!(
        detach_effect(&mut effect).1.preset_file_types,
        ["fxp", "h2p"]
    );
    let (mut synth, _) = fake_instrument(declaring(), "Fake Synth", BLOCK);
    assert_eq!(
        detach_instrument(&mut synth).1.preset_file_types,
        ["fxp", "h2p"]
    );
    let (mut plain, _) = fake_instrument(Arc::new(FakeState::default()), "Fake Synth", BLOCK);
    assert!(detach_instrument(&mut plain).1.preset_file_types.is_empty());
}
