//! `com.slimphonic.param.motion`: where the LFOs have the knobs of the newest sounding voice,
//! filled after each rendered piece of a block and read by the host right after `process`.

use clap_abi::*;

use crate::lfo::OscTarget;
use crate::params::*;
use crate::render::BlockSettings;
use crate::{AudioState, Plugin};

impl AudioState {
    /// The values at the last frame of the piece just rendered, `frames` long.
    pub(crate) fn fill_motion(&mut self, block: &BlockSettings, frames: usize) {
        self.motion_count = 0;
        let filter = block.filter_mode != FilterMode::Off && self.p[PARAM_FILTER_LFO_DEPTH] != 0.0;
        if !block.osc_lfo_active && !filter {
            return;
        }
        let sounding = self.voices.iter().filter(|v| v.is_sounding());
        let Some(lfo) = sounding.max_by_key(|v| v.age).map(|v| v.lfo) else {
            return;
        };
        for o in 0..NUM_OSC {
            let (target, applied) = lfo.applied_now(o);
            // Also drops what a voice's LFO keeps once no row is heard and it stands still.
            if target != block.osc_lfo.heard_target(o) {
                continue;
            }
            match target.knob(o) {
                Some(knob) => self.push_motion(knob, block.osc_lfo.base[o] + applied),
                // Fine has no target knob of its own: it is applied as a pitch ratio.
                None if target == OscTarget::Fine => {
                    let cents = 1200.0 * applied.log2();
                    self.push_motion(osc_fine(o), self.p[osc_fine(o)] + cents);
                }
                None => {}
            }
        }
        if let (true, Some(&ratio)) = (filter, self.filter_lfo.ratios[..frames].last()) {
            self.push_motion(PARAM_FILTER_CUTOFF, self.p[PARAM_FILTER_CUTOFF] * ratio);
        }
    }

    fn push_motion(&mut self, param: usize, value: f64) {
        let spec = &PARAM_SPECS[param];
        self.motion[self.motion_count] = ClapParamMotionEntry {
            param_id: param as u32,
            value: value.clamp(spec.min, spec.max) as f32,
        };
        self.motion_count += 1;
    }
}

unsafe extern "C" fn motion_get(
    plugin: *const ClapPlugin,
    out: *mut [ClapParamMotionEntry; PARAM_MOTION_MAX],
) -> u32 {
    clap_abi::ffi_guard(0, || {
        let audio = Plugin::audio_of(plugin);
        *out = audio.motion;
        audio.motion_count as u32
    })
}

pub(crate) static MOTION_EXT: ClapPluginParamMotion = ClapPluginParamMotion { get: motion_get };
