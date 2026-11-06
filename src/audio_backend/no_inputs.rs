//! The input backend of a system with no capture implementation yet:
//! it lists nothing and refuses to open. Selected off Linux, where the
//! libpulse capture does not exist; compiled everywhere so its test runs.

use std::sync::Arc;

use crate::audio_input::{AudioInputBackend, InputCapture, InputPick, InputSource};

// Unused on Linux, which has the libpulse capture; only its test builds it there.
#[cfg_attr(target_os = "linux", allow(dead_code))]
pub struct NoInputs;

impl AudioInputBackend for NoInputs {
    fn list_sources(&self) -> Vec<InputSource> {
        Vec::new()
    }

    fn open(&self, _pick: &InputPick, _output_rate: u32) -> Result<Arc<dyn InputCapture>, String> {
        Err("this system has no input backend yet".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::audio_input::InputChannels;

    #[test]
    fn no_inputs_lists_nothing() {
        assert!(NoInputs.list_sources().is_empty());
    }

    #[test]
    fn no_inputs_open_is_an_error_naming_the_reason() {
        let pick = InputPick {
            source_id: "any".to_string(),
            source_channels: 2,
            channels: InputChannels::Mono(0),
        };
        let err = NoInputs.open(&pick, 48_000).err().expect("open must fail");
        assert!(err.contains("no input backend"), "{err}");
    }
}
