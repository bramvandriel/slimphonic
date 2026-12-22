//! Windows test builds only: every test thread gets Linux's main-thread stack, 8 MiB. A debug
//! build made by MSVC gives each call a larger frame than the same build on Linux, and tests
//! that drive a whole `SlimphonicApp` (a freeze, then a recorded take) overflowed libtest's
//! 2 MiB threads. `RUST_MIN_STACK` sizes those threads; it is set before `main` (a `.CRT$XCU`
//! entry, Windows' `.init_array`), single-threaded, unless the caller set it already.

extern "C" fn raise_test_thread_stack() {
    if std::env::var_os("RUST_MIN_STACK").is_none() {
        std::env::set_var("RUST_MIN_STACK", (8 << 20).to_string());
    }
}

#[used]
#[link_section = ".CRT$XCU"]
static RAISE_TEST_THREAD_STACK: extern "C" fn() = raise_test_thread_stack;
