//! `clap.params` from one parameter description per id plus the plugin's
//! own value storage.

use crate::{param_values, write_c_string, Instance};
use clap_abi::{
    ffi_guard, ClapInputEvents, ClapOutputEvents, ClapParamInfo, ClapPlugin, ClapPluginParams,
    CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_STEPPED,
};
use std::borrow::Cow;
use std::ffi::{c_char, CStr};

/// One parameter as `params.get_info` reports it. `name`/`module` are
/// `Cow` so a table can be a plain `static` and a computed spec can
/// format its name per id.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamSpec {
    pub name: Cow<'static, str>,
    pub module: Cow<'static, str>,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// The full `CLAP_PARAM_IS_*` set.
    pub flags: u32,
}

impl ParamSpec {
    /// An automatable, continuous parameter with no module.
    pub const fn new(name: &'static str, min: f64, max: f64, default: f64) -> Self {
        Self {
            name: Cow::Borrowed(name),
            module: Cow::Borrowed(""),
            min,
            max,
            default,
            flags: CLAP_PARAM_IS_AUTOMATABLE,
        }
    }

    /// Like [`Self::new`], grouped under `module` (a const table can't
    /// use [`Self::with_module`]).
    pub const fn in_module(
        module: &'static str,
        name: &'static str,
        min: f64,
        max: f64,
        default: f64,
    ) -> Self {
        Self {
            name: Cow::Borrowed(name),
            module: Cow::Borrowed(module),
            min,
            max,
            default,
            flags: CLAP_PARAM_IS_AUTOMATABLE,
        }
    }

    /// Adds `CLAP_PARAM_IS_STEPPED`.
    pub const fn stepped(mut self) -> Self {
        self.flags |= CLAP_PARAM_IS_STEPPED;
        self
    }

    /// Replaces the whole flag set.
    pub const fn with_flags(mut self, flags: u32) -> Self {
        self.flags = flags;
        self
    }

    pub fn with_name(mut self, name: impl Into<Cow<'static, str>>) -> Self {
        self.name = name.into();
        self
    }

    pub fn with_module(mut self, module: impl Into<Cow<'static, str>>) -> Self {
        self.module = module.into();
        self
    }

    pub fn is_stepped(&self) -> bool {
        self.flags & CLAP_PARAM_IS_STEPPED != 0
    }
}

/// What a plugin's shared state implements for [`Instance::params_ext`]
/// (and the f64 state format). `spec` and the text conversions run on
/// the main thread and may allocate; `value`/`set_value` may run on any
/// thread alongside `process`.
pub trait PluginParams {
    /// How many parameters there are (indices `0..COUNT`).
    const COUNT: u32;

    /// The id of the parameter at `index` (`params.get_info` order, and
    /// the f64 state's order). By default ids are the dense indices.
    fn id_at(index: u32) -> Option<u32> {
        (index < Self::COUNT).then_some(index)
    }

    /// The description of the parameter with this id; `None` for an
    /// unknown id.
    fn spec(id: u32) -> Option<ParamSpec>;

    /// The current value; `None` for an unknown id.
    fn value(&self, id: u32) -> Option<f64>;

    /// Stores a new value; an unknown id is ignored.
    fn set_value(&self, id: u32, value: f64);

    /// Display text for `value`; `None` for an unknown id.
    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Self::spec(id).map(|_| format!("{value:.2}"))
    }

    /// Parses text back to a value; by default the leading number,
    /// ignoring any unit suffix.
    fn text_to_value(_id: u32, text: &str) -> Option<f64> {
        parse_leading_number(text)
    }

    /// Runs after `params.flush` or a complete f64 state load has written
    /// values through `set_value`, for a plugin whose `process` only
    /// re-derives on a flag (either thread, possibly during `process`).
    fn after_flush_or_load(&self) {}
}

/// The number at the start of `text` (digits, `.`, `-`, `+`), so
/// "-12.5 dB" reads as -12.5.
pub fn parse_leading_number(text: &str) -> Option<f64> {
    let end = text
        .find(|c: char| !(c.is_ascii_digit() || c == '.' || c == '-' || c == '+'))
        .unwrap_or(text.len());
    text[..end].parse().ok()
}

impl<S: PluginParams, A> Instance<S, A> {
    /// A complete `clap.params` for this instance type, for a plugin's
    /// `static PARAMS_EXT`.
    pub const fn params_ext() -> ClapPluginParams {
        ClapPluginParams {
            count: Self::params_count,
            get_info: Self::params_get_info,
            get_value: Self::params_get_value,
            value_to_text: Self::params_value_to_text,
            text_to_value: Self::params_text_to_value,
            flush: Self::params_flush,
        }
    }

    unsafe extern "C" fn params_count(_plugin: *const ClapPlugin) -> u32 {
        ffi_guard(0, || S::COUNT)
    }

    unsafe extern "C" fn params_get_info(
        _plugin: *const ClapPlugin,
        index: u32,
        info: *mut ClapParamInfo,
    ) -> bool {
        ffi_guard(false, || {
            let Some(id) = S::id_at(index) else {
                return false;
            };
            let Some(spec) = S::spec(id) else {
                return false;
            };
            if info.is_null() {
                return false;
            }
            // SAFETY: non-null, and the host owns it for this call.
            let info = &mut *info;
            info.id = id;
            info.cookie = std::ptr::null_mut();
            write_c_string(&mut info.name, &spec.name);
            write_c_string(&mut info.module, &spec.module);
            info.flags = spec.flags;
            info.min_value = spec.min;
            info.max_value = spec.max;
            info.default_value = spec.default;
            true
        })
    }

    unsafe extern "C" fn params_get_value(
        plugin: *const ClapPlugin,
        param_id: u32,
        out_value: *mut f64,
    ) -> bool {
        ffi_guard(false, || match Self::shared_of(plugin).value(param_id) {
            Some(v) if !out_value.is_null() => {
                *out_value = v;
                true
            }
            _ => false,
        })
    }

    unsafe extern "C" fn params_value_to_text(
        _plugin: *const ClapPlugin,
        param_id: u32,
        value: f64,
        out_buf: *mut c_char,
        out_size: u32,
    ) -> bool {
        ffi_guard(false, || {
            let Some(text) = S::value_to_text(param_id, value) else {
                return false;
            };
            if out_buf.is_null() {
                return false;
            }
            // SAFETY: the host passes a buffer of `out_size` chars.
            let dst = std::slice::from_raw_parts_mut(out_buf, out_size as usize);
            write_c_string(dst, &text);
            true
        })
    }

    unsafe extern "C" fn params_text_to_value(
        _plugin: *const ClapPlugin,
        param_id: u32,
        text: *const c_char,
        out_value: *mut f64,
    ) -> bool {
        ffi_guard(false, || {
            if text.is_null() || out_value.is_null() {
                return false;
            }
            let Ok(text) = CStr::from_ptr(text).to_str() else {
                return false;
            };
            match S::text_to_value(param_id, text) {
                Some(v) => {
                    *out_value = v;
                    true
                }
                None => false,
            }
        })
    }

    /// Either thread; only `set_value` (the plugin's `process` picks the
    /// new values up itself). A NaN or infinite value is dropped; the
    /// plugins clamp finite ones where they read them. No range clamp
    /// here: `spec` may allocate, and this may run on the audio thread.
    unsafe extern "C" fn params_flush(
        plugin: *const ClapPlugin,
        in_events: *const ClapInputEvents,
        _out_events: *const ClapOutputEvents,
    ) {
        ffi_guard((), || {
            let shared = Self::shared_of(plugin);
            for (_, param_id, value) in param_values(in_events) {
                shared.set_value(param_id, value);
            }
            shared.after_flush_or_load();
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::param_events::test_events::{event, list};
    use clap_abi::{ClapHost, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU64, Ordering};

    struct Value(AtomicU64);
    impl PluginParams for Value {
        const COUNT: u32 = 1;
        fn spec(id: u32) -> Option<ParamSpec> {
            (id == 0).then(|| ParamSpec::new("V", 0.0, 10.0, 0.0))
        }
        fn value(&self, _: u32) -> Option<f64> {
            Some(f64::from_bits(self.0.load(Ordering::Relaxed)))
        }
        fn set_value(&self, _: u32, value: f64) {
            self.0.store(value.to_bits(), Ordering::Relaxed);
        }
    }

    unsafe extern "C" fn activate(_: *const ClapPlugin, _: f64, _: u32, _: u32) -> bool {
        true
    }
    unsafe extern "C" fn process(_: *const ClapPlugin, _: *const clap_abi::ClapProcess) -> i32 {
        0
    }
    unsafe extern "C" fn try_push(
        _: *const ClapOutputEvents,
        _: *const clap_abi::ClapEventHeader,
    ) -> bool {
        true
    }
    unsafe extern "C" fn returns_nothing(_: *const ClapPlugin) {}
    unsafe extern "C" fn no_extension(_: *const ClapPlugin, _: *const c_char) -> *const c_void {
        std::ptr::null()
    }

    #[test]
    fn params_flush_ignores_an_event_from_another_space() {
        type Test = Instance<Value, ()>;
        let data = Test::new(std::ptr::null::<ClapHost>(), Value(AtomicU64::new(0)), ())
            .into_plugin_data();
        let plugin = ClapPlugin {
            desc: std::ptr::null(),
            plugin_data: data,
            init: crate::returns_true,
            destroy: Test::destroy,
            activate,
            deactivate: returns_nothing,
            start_processing: crate::returns_true,
            stop_processing: returns_nothing,
            reset: returns_nothing,
            process,
            get_extension: no_extension,
            on_main_thread: returns_nothing,
        };
        let events = vec![
            event(CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE, 0, 0, 2.0),
            event(9, CLAP_EVENT_PARAM_VALUE, 0, 0, 7.0),
        ];
        let in_events = list(&events);
        let out_events = ClapOutputEvents {
            ctx: std::ptr::null_mut(),
            try_push,
        };
        unsafe {
            (Test::params_ext().flush)(&plugin, &in_events, &out_events);
            assert_eq!(Test::shared_of(&plugin).value(0), Some(2.0));
            drop(Box::from_raw(data as *mut Test));
        }
    }

    #[test]
    fn parse_leading_number_reads_the_numeric_prefix() {
        assert_eq!(parse_leading_number("-12.5 dB"), Some(-12.5));
        assert_eq!(parse_leading_number("150.0 ms"), Some(150.0));
        assert_eq!(parse_leading_number("1:4.0"), Some(1.0));
        assert_eq!(parse_leading_number("20000"), Some(20000.0));
        assert_eq!(parse_leading_number("On"), None);
        assert_eq!(parse_leading_number(""), None);
    }

    #[test]
    fn spec_builders_set_flags() {
        const S: ParamSpec = ParamSpec::new("X", 0.0, 1.0, 0.5).stepped();
        assert_eq!(S.flags, CLAP_PARAM_IS_AUTOMATABLE | CLAP_PARAM_IS_STEPPED);
        assert!(S.is_stepped());
        let s = ParamSpec::new("Level", 0.0, 1.0, 0.0)
            .with_flags(0)
            .with_name(format!("Pad {} Level", 3))
            .with_module("Pad 3");
        assert_eq!(s.flags, 0);
        assert_eq!(s.name, "Pad 3 Level");
        assert_eq!(s.module, "Pad 3");

        const T: ParamSpec = ParamSpec::in_module("Time", "Sync", 0.0, 1.0, 1.0).stepped();
        assert_eq!((T.module.as_ref(), T.name.as_ref()), ("Time", "Sync"));
        assert!(T.is_stepped());
    }
}
