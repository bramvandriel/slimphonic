//! Test-only: what the user may resize in a plugin window (`PanelResize`), per bundled panel,
//! per builder and for a third-party plugin's tabs. No window is opened.

use super::*;
use crate::clap_host::fake_plugin::{fake_effect, FakeState};
use PanelResize::{Both, Fixed, Width};

#[test]
fn every_bundled_effect_panel_states_its_resize_fact() {
    use effects::BundledEffectKind as K;
    for kind in K::ALL {
        let expected = match kind {
            K::ParametricEq | K::TransientShaper | K::Arpeggiatore => Width,
            K::Delay
            | K::Reverb
            | K::Gate
            | K::Compressor
            | K::Limiter
            | K::Saturation
            | K::Chorus
            | K::StereoImager
            | K::Wummsgeber
            | K::Zuiver
            | K::MeterBridge => Fixed,
        };
        assert_eq!(
            dedicated_effect_window_size(kind).resize,
            expected,
            "{kind:?}"
        );
    }
}

#[test]
fn a_bundled_instrument_window_is_fixed_except_the_sampler_and_luthier() {
    // The instrument size match sits in `draw_instrument_editor_window`; read it as source so
    // a new kind cannot state its fact elsewhere.
    let src = include_str!("instrument_window.rs");
    for (kind, fact) in [
        ("TriadicSynth", "Fixed"),
        ("Sampler", "Both"),
        ("DrumKit", "Fixed"),
        ("Groovebox", "Fixed"),
        ("Luthier", "Both"),
        ("Piano", "Fixed"),
    ] {
        let arm = src
            .split(&format!("BundledInstrumentKind::{kind} =>"))
            .nth(1)
            .unwrap_or_else(|| panic!("{kind} has no arm in the size match"));
        let arm = &arm[..arm.find("BundledInstrumentKind::").unwrap_or(arm.len())];
        assert!(
            arm.contains(&format!("{fact},\n")) || arm.contains(&format!("{fact})")),
            "{kind}"
        );
    }
}

fn resizable_of(builder: &egui::ViewportBuilder) -> Option<bool> {
    builder.resizable
}

#[test]
fn a_fixed_window_is_not_resizable_a_width_only_one_keeps_its_height_and_both_changes_nothing() {
    let base = || egui::ViewportBuilder::default();
    let size = [500.0, 321.0];
    assert_eq!(resizable_of(&Fixed.apply(base(), size)), Some(false));

    let width = Width.apply(base(), size);
    assert_eq!(resizable_of(&width), Some(true));
    assert_eq!(width.min_inner_size.map(|v| v.y), Some(321.0));
    let max = width.max_inner_size.unwrap();
    assert_eq!(max.y, 321.0);
    assert!(max.x.is_infinite());

    let both = Both.apply(base(), size);
    assert_eq!(resizable_of(&both), Some(true));
    assert_eq!(both.min_inner_size, None);
    assert_eq!(both.max_inner_size, None);
}

/// The fake effect with a GUI, created, that answers `can_resize` with `resizable`.
fn created_gui_slot(resizable: bool) -> Arc<effects::EffectSlot> {
    let state = Arc::new(FakeState::default());
    state.answers.lock_ignore_poison().push(c"clap.gui");
    state.gui_embeddable.store(true, Ordering::Relaxed);
    state.gui_resizable.store(resizable, Ordering::Relaxed);
    let (processor, controls) = fake_effect(state, "Fake");
    let source = crate::plugin_source::PluginSource::Clap {
        path: "/nowhere/fake.clap".into(),
        plugin_id: "com.slimphonic.fake".to_string(),
    };
    effects::EffectSlot::new("Fake".to_string(), source, controls, processor, None)
}

#[test]
fn a_third_party_window_follows_its_guis_can_resize_only_on_the_native_tab() {
    for (resizable, native_expected) in [(false, Fixed), (true, Both)] {
        let slot = created_gui_slot(resizable);
        let access = NativeGuiAccess(&*slot, None);
        // Before the GUI exists its size is unknown: free.
        assert_eq!(PanelResize::third_party(true, &access), Both);
        assert!(access.gui_create(1.0, None).is_some());
        assert_eq!(PanelResize::third_party(true, &access), native_expected);
        // The Generic tab is a list: always free.
        assert_eq!(PanelResize::third_party(false, &access), Both);
    }
}

#[test]
fn a_generator_clips_editor_is_not_resizable_and_the_piano_roll_is() {
    let mut clip = crate::midi_clip::MidiClip::new(1, "c".to_string());
    let (roll, _) = crate::ui::tracks::piano_roll_windows::clip_editor_builder(&clip);
    assert_eq!(roll.resizable, Some(true));
    clip.generator = Some(crate::midi_generator::GeneratorKind::ALL[0].init());
    let (generator, _) = crate::ui::tracks::piano_roll_windows::clip_editor_builder(&clip);
    assert_eq!(generator.resizable, Some(false));
}
