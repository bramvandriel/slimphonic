//! The committed Slim Meter Bridge hosted through the real path: its second input gets the
//! host's sidechain picker, and the audio comes out of a live and an offline render untouched.

use super::*;
use crate::effects::{EffectChain, EffectSlot};
use crate::plugin_source::PluginSource;

const BLOCK: usize = 512;
const RATE: u32 = 48_000;

fn bridge() -> ClapPluginInfo {
    let file = crate::plugin_library::bundled_clap("slimphonic_meter_bridge", "meter_bridge.clap");
    plugins_in_file(&file)
        .unwrap_or_default()
        .into_iter()
        .next()
        .expect("the committed Meter Bridge loads")
}

fn slot_of(info: &ClapPluginInfo) -> Arc<EffectSlot> {
    let (effect, controls) = instantiate(info, RATE, BLOCK).expect("hosts");
    let source = PluginSource::Clap {
        path: info.path.clone(),
        plugin_id: info.plugin_id.clone(),
    };
    EffectSlot::new("Meter Bridge".into(), source, controls, effect, None)
}

/// Interleaved stereo noise with denormals and negative zeros among it.
fn noise() -> Vec<f32> {
    let mut state = 12_345u32;
    (0..BLOCK * 2)
        .map(|i| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            match i % 7 {
                0 => f32::from_bits(state & 0x007f_ffff),
                1 => -0.0,
                _ => (state >> 8) as f32 / (1 << 23) as f32 - 1.0,
            }
        })
        .collect()
}

fn through(chain: &EffectChain, input: &[f32]) -> Vec<f32> {
    let mut buffer = input.to_vec();
    chain.process(
        &mut buffer,
        2,
        RATE,
        &crate::instrument::TransportInfo::default(),
        0,
        crate::effects::InputLateness::NONE,
        &mut Vec::new(),
        &mut |_: u64, _: &mut Vec<f32>| None,
    );
    buffer
}

fn bits(samples: &[f32]) -> Vec<u32> {
    samples.iter().map(|s| s.to_bits()).collect()
}

#[test]
fn the_committed_clap_loads_in_the_host_and_offers_the_sidechain_picker() {
    let info = bridge();
    assert_eq!(info.name, "Slim Meter Bridge");
    assert_eq!(info.category(), Some("analyzer"));
    let slot = slot_of(&info);
    assert!(
        slot.has_sidechain_port(),
        "the second input is a sidechain port"
    );
    let (mut effect, controls) = instantiate(&info, RATE, BLOCK).expect("hosts");
    assert!(controls.is_empty(), "no parameters");
    assert!(effect
        .as_any_mut()
        .downcast_mut::<ClapEffect>()
        .unwrap()
        .has_sidechain_port());
}

#[test]
fn offline_render_through_it_is_bit_identical() {
    let slot = slot_of(&bridge());
    let chain = EffectChain::new();
    chain.edit(|slots| slots.push(slot.clone()));
    let input = noise();
    // The first block after a switch may be a warm-up; the next ones are the render.
    assert_eq!(bits(&through(&chain, &input)), bits(&input), "live");
    slot.set_render_offline(true, None);
    for block in 0..4 {
        assert_eq!(
            bits(&through(&chain, &input)),
            bits(&input),
            "offline block {block}"
        );
    }
    slot.set_render_offline(false, None);
    assert_eq!(bits(&through(&chain, &input)), bits(&input), "live again");
}
