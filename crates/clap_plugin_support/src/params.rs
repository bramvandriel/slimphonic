//! `clap.params` from one parameter description per id plus the plugin's
//! own value storage.

use crate::{param_values, write_c_string, Instance};
use clap_abi::{
    ffi_guard, ClapInputEvents, ClapOutputEvents, ClapParamInfo, ClapPlugin, ClapPluginParams,
    CLAP_PARAM_IS_AUTOMATABLE, CLAP_PARAM_IS_STEPPED,
};
use std::borrow::Cow;
use std::ffi::{c_char, CStr};

/// One parameter as `params.get_info` reports it. Everything in it is static, so building one
/// never allocates (`apply_value` reads it on the audio thread); a name formatted per id
/// (a pad's, a band's) comes from [`PluginParams::names`] instead.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamSpec {
    pub name: &'static str,
    pub module: &'static str,
    pub min: f64,
    pub max: f64,
    pub default: f64,
    /// The full `CLAP_PARAM_IS_*` set.
    pub flags: u32,
    /// The words of a choice or switch, one per integer value from 0; empty for a number.
    labels: &'static [&'static str],
}

impl ParamSpec {
    /// An automatable, continuous parameter with no module.
    pub const fn new(name: &'static str, min: f64, max: f64, default: f64) -> Self {
        Self {
            name,
            module: "",
            min,
            max,
            default,
            flags: CLAP_PARAM_IS_AUTOMATABLE,
            labels: &[],
        }
    }

    /// A stepped parameter whose values `0..labels.len()` are the `labels`: the host shows and
    /// parses the words, and the value is stored rounded.
    pub const fn choice(
        name: &'static str,
        labels: &'static [&'static str],
        default_index: usize,
    ) -> Self {
        let mut spec = Self::new(name, 0.0, (labels.len() - 1) as f64, default_index as f64);
        spec.labels = labels;
        spec.stepped()
    }

    /// [`Self::choice`], grouped under `module`.
    pub const fn choice_in(
        module: &'static str,
        name: &'static str,
        labels: &'static [&'static str],
        default_index: usize,
    ) -> Self {
        Self::choice(name, labels, default_index).with_module(module)
    }

    /// A choice of `Off` and `On`.
    pub const fn switch(name: &'static str, default_on: bool) -> Self {
        Self::choice(name, &["Off", "On"], default_on as usize)
    }

    /// [`Self::switch`], grouped under `module`.
    pub const fn switch_in(module: &'static str, name: &'static str, default_on: bool) -> Self {
        Self::switch(name, default_on).with_module(module)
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
            name,
            module,
            min,
            max,
            default,
            flags: CLAP_PARAM_IS_AUTOMATABLE,
            labels: &[],
        }
    }

    /// Adds `CLAP_PARAM_IS_STEPPED`.
    pub const fn stepped(mut self) -> Self {
        self.flags |= CLAP_PARAM_IS_STEPPED;
        self
    }

    /// Replaces the whole flag set (a choice stays stepped).
    pub const fn with_flags(mut self, flags: u32) -> Self {
        assert!(
            self.labels.is_empty() || flags & CLAP_PARAM_IS_STEPPED != 0,
            "a labelled parameter is stepped"
        );
        self.flags = flags;
        self
    }

    /// Groups the parameter under `module`.
    pub const fn with_module(mut self, module: &'static str) -> Self {
        self.module = module;
        self
    }

    /// The words of a choice or switch, indexed from 0; empty for a number.
    pub const fn labels(&self) -> &'static [&'static str] {
        self.labels
    }

    pub fn is_stepped(&self) -> bool {
        self.flags & CLAP_PARAM_IS_STEPPED != 0
    }

    /// The text a host shows for `value`: a choice's word, a stepped number as an integer,
    /// anything else with two decimals.
    pub fn text(&self, value: f64) -> String {
        if let Some(last) = self.labels.len().checked_sub(1) {
            let index = value.round().clamp(0.0, last as f64) as usize;
            self.labels[index].to_string()
        } else if self.is_stepped() {
            format!("{value:.0}")
        } else {
            format!("{value:.2}")
        }
    }

    /// The value `text` names: a choice's word (any case, never its index), otherwise the
    /// number at the start of the text (a stepped one's integer). `None` for text it cannot
    /// read.
    pub fn value_of(&self, text: &str) -> Option<f64> {
        let text = text.trim();
        if self.labels.is_empty() {
            return parse_leading_number(text);
        }
        self.labels
            .iter()
            .position(|l| l.eq_ignore_ascii_case(text))
            .map(|i| i as f64)
    }
}

/// What `params.get_info` reports for one parameter of one instance, beyond its range.
#[derive(Clone, Debug, PartialEq)]
pub struct ParamInfo {
    pub name: Cow<'static, str>,
    pub module: Cow<'static, str>,
    /// The full `CLAP_PARAM_IS_*` set.
    pub flags: u32,
    pub default: f64,
}

/// What a plugin's shared state implements for [`Instance::params_ext`]
/// (and the f64 state format). The text conversions, `names` and `info` run on the main thread
/// and may allocate; `spec`, `value` and `set_value` may run on any thread alongside `process`.
pub trait PluginParams {
    /// How many parameters there are (indices `0..COUNT`).
    const COUNT: u32;

    /// The id of the parameter at `index` (`params.get_info` order, and
    /// the f64 state's order). By default ids are the dense indices.
    fn id_at(index: u32) -> Option<u32> {
        (index < Self::COUNT).then_some(index)
    }

    /// The description of the parameter with this id; `None` for an unknown id. Never
    /// allocates: `apply_value` calls it on the audio thread.
    fn spec(id: u32) -> Option<ParamSpec>;

    /// The current value; `None` for an unknown id.
    fn value(&self, id: u32) -> Option<f64>;

    /// Stores a value as given; an unknown id is ignored. Every path that takes a value from
    /// outside goes through [`Self::apply_value`] instead.
    fn set_value(&self, id: u32, value: f64);

    /// The `(name, module)` `params.get_info` reports, main thread only. By default the
    /// spec's own; a plugin that formats them per id (a pad's, a band's) overrides it.
    fn names(id: u32) -> Option<(Cow<'static, str>, Cow<'static, str>)> {
        let spec = Self::spec(id)?;
        Some((spec.name.into(), spec.module.into()))
    }

    /// Name, flags and default as this instance has them now, main thread only. By default
    /// what [`Self::names`] and [`Self::spec`] give; a plugin whose parameters come from a
    /// loaded file overrides it.
    fn info(&self, id: u32) -> Option<ParamInfo> {
        let spec = Self::spec(id)?;
        let (name, module) = Self::names(id)?;
        Some(ParamInfo {
            name,
            module,
            flags: spec.flags,
            default: spec.default,
        })
    }

    /// The one write a value from outside takes (`params.flush`, a block's param events, a
    /// state load): clamped to its range, a stepped parameter rounded to its nearest step
    /// first, once per event, so `value` is always one a plugin can index or compute with
    /// whatever the host or an automation lane sent.
    fn apply_value(&self, id: u32, value: f64) {
        let value = match Self::spec(id) {
            Some(spec) if spec.is_stepped() => value.round().clamp(spec.min, spec.max),
            Some(spec) => value.clamp(spec.min, spec.max),
            None => value,
        };
        self.set_value(id, value);
    }

    /// Display text for `value`; `None` for an unknown id. By default the spec's own: a
    /// choice's word, a stepped number as an integer.
    fn value_to_text(id: u32, value: f64) -> Option<String> {
        Self::spec(id).map(|s| s.text(value))
    }

    /// Parses text back to a value, `None` when it cannot (never a wrong number). By default
    /// the spec's: a choice's word, otherwise the leading number, ignoring any unit suffix.
    fn text_to_value(id: u32, text: &str) -> Option<f64> {
        Self::spec(id)?.value_of(text)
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

/// The shared test every plugin's `every_parameter_text_round_trips` calls: at the lowest,
/// highest and default value and three between, a parameter's text reads back to a value that
/// (clamped to the range) shows the same text again (a stepped one: the very value), so a typed "1/8" or
/// "50%" cannot read as another number, and no value shows no text. A labelled parameter must be stepped.
pub fn assert_param_text_round_trips<P: PluginParams>() {
    for index in 0..P::COUNT {
        let id = P::id_at(index).expect("id_at covers every index below COUNT");
        let spec = P::spec(id).unwrap_or_else(|| panic!("no spec for id {id}"));
        let at = |t: f64| spec.min + (spec.max - spec.min) * t;
        assert!(
            spec.labels().is_empty() || spec.is_stepped(),
            "{} (id {id}): a labelled parameter is stepped",
            spec.name
        );
        for raw in [
            spec.min,
            spec.max,
            spec.default,
            at(0.25),
            at(0.5),
            at(0.75),
        ] {
            let value = if spec.is_stepped() { raw.round() } else { raw };
            let what = format!("{} (id {id}) at {value}", spec.name);

            let text = P::value_to_text(id, value).unwrap_or_else(|| panic!("{what}: no text"));
            let back = P::text_to_value(id, &text)
                .unwrap_or_else(|| panic!("{what}: its own text {text:?} is refused"));
            if spec.is_stepped() {
                assert_eq!(back, value, "{what}: text {text:?} reads as another step");
            }
            // What a host stores is `back` clamped to the range: it must show the same text.
            let stored = back.clamp(spec.min, spec.max);
            assert_eq!(
                P::value_to_text(id, stored).as_deref(),
                Some(text.as_str()),
                "{what}: text {text:?} reads as {back}, which shows differently"
            );
        }
    }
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
        plugin: *const ClapPlugin,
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
            let Some(of_instance) = Self::shared_of(plugin).info(id) else {
                return false;
            };
            write_c_string(&mut info.name, &of_instance.name);
            write_c_string(&mut info.module, &of_instance.module);
            info.flags = of_instance.flags;
            info.min_value = spec.min;
            info.max_value = spec.max;
            info.default_value = of_instance.default;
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

    /// Either thread; only `apply_value` (the plugin's `process` picks the
    /// new values up itself). A NaN or infinite value is
    /// dropped; the plugins clamp a continuous one where they read it.
    unsafe extern "C" fn params_flush(
        plugin: *const ClapPlugin,
        in_events: *const ClapInputEvents,
        _out_events: *const ClapOutputEvents,
    ) {
        ffi_guard((), || {
            let shared = Self::shared_of(plugin);
            for (_, param_id, value) in param_values(in_events) {
                shared.apply_value(param_id, value);
            }
            shared.after_flush_or_load();
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::apply_f64_values;
    use crate::param_events::test_events::{event, list};
    use clap_abi::{ClapHost, CLAP_CORE_EVENT_SPACE_ID, CLAP_EVENT_PARAM_VALUE};
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[global_allocator]
    static ALLOCATOR: alloc_counter::CountingAllocator = alloc_counter::CountingAllocator;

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
            .with_module("Pad 3");
        assert_eq!(s.flags, 0);
        assert_eq!((s.name, s.module), ("Level", "Pad 3"));

        const T: ParamSpec = ParamSpec::in_module("Time", "Sync", 0.0, 1.0, 1.0).stepped();
        assert_eq!((T.module, T.name), ("Time", "Sync"));
        assert!(T.is_stepped());
    }

    /// A choice, a switch, a plain stepped value and a number, stored as given.
    struct Mixed([AtomicU64; 4]);
    const SHAPES: [&str; 3] = ["Sine", "Saw", "Square"];
    impl PluginParams for Mixed {
        const COUNT: u32 = 4;
        fn spec(id: u32) -> Option<ParamSpec> {
            Some(match id {
                0 => ParamSpec::choice("Shape", &SHAPES, 1),
                1 => ParamSpec::switch("Sync", true),
                2 => ParamSpec::new("Voices", 1.0, 8.0, 4.0).stepped(),
                3 => ParamSpec::new("Level", -1.0, 1.0, 0.0),
                _ => return None,
            })
        }
        fn value(&self, id: u32) -> Option<f64> {
            self.0
                .get(id as usize)
                .map(|v| f64::from_bits(v.load(Ordering::Relaxed)))
        }
        fn set_value(&self, id: u32, value: f64) {
            if let Some(v) = self.0.get(id as usize) {
                v.store(value.to_bits(), Ordering::Relaxed);
            }
        }
    }

    fn mixed() -> Mixed {
        Mixed(std::array::from_fn(|_| AtomicU64::new(0)))
    }

    #[test]
    fn a_choice_shows_and_parses_its_labels() {
        assert_eq!(Mixed::value_to_text(0, 2.0).as_deref(), Some("Square"));
        assert_eq!(Mixed::value_to_text(0, 1.6).as_deref(), Some("Square"));
        assert_eq!(Mixed::value_to_text(0, 9.0).as_deref(), Some("Square"));
        assert_eq!(Mixed::text_to_value(0, " saw "), Some(1.0));
        assert_eq!(Mixed::text_to_value(0, "SQUARE"), Some(2.0));
        assert_eq!(
            Mixed::spec(0).map(|s| (s.min, s.max, s.default)),
            Some((0.0, 2.0, 1.0))
        );
        assert!(Mixed::spec(0).unwrap().is_stepped());
    }

    #[test]
    fn a_switch_shows_off_and_on() {
        assert_eq!(Mixed::value_to_text(1, 0.0).as_deref(), Some("Off"));
        assert_eq!(Mixed::value_to_text(1, 1.0).as_deref(), Some("On"));
        assert_eq!(Mixed::text_to_value(1, "on"), Some(1.0));
        assert_eq!(Mixed::text_to_value(1, "Off"), Some(0.0));
        assert_eq!(Mixed::spec(1).map(|s| s.default), Some(1.0));
    }

    #[test]
    fn a_stepped_value_is_stored_rounded_and_clamped() {
        let p = mixed();
        for (sent, stored) in [(3.6, 4.0), (-1.0, 1.0), (99.0, 8.0), (2.4, 2.0)] {
            // The write a block's events, a flush and a state load all take.
            p.apply_value(2, sent);
            assert_eq!(p.value(2), Some(stored), "apply_value({sent})");
        }
        p.apply_value(3, 5.5);
        assert_eq!(p.value(3), Some(1.0), "a number is held in its range");

        // A state load clamps, then writes through the same path.
        apply_f64_values(&p, &[2.7, 0.0, 3.6, 0.25]);
        assert_eq!((p.value(0), p.value(2)), (Some(2.0), Some(4.0)));
        apply_f64_values(&p, &[-3.0, 0.0, 99.0, 0.25]);
        assert_eq!((p.value(0), p.value(2)), (Some(0.0), Some(8.0)));
    }

    /// Flushes one event at `id` into a fresh `Mixed` plugin; returns its stored value and
    /// how many allocations the flush made.
    fn flush_into_mixed(id: u32, value: f64) -> (Option<f64>, usize) {
        type Test = Instance<Mixed, ()>;
        let data = Test::new(std::ptr::null::<ClapHost>(), mixed(), ()).into_plugin_data();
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
        let events = vec![event(
            CLAP_CORE_EVENT_SPACE_ID,
            CLAP_EVENT_PARAM_VALUE,
            0,
            id,
            value,
        )];
        let in_events = list(&events);
        let out_events = ClapOutputEvents {
            ctx: std::ptr::null_mut(),
            try_push,
        };
        unsafe {
            let before = alloc_counter::thread_alloc_count();
            (Test::params_ext().flush)(&plugin, &in_events, &out_events);
            let allocations = alloc_counter::thread_alloc_count() - before;
            let stored = Test::shared_of(&plugin).value(id);
            drop(Box::from_raw(data as *mut Test));
            (stored, allocations)
        }
    }

    #[test]
    fn params_flush_stores_a_stepped_value_rounded() {
        assert_eq!(flush_into_mixed(2, 3.6).0, Some(4.0));
        assert_eq!(flush_into_mixed(0, 1.4).0, Some(1.0));
    }

    #[test]
    fn a_flush_on_an_inactive_plugin_allocates_nothing() {
        // A choice, which `apply_value` reads the spec of to round.
        assert_eq!(flush_into_mixed(0, 1.4).1, 0);
        assert_eq!(flush_into_mixed(3, 0.5).1, 0);
    }

    #[test]
    fn an_unknown_text_is_refused_not_misread() {
        assert_eq!(Mixed::text_to_value(0, "Triangle"), None);
        assert_eq!(Mixed::text_to_value(0, "3"), None);
        assert_eq!(Mixed::text_to_value(0, "1/8"), None);
        assert_eq!(Mixed::text_to_value(1, ""), None);
        assert_eq!(Mixed::text_to_value(3, "loud"), None);
        assert_eq!(Mixed::text_to_value(9, "1"), None);
    }

    #[test]
    fn a_bare_number_typed_into_a_choice_is_refused() {
        for text in ["0", "1", "2", "3", "1.0", "-1"] {
            assert_eq!(Mixed::text_to_value(0, text), None, "{text:?} on a choice");
            assert_eq!(Mixed::text_to_value(1, text), None, "{text:?} on a switch");
        }
    }

    #[test]
    fn a_label_typed_in_any_case_is_accepted() {
        assert_eq!(Mixed::text_to_value(0, "sQuArE"), Some(2.0));
        assert_eq!(Mixed::text_to_value(0, "  SINE"), Some(0.0));
        assert_eq!(Mixed::text_to_value(1, "oN"), Some(1.0));
    }

    #[test]
    #[should_panic(expected = "a labelled parameter is stepped")]
    fn a_choice_cannot_lose_its_stepped_flag() {
        let _ = ParamSpec::switch("Sync", false).with_flags(CLAP_PARAM_IS_AUTOMATABLE);
    }

    #[test]
    fn a_plain_stepped_parameter_still_reads_an_integer() {
        assert_eq!(Mixed::value_to_text(2, 5.0).as_deref(), Some("5"));
        assert_eq!(Mixed::text_to_value(2, "5"), Some(5.0));
        assert_eq!(Mixed::text_to_value(2, "5 voices"), Some(5.0));
        assert_eq!(Mixed::value_to_text(3, 0.5).as_deref(), Some("0.50"));
    }
}
