//! `get_extension` as a table: one list of the ids a plugin answers and
//! the static each answers with, instead of an if/else chain.

use clap_abi::ffi_guard;
use std::ffi::{c_char, c_void, CStr};

/// A plugin's extension static as the pointer `get_extension` returns.
pub fn ext<T>(extension: &'static T) -> *const c_void {
    extension as *const T as *const c_void
}

/// The pointer listed for the NUL-terminated `id` (the `CLAP_EXT_*`
/// constants), or null for an id the plugin does not answer or a null `id`.
///
/// # Safety
/// `id` is null or a NUL-terminated string, as the host passes it.
pub unsafe fn ext_lookup(id: *const c_char, table: &[(&[u8], *const c_void)]) -> *const c_void {
    ffi_guard(std::ptr::null(), || {
        if id.is_null() {
            return std::ptr::null();
        }
        let id = CStr::from_ptr(id).to_bytes_with_nul();
        table
            .iter()
            .find(|(listed, _)| *listed == id)
            .map_or(std::ptr::null(), |(_, pointer)| *pointer)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    static FIRST: u32 = 1;
    static SECOND: u64 = 2;

    #[test]
    fn ext_lookup_finds_listed_ids_and_returns_null_for_others() {
        let table: [(&[u8], *const c_void); 2] =
            [(b"clap.a\0", ext(&FIRST)), (b"clap.b\0", ext(&SECOND))];
        unsafe {
            assert_eq!(ext_lookup(c"clap.a".as_ptr(), &table), ext(&FIRST));
            assert_eq!(ext_lookup(c"clap.b".as_ptr(), &table), ext(&SECOND));
            assert!(ext_lookup(c"clap".as_ptr(), &table).is_null());
            assert!(ext_lookup(c"clap.c".as_ptr(), &table).is_null());
            assert!(ext_lookup(std::ptr::null(), &table).is_null());
        }
    }
}
