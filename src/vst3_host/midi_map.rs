//! V6: the `IMidiMapping` table, and hiding the parameters it names that
//! nobody should see (JUCE's "MIDI CC" proxies).
//!
//! VST3 has no raw MIDI event: a CC, channel pressure or pitch bend reaches
//! a plugin as a point on whatever parameter `getMidiControllerAssignment`
//! names for it. The table is asked once per (channel, controller) on the
//! main thread, at load and on `kMidiCCAssignmentChanged`, and handed to
//! the instrument's audio half through `Vst3Core::midi_map` (a `Mailbox`;
//! the replaced table is freed on the main thread at the next hand-over).
//! MIDI-driven points go to the processor only: they don't move the host's
//! control or the controller. Fine for what they drive in practice, JUCE's
//! hidden proxies; the controller learns a mapped visible parameter's value
//! through the plugin's own processor-to-controller traffic, if at all.

use super::*;

/// MIDI channels a table covers.
pub(super) const MIDI_CHANNELS: usize = 16;
/// Controllers per channel: CC 0..=127, then `kAfterTouch` (128) and
/// `kPitchBend` (129).
pub(super) const MIDI_CONTROLLERS: usize = 130;

/// For event bus 0, each (channel, controller)'s parameter, as an index
/// into the instance's parameter list (an id the plugin names that isn't
/// in the list is left unmapped).
pub(crate) struct MidiMap {
    targets: [[Option<u32>; MIDI_CONTROLLERS]; MIDI_CHANNELS],
}

impl MidiMap {
    /// Nothing mapped.
    pub(super) fn empty() -> Box<MidiMap> {
        Box::new(MidiMap {
            targets: [[None; MIDI_CONTROLLERS]; MIDI_CHANNELS],
        })
    }

    /// Asks the controller's `IMidiMapping` (if it has one) for every
    /// (channel, controller). Main thread.
    pub(super) unsafe fn query(
        controller: *mut c_void,
        index_of: impl Fn(u32) -> Option<usize>,
    ) -> Box<MidiMap> {
        let mut map = MidiMap::empty();
        let Some(midi_mapping) = qi(controller, &IID_IMIDI_MAPPING) else {
            return map;
        };
        let vtbl = &*(*(midi_mapping as *const *const IMidiMappingVtbl));
        for (channel, row) in map.targets.iter_mut().enumerate() {
            for (number, target) in row.iter_mut().enumerate() {
                let mut id: u32 = 0;
                let mapped = (vtbl.get_midi_controller_assignment)(
                    midi_mapping,
                    0,
                    channel as i16,
                    number as i16,
                    &mut id,
                ) == K_RESULT_TRUE;
                if mapped {
                    *target = index_of(id).map(|i| i as u32);
                }
            }
        }
        release(midi_mapping);
        map
    }

    /// The parameter (index) `controller` on `channel` drives. Wait-free.
    pub(super) fn target(&self, channel: u8, controller: u8) -> Option<usize> {
        self.targets
            .get(channel as usize)?
            .get(controller as usize)
            .copied()
            .flatten()
            .map(|i| i as usize)
    }

    /// Every parameter (index) some controller drives, ascending, once.
    pub(super) fn targeted(&self) -> Vec<usize> {
        let mut out: Vec<usize> = self
            .targets
            .iter()
            .flatten()
            .filter_map(|t| t.map(|i| i as usize))
            .collect();
        out.sort_unstable();
        out.dedup();
        out
    }
}

/// JUCE's per-channel controller proxies, "MIDI CC <channel>|<controller>"
/// (2080 of them on a JUCE instrument that takes MIDI).
fn is_juce_midi_proxy(name: &str) -> bool {
    let Some(rest) = name.strip_prefix("MIDI CC ") else {
        return false;
    };
    let digits = |s: &str| !s.is_empty() && s.bytes().all(|b| b.is_ascii_digit());
    rest.split_once('|')
        .is_some_and(|(channel, number)| digits(channel) && digits(number))
}

/// A `ParameterInfo`'s flags as a control's, with JUCE's MIDI proxies
/// hidden by name.
pub(super) fn control_flags(info_flags: i32, name: &str) -> crate::effects::ControlFlags {
    let flags = crate::effects::ControlFlags::from_vst3(info_flags);
    if is_juce_midi_proxy(name) {
        flags.with_hidden()
    } else {
        flags
    }
}

impl Vst3Gui {
    /// Asks `IMidiMapping` for the table again, hides each parameter it
    /// targets that can't be automated (a proxy by another name), and
    /// returns the table for the audio half. Main thread.
    pub(super) fn query_midi_map(&mut self) -> Box<MidiMap> {
        let map = match self.controller_obj {
            Some(controller) => unsafe {
                MidiMap::query(controller, |id| self.dirty_params.index_of(id))
            },
            None => MidiMap::empty(),
        };
        self.midi_targets = map.targeted();
        self.hide_midi_targets();
        map
    }

    /// Hides each table target that can't be automated; again after a
    /// `ParameterInfo` re-read resets the flags.
    pub(super) fn hide_midi_targets(&self) {
        for &index in &self.midi_targets {
            let Some(control) = self.controls.get(index) else {
                continue;
            };
            let meta = control.meta();
            if !meta.flags.automatable() && !meta.flags.hidden() {
                control.set_meta(crate::effects::ControlMeta {
                    flags: meta.flags.with_hidden(),
                    ..meta
                });
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn juce_proxy_names_are_recognised() {
        assert!(is_juce_midi_proxy("MIDI CC 0|1"));
        assert!(is_juce_midi_proxy("MIDI CC 15|129"));
        for name in [
            "MIDI CC",
            "MIDI CC 0",
            "MIDI CC a|1",
            "MIDI CC 0|",
            "Cutoff",
        ] {
            assert!(!is_juce_midi_proxy(name), "{name}");
        }
        assert!(control_flags(1, "MIDI CC 3|7").hidden());
        assert!(!control_flags(1, "Cutoff").hidden());
    }

    #[test]
    fn an_empty_map_targets_nothing() {
        let map = MidiMap::empty();
        assert_eq!(map.target(0, 1), None);
        assert_eq!(map.target(16, 1), None, "out of range");
        assert_eq!(map.target(0, 200), None, "out of range");
        assert!(map.targeted().is_empty());
    }
}
