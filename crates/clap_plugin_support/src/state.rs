//! The params-only `clap.state` format most bundled effects use: a u32
//! magic, a u32 version, a u32 parameter count, then every parameter in id
//! order as an f64, all little-endian. A host that tracks params itself never needs it; it is
//! there for one that doesn't.

use crate::{stream_read_exact, stream_write_all, Instance, PluginParams};
use clap_abi::{ffi_guard, ClapIStream, ClapOStream, ClapPlugin, ClapPluginState};

/// The longest string [`read_str`] takes: far above any real path or label, far below a
/// corrupt length's gigabytes.
const MAX_STRING: u32 = 1 << 16;

/// Writes `value`, little-endian.
///
/// # Safety
/// `stream` must be a valid host output stream for the call.
pub unsafe fn write_u32(stream: *const ClapOStream, value: u32) -> bool {
    stream_write_all(stream, &value.to_le_bytes())
}

/// Writes `s` as a u32 length plus its bytes.
///
/// # Safety
/// As for [`write_u32`].
pub unsafe fn write_str(stream: *const ClapOStream, s: &str) -> bool {
    write_u32(stream, s.len() as u32) && stream_write_all(stream, s.as_bytes())
}

/// Reads what [`write_u32`] wrote.
///
/// # Safety
/// `stream` must be a valid host input stream for the call.
pub unsafe fn read_u32(stream: *const ClapIStream) -> Option<u32> {
    let mut b = [0u8; 4];
    stream_read_exact(stream, &mut b).then(|| u32::from_le_bytes(b))
}

/// Reads what [`write_str`] wrote; `None` when cut short, too long or not UTF-8.
///
/// # Safety
/// As for [`read_u32`].
pub unsafe fn read_str(stream: *const ClapIStream) -> Option<String> {
    let len = read_u32(stream)?;
    if len > MAX_STRING {
        return None;
    }
    let mut b = vec![0u8; len as usize];
    if !stream_read_exact(stream, &mut b) {
        return None;
    }
    String::from_utf8(b).ok()
}

/// Writes `params` in the format above.
///
/// # Safety
/// `stream` must be a valid host output stream for the call.
pub unsafe fn save_f64_params<P: PluginParams>(
    params: &P,
    magic: u32,
    version: u32,
    stream: *const ClapOStream,
) -> bool {
    if !stream_write_all(stream, &magic.to_le_bytes())
        || !stream_write_all(stream, &version.to_le_bytes())
        || !stream_write_all(stream, &P::COUNT.to_le_bytes())
    {
        return false;
    }
    for index in 0..P::COUNT {
        let value = P::id_at(index)
            .and_then(|id| params.value(id))
            .unwrap_or(0.0);
        if !stream_write_all(stream, &value.to_le_bytes()) {
            return false;
        }
    }
    true
}

/// Reads the format above into `params`, then calls
/// `after_flush_or_load`. Nothing is applied unless the whole blob reads:
/// a wrong magic or version, a count that is not `P::COUNT`, a blob cut
/// short or one with bytes left over returns `false` with `params`
/// untouched (a build with other parameters would load onto the wrong ones). Each value goes through [`apply_f64_values`].
///
/// # Safety
/// `stream` must be a valid host input stream for the call.
pub unsafe fn load_f64_params<P: PluginParams>(
    params: &P,
    magic: u32,
    version: u32,
    stream: *const ClapIStream,
) -> bool {
    let mut word = [0u8; 4];
    if !stream_read_exact(stream, &mut word) || u32::from_le_bytes(word) != magic {
        return false;
    }
    if !stream_read_exact(stream, &mut word) || u32::from_le_bytes(word) != version {
        return false;
    }
    if !stream_read_exact(stream, &mut word) || u32::from_le_bytes(word) != P::COUNT {
        return false;
    }
    let Some(values) = read_f64_values::<P>(stream) else {
        return false;
    };
    let mut extra = [0u8; 1];
    if stream_read_exact(stream, &mut extra) {
        return false;
    }
    apply_f64_values(params, &values);
    params.after_flush_or_load();
    true
}

/// Reads one f64 per parameter, in index order; `None` if the stream
/// ends first.
///
/// # Safety
/// `stream` must be a valid host input stream for the call.
pub unsafe fn read_f64_values<P: PluginParams>(stream: *const ClapIStream) -> Option<Vec<f64>> {
    (0..P::COUNT)
        .map(|_| {
            let mut buf = [0u8; 8];
            stream_read_exact(stream, &mut buf).then(|| f64::from_le_bytes(buf))
        })
        .collect()
}

/// Applies `values` (one per parameter, in index order) to `params`, each
/// clamped to its spec's range (a stepped one rounded: `apply_value`); a NaN or infinite one
/// (a corrupt state) sets the default instead.
pub fn apply_f64_values<P: PluginParams>(params: &P, values: &[f64]) {
    for (index, &value) in (0..P::COUNT).zip(values) {
        let Some(id) = P::id_at(index) else {
            continue;
        };
        let value = match P::spec(id) {
            Some(spec) if value.is_finite() => value.clamp(spec.min, spec.max),
            Some(spec) => spec.default,
            None if value.is_finite() => value,
            None => continue,
        };
        params.apply_value(id, value);
    }
}

impl<S: PluginParams, A> Instance<S, A> {
    /// A `clap.state` in the f64 format above, for a plugin's
    /// `static STATE_EXT`. Both callbacks touch only the shared state, so
    /// they are safe alongside `process`.
    pub const fn f64_state_ext<const MAGIC: u32, const VERSION: u32>() -> ClapPluginState {
        ClapPluginState {
            save: Self::f64_state_save::<MAGIC, VERSION>,
            load: Self::f64_state_load::<MAGIC, VERSION>,
        }
    }

    unsafe extern "C" fn f64_state_save<const MAGIC: u32, const VERSION: u32>(
        plugin: *const ClapPlugin,
        stream: *const ClapOStream,
    ) -> bool {
        ffi_guard(false, || {
            save_f64_params(Self::shared_of(plugin), MAGIC, VERSION, stream)
        })
    }

    unsafe extern "C" fn f64_state_load<const MAGIC: u32, const VERSION: u32>(
        plugin: *const ClapPlugin,
        stream: *const ClapIStream,
    ) -> bool {
        ffi_guard(false, || {
            load_f64_params(Self::shared_of(plugin), MAGIC, VERSION, stream)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::stream::test_streams::*;
    use crate::ParamSpec;
    use clap_abi::AtomicF32;

    const MAGIC: u32 = 0x5445_5354; // "TEST"
    const VERSION: u32 = 2;

    struct Params([AtomicF32; 3]);

    impl PluginParams for Params {
        const COUNT: u32 = 3;
        fn spec(id: u32) -> Option<ParamSpec> {
            (id < 3).then(|| ParamSpec::new("P", -10.0, 10.0, 0.0))
        }
        fn value(&self, id: u32) -> Option<f64> {
            self.0.get(id as usize).map(|p| p.get() as f64)
        }
        fn set_value(&self, id: u32, value: f64) {
            if let Some(p) = self.0.get(id as usize) {
                p.set(value as f32);
            }
        }
    }

    fn params(values: [f32; 3]) -> Params {
        Params(values.map(AtomicF32::new))
    }

    fn values(p: &Params) -> [f64; 3] {
        std::array::from_fn(|i| p.value(i as u32).unwrap())
    }

    fn save(p: &Params) -> Vec<u8> {
        let mut sink = Sink {
            bytes: Vec::new(),
            chunk: 5,
            fail_after: None,
        };
        let os = ostream(&mut sink);
        assert!(unsafe { save_f64_params(p, MAGIC, VERSION, &os) });
        sink.bytes
    }

    fn load(p: &Params, bytes: Vec<u8>) -> bool {
        let mut src = Source {
            bytes,
            pos: 0,
            chunk: 3,
        };
        let is = istream(&mut src);
        unsafe { load_f64_params(p, MAGIC, VERSION, &is) }
    }

    #[test]
    fn layout_is_magic_version_then_le_f64_per_param() {
        let bytes = save(&params([1.5, -2.0, 0.25]));
        let mut expected = Vec::new();
        expected.extend_from_slice(&MAGIC.to_le_bytes());
        expected.extend_from_slice(&VERSION.to_le_bytes());
        expected.extend_from_slice(&3u32.to_le_bytes());
        for v in [1.5f64, -2.0, 0.25] {
            expected.extend_from_slice(&v.to_le_bytes());
        }
        assert_eq!(bytes, expected);
    }

    #[test]
    fn round_trip_restores_every_value() {
        let bytes = save(&params([1.5, -2.0, 0.25]));
        let target = params([0.0; 3]);
        assert!(load(&target, bytes));
        assert_eq!(values(&target), [1.5, -2.0, 0.25]);
    }

    #[test]
    fn bad_magic_or_version_is_rejected_untouched() {
        let good = save(&params([1.0, 2.0, 3.0]));

        let mut bad_magic = good.clone();
        bad_magic[0] ^= 0xff;
        let target = params([0.0; 3]);
        assert!(!load(&target, bad_magic));
        assert_eq!(values(&target), [0.0; 3]);

        let mut bad_version = good;
        bad_version[4] ^= 0xff;
        assert!(!load(&target, bad_version));
        assert_eq!(values(&target), [0.0; 3]);
    }

    #[test]
    fn a_state_with_another_parameter_count_is_refused_and_changes_nothing() {
        let mut bytes = blob([4.0, 5.0, 6.0]);
        bytes[8..12].copy_from_slice(&4u32.to_le_bytes());
        bytes.extend_from_slice(&7.0f64.to_le_bytes());
        let target = params([1.0; 3]);
        assert!(!load(&target, bytes));
        assert_eq!(values(&target), [1.0; 3]);
    }

    #[test]
    fn a_state_cut_short_is_refused() {
        let mut bytes = blob([4.0, 5.0, 6.0]);
        bytes.truncate(bytes.len() - 8);
        let target = params([1.0; 3]);
        assert!(!load(&target, bytes));
        assert_eq!(values(&target), [1.0; 3]);
    }

    #[test]
    fn a_state_with_bytes_left_over_is_refused() {
        let mut bytes = blob([4.0, 5.0, 6.0]);
        bytes.push(0);
        let target = params([1.0; 3]);
        assert!(!load(&target, bytes));
        assert_eq!(values(&target), [1.0; 3]);
    }

    #[test]
    fn short_blob_fails() {
        let mut bytes = save(&params([1.0, 2.0, 3.0]));
        bytes.truncate(bytes.len() - 1);
        assert!(!load(&params([0.0; 3]), bytes));
        assert!(!load(&params([0.0; 3]), vec![0x54, 0x53]));
        assert!(!load(&params([0.0; 3]), Vec::new()));
    }

    fn blob(values: [f64; 3]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.extend_from_slice(&MAGIC.to_le_bytes());
        bytes.extend_from_slice(&VERSION.to_le_bytes());
        bytes.extend_from_slice(&3u32.to_le_bytes());
        for v in values {
            bytes.extend_from_slice(&v.to_le_bytes());
        }
        bytes
    }

    #[test]
    fn non_finite_values_load_as_the_default_and_the_rest_clamp() {
        let target = params([1.0; 3]);
        assert!(load(&target, blob([f64::NAN, 25.0, f64::NEG_INFINITY])));
        assert_eq!(values(&target), [0.0, 10.0, 0.0]);
    }

    #[test]
    fn a_short_blob_applies_nothing() {
        let mut bytes = blob([4.0, 5.0, 6.0]);
        bytes.truncate(bytes.len() - 1);
        let target = params([1.0; 3]);
        assert!(!load(&target, bytes));
        assert_eq!(values(&target), [1.0; 3]);
    }

    /// Ids 10, 20, 30 at indices 0..3, counting hook calls.
    struct Sparse(Params, std::sync::atomic::AtomicU32);

    impl PluginParams for Sparse {
        const COUNT: u32 = 3;
        fn id_at(index: u32) -> Option<u32> {
            (index < 3).then_some((index + 1) * 10)
        }
        fn spec(id: u32) -> Option<ParamSpec> {
            Params::spec(id / 10 - 1)
        }
        fn value(&self, id: u32) -> Option<f64> {
            self.0.value(id / 10 - 1)
        }
        fn set_value(&self, id: u32, value: f64) {
            self.0.set_value(id / 10 - 1, value)
        }
        fn after_flush_or_load(&self) {
            self.1.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        }
    }

    #[test]
    fn sparse_ids_keep_index_order_and_a_full_load_runs_the_hook() {
        let hooks = || std::sync::atomic::AtomicU32::new(0);
        let source = Sparse(params([1.0, 2.0, 3.0]), hooks());
        let mut sink = Sink {
            bytes: Vec::new(),
            chunk: 64,
            fail_after: None,
        };
        let os = ostream(&mut sink);
        assert!(unsafe { save_f64_params(&source, MAGIC, VERSION, &os) });
        assert_eq!(sink.bytes, save(&params([1.0, 2.0, 3.0])));

        let target = Sparse(params([0.0; 3]), hooks());
        let load_into = |bytes: Vec<u8>| {
            let mut src = Source {
                bytes,
                pos: 0,
                chunk: 64,
            };
            let is = istream(&mut src);
            unsafe { load_f64_params(&target, MAGIC, VERSION, &is) }
        };
        let mut short = sink.bytes.clone();
        short.pop();
        assert!(!load_into(short));
        assert_eq!(target.1.load(std::sync::atomic::Ordering::Relaxed), 0);
        assert!(load_into(sink.bytes));
        assert_eq!(values(&target.0), [1.0, 2.0, 3.0]);
        assert_eq!(target.1.load(std::sync::atomic::Ordering::Relaxed), 1);
    }

    #[test]
    fn a_failing_stream_fails_the_save() {
        let mut sink = Sink {
            bytes: Vec::new(),
            chunk: 64,
            fail_after: Some(12),
        };
        let os = ostream(&mut sink);
        assert!(!unsafe { save_f64_params(&params([1.0; 3]), MAGIC, VERSION, &os) });
    }
}
