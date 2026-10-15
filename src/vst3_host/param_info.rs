//! V8: how a VST3 parameter is presented. A `ParameterInfo` becomes a
//! control's flags, step count and module (`control_meta`, at load and on
//! `kParamTitlesChanged`), the module named by the controller's
//! `IUnitInfo` (`UnitNames`); and a value's text, both ways, comes from
//! the controller (`getParamStringByValue`, `getParamValueByString`).

use super::*;
use std::collections::HashMap;

/// The most units read from one controller: a bound on what an untrusted
/// count can make the host allocate.
const MAX_UNITS: i32 = 4096;
/// The most steps a parameter is taken to have: the panel's slider would
/// not be steppable by hand past this, and a bogus count is clamped to it.
const MAX_STEP_COUNT: i32 = 1024;

/// Each unit's module path for the generic panel: its name, under its
/// parent's when the parent is not the root ("Osc 1/Filter"; one level).
/// The root unit, and a unit the controller doesn't list, have none.
#[derive(Default)]
pub(super) struct UnitNames(HashMap<i32, Arc<str>>);

impl UnitNames {
    /// Asks the controller's `IUnitInfo`, if it has one. Main thread.
    pub(super) unsafe fn query(controller: *mut c_void) -> UnitNames {
        let Some(unit_info) = qi(controller, &IID_IUNIT_INFO) else {
            return UnitNames::default();
        };
        let vtbl = &*(*(unit_info as *const *const IUnitInfoVtbl));
        let count = (vtbl.get_unit_count)(unit_info).clamp(0, MAX_UNITS);
        let mut units: HashMap<i32, (i32, String)> = HashMap::new();
        for index in 0..count {
            let mut info = UnitInfo::default();
            if (vtbl.get_unit_info)(unit_info, index, &mut info) == K_RESULT_OK {
                units.insert(info.id, (info.parent_unit_id, char16_to_string(&info.name)));
            }
        }
        release(unit_info);
        UnitNames::from_units(&units)
    }

    /// The paths for `units` (id to parent id and name).
    fn from_units(units: &HashMap<i32, (i32, String)>) -> UnitNames {
        let paths = units
            .iter()
            .filter(|(&id, (_, name))| id != ROOT_UNIT_ID && !name.is_empty())
            .map(|(&id, (parent, name))| {
                let parent_name = (*parent != ROOT_UNIT_ID && *parent != NO_PARENT_UNIT_ID)
                    .then(|| units.get(parent))
                    .flatten()
                    .map(|(_, parent_name)| parent_name.as_str())
                    .filter(|parent_name| !parent_name.is_empty());
                let path = match parent_name {
                    Some(parent_name) => format!("{parent_name}/{name}"),
                    None => name.clone(),
                };
                (id, Arc::from(path))
            })
            .collect();
        UnitNames(paths)
    }

    fn module(&self, unit_id: i32) -> Arc<str> {
        self.0
            .get(&unit_id)
            .cloned()
            .unwrap_or_else(|| Arc::from(""))
    }
}

/// A `ParameterInfo` as a control's metadata: its flags (JUCE's MIDI
/// proxies hidden by name, `midi_map.rs`), its step count (clamped) and
/// its unit's module path.
pub(super) fn control_meta(
    info: &ParameterInfo,
    name: &str,
    units: &UnitNames,
) -> crate::effects::ControlMeta {
    let step_count = info.step_count.clamp(0, MAX_STEP_COUNT);
    let flags = crate::effects::ControlFlags::from_vst3(info.flags, step_count);
    crate::effects::ControlMeta {
        module: units.module(info.unit_id),
        flags: if is_juce_midi_proxy(name) {
            flags.with_hidden()
        } else {
            flags
        },
        step_count: step_count as u32,
    }
}

impl Vst3Gui {
    /// The controller's text for `value` of control `index`
    /// (`getParamStringByValue`), cached per index and value.
    pub(super) fn controller_param_text(&mut self, index: usize, value: f32) -> Option<String> {
        let id = *self.param_ids.get(index)?;
        let controller = self.controller_obj?;
        self.param_text
            .get_or_query(index, self.param_ids.len(), value, || unsafe {
                let vtbl = &*(*(controller as *const *const IEditControllerVtbl));
                let mut buf = [0 as Char16; STRING128_LEN];
                let r = (vtbl.get_param_string_by_value)(
                    controller,
                    id,
                    value as f64,
                    buf.as_mut_ptr(),
                );
                (r == K_RESULT_OK).then(|| char16_to_string(&buf))
            })
    }

    /// The normalized value the controller reads `text` as for control
    /// `index` (`getParamValueByString`); `None` if it can't.
    pub(super) fn controller_param_value(&mut self, index: usize, text: &str) -> Option<f32> {
        let id = *self.param_ids.get(index)?;
        let controller = self.controller_obj?;
        unsafe {
            let vtbl = &*(*(controller as *const *const IEditControllerVtbl));
            let mut buf = [0 as Char16; STRING128_LEN];
            write_char16(text, buf.as_mut_ptr(), buf.len());
            let mut value = 0.0f64;
            let r = (vtbl.get_param_value_by_string)(controller, id, buf.as_mut_ptr(), &mut value);
            (r == K_RESULT_OK && value.is_finite()).then_some(value.clamp(0.0, 1.0) as f32)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn units_name_their_parent_one_level_up() {
        let units: HashMap<i32, (i32, String)> = [
            (ROOT_UNIT_ID, (NO_PARENT_UNIT_ID, "Root".to_string())),
            (1, (ROOT_UNIT_ID, "Osc".to_string())),
            (2, (1, "Filter".to_string())),
            (3, (2, "Env".to_string())),
            (4, (99, "Orphan".to_string())),
        ]
        .into_iter()
        .collect();
        let names = UnitNames::from_units(&units);
        assert_eq!(&*names.module(ROOT_UNIT_ID), "");
        assert_eq!(&*names.module(1), "Osc");
        assert_eq!(&*names.module(2), "Osc/Filter");
        assert_eq!(&*names.module(3), "Filter/Env", "one level only");
        assert_eq!(&*names.module(4), "Orphan", "an unknown parent is left out");
        assert_eq!(&*names.module(7), "", "not listed");
    }

    #[test]
    fn a_parameter_info_becomes_its_meta() {
        let units = UnitNames::from_units(
            &[(5, (ROOT_UNIT_ID, "Amp".to_string()))]
                .into_iter()
                .collect(),
        );
        let info = ParameterInfo {
            step_count: 5000,
            unit_id: 5,
            flags: PARAM_CAN_AUTOMATE,
            ..Default::default()
        };
        let meta = control_meta(&info, "Gain", &units);
        assert_eq!(meta.step_count, MAX_STEP_COUNT as u32, "clamped");
        assert!(meta.flags.stepped() && meta.flags.automatable());
        assert_eq!(&*meta.module, "Amp");
        let info = ParameterInfo {
            step_count: -3,
            flags: PARAM_CAN_AUTOMATE,
            ..Default::default()
        };
        assert_eq!(control_meta(&info, "Gain", &units).step_count, 0);
        assert!(control_meta(&info, "MIDI CC 3|7", &units).flags.hidden());
        assert!(!control_meta(&info, "Cutoff", &units).flags.hidden());
    }
}
