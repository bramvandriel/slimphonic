//! `com.slimphonic.param.motion`: where the LFOs have the knobs of the newest sounding voice,
//! worked out after each block and read by the host right after `process`.

use clap_abi::*;

use crate::lfo::{LfoShape, OscTarget, VoiceLfo};
use crate::params::*;
use crate::render::LfoDepths;
use crate::{AudioState, Plugin};

impl AudioState {
    pub(crate) fn publish_motion(&mut self) {
        self.motion_count = 0;
        let filter = self.p[PARAM_LFO_FILTER_DEPTH] != 0.0;
        if !filter && self.heard_rows == [OscTarget::None; NUM_OSC] {
            return;
        }
        let sounding = self.voices.iter().filter(|v| v.is_sounding());
        let Some(lfo) = sounding.max_by_key(|v| v.age).map(|v| v.lfo) else {
            return;
        };
        for o in 0..NUM_OSC {
            if let Some((param, value)) = self.row_motion(&lfo, o) {
                self.push_motion(param, value);
            }
        }
        if filter {
            let step = self.p[PARAM_LFO_RATE] / self.sample_rate_or_default();
            let lfo = self.lfo.value(LfoShape::Sine, step);
            let ratio = LfoDepths::new(self).filter_lfo_at(lfo);
            self.push_motion(PARAM_FILTER_CUTOFF, self.p[PARAM_FILTER_CUTOFF] * ratio);
        }
    }

    /// Row `o`'s knob and where the row has it.
    fn row_motion(&self, lfo: &VoiceLfo, o: usize) -> Option<(usize, f64)> {
        let (target, applied) = lfo.applied_now(o);
        // Also drops what a voice's LFO keeps once no row is heard and it stands still.
        if target != self.heard_rows[o] {
            return None;
        }
        match target {
            // Fine is applied as a pitch ratio.
            OscTarget::Fine => Some((osc_fine(o), self.p[osc_fine(o)] + 1200.0 * applied.log2())),
            OscTarget::ModAmount => Some((mod_amount(o), self.wheeled_mod_amount(o) + applied)),
            _ => target.knob(o).map(|knob| (knob, self.p[knob] + applied)),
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
