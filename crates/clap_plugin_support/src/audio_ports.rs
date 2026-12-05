//! A plugin's `clap.audio-ports` table ([`AudioPort`], [`PluginAudioPorts`],
//! [`Instance::audio_ports_ext`]): every bundled port is stereo, its id is its index and
//! the first port of a direction is the main one.

use crate::Instance;
use clap_abi::{
    ffi_guard, ClapAudioPortInfo, ClapPlugin, ClapPluginAudioPorts, CLAP_AUDIO_PORT_IS_MAIN,
};

/// One stereo audio port.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AudioPort {
    pub name: &'static str,
    /// The input or output index this port processes in place with, `u32::MAX` for none.
    pub in_place_pair: u32,
}

impl AudioPort {
    pub const fn stereo(name: &'static str) -> Self {
        Self {
            name,
            in_place_pair: u32::MAX,
        }
    }

    pub const fn in_place(self, pair: u32) -> Self {
        Self {
            in_place_pair: pair,
            ..self
        }
    }
}

/// Shared state of a plugin with audio ports, for [`Instance::audio_ports_ext`].
pub trait PluginAudioPorts {
    const INPUTS: &'static [AudioPort];
    const OUTPUTS: &'static [AudioPort];
}

impl<S: PluginAudioPorts, A> Instance<S, A> {
    /// A whole `clap.audio-ports` answering from `S::INPUTS` and `S::OUTPUTS`.
    pub const fn audio_ports_ext() -> ClapPluginAudioPorts {
        ClapPluginAudioPorts {
            count: Self::audio_ports_count,
            get: Self::audio_ports_get,
        }
    }

    fn audio_ports(is_input: bool) -> &'static [AudioPort] {
        if is_input {
            S::INPUTS
        } else {
            S::OUTPUTS
        }
    }

    unsafe extern "C" fn audio_ports_count(_plugin: *const ClapPlugin, is_input: bool) -> u32 {
        ffi_guard(0, || Self::audio_ports(is_input).len() as u32)
    }

    unsafe extern "C" fn audio_ports_get(
        _plugin: *const ClapPlugin,
        index: u32,
        is_input: bool,
        info: *mut ClapAudioPortInfo,
    ) -> bool {
        ffi_guard(false, || {
            let Some(port) = Self::audio_ports(is_input).get(index as usize) else {
                return false;
            };
            if info.is_null() {
                return false;
            }
            let info = &mut *info;
            info.id = index;
            crate::write_c_string(&mut info.name, port.name);
            info.flags = if index == 0 {
                CLAP_AUDIO_PORT_IS_MAIN
            } else {
                0
            };
            info.channel_count = 2;
            info.port_type = c"stereo".as_ptr();
            info.in_place_pair = port.in_place_pair;
            true
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ffi::CStr;

    struct Ports;
    impl PluginAudioPorts for Ports {
        const INPUTS: &'static [AudioPort] =
            &[AudioPort::stereo("Input"), AudioPort::stereo("Side")];
        const OUTPUTS: &'static [AudioPort] = &[AudioPort::stereo("Out").in_place(0)];
    }

    fn ask(ext: &ClapPluginAudioPorts, index: u32, is_input: bool) -> Option<ClapAudioPortInfo> {
        // SAFETY: the callbacks ignore the plugin pointer; `info` is a plain C struct.
        unsafe {
            let mut info: ClapAudioPortInfo = std::mem::zeroed();
            (ext.get)(std::ptr::null(), index, is_input, &mut info).then_some(info)
        }
    }

    #[test]
    fn the_table_answers_count_id_main_flag_name_and_in_place_pair_per_port() {
        let ext = Instance::<Ports, ()>::audio_ports_ext();
        assert_eq!(unsafe { (ext.count)(std::ptr::null(), true) }, 2);
        assert_eq!(unsafe { (ext.count)(std::ptr::null(), false) }, 1);
        // (index, is_input, name, main, in_place_pair)
        let rows = [
            (0, true, "Input", true, u32::MAX),
            (1, true, "Side", false, u32::MAX),
            (0, false, "Out", true, 0),
        ];
        for (index, is_input, name, main, pair) in rows {
            let info = ask(&ext, index, is_input).expect("port exists");
            assert_eq!(info.id, index);
            assert_eq!(
                unsafe { CStr::from_ptr(info.name.as_ptr()) }.to_str(),
                Ok(name)
            );
            assert_eq!(info.flags == CLAP_AUDIO_PORT_IS_MAIN, main);
            assert_eq!(info.channel_count, 2);
            assert_eq!(unsafe { CStr::from_ptr(info.port_type) }, c"stereo");
            assert_eq!(info.in_place_pair, pair);
        }
        assert!(ask(&ext, 1, false).is_none());
        assert!(ask(&ext, 2, true).is_none());
        assert!(!unsafe { (ext.get)(std::ptr::null(), 0, true, std::ptr::null_mut()) });
    }
}
