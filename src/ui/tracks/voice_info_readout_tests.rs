use super::*;

fn readout(count: u32, capacity: u32) -> Option<String> {
    voice_info_readout(&clap_abi::ClapVoiceInfo {
        voice_count: count,
        voice_capacity: capacity,
        flags: 0,
    })
    .map(|(label, _)| label)
}

#[test]
fn shows_the_patch_voices_of_the_capacity() {
    assert_eq!(readout(4, 8).as_deref(), Some("voices 4/8"));
    assert_eq!(readout(16, 16).as_deref(), Some("16 voices"));
    assert_eq!(readout(1, 1).as_deref(), Some("1 voice"));
    assert_eq!(readout(1, 64).as_deref(), Some("voices 1/64"));
}

#[test]
fn a_count_outside_the_spec_shows_the_capacity_alone() {
    // A plugin breaking the spec's `1 <= count <= capacity`.
    assert_eq!(readout(0, 16).as_deref(), Some("16 voices"));
    assert_eq!(readout(9, 8).as_deref(), Some("8 voices"));
    assert_eq!(readout(0, 0), None);
}
