//! Compiles the Ableton Link shim (`src/link_sync/shim.cpp`) over the vendored headers in
//! `third_party/ableton_link/`. Inert off Linux: the Windows check has no MinGW `g++`, and the
//! Rust side compiles a stub there.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/link_sync/shim.cpp");
    println!("cargo:rerun-if-changed=third_party/ableton_link");
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("linux") {
        return;
    }
    // WINDOWS: needs LINK_PLATFORM_WINDOWS=1, INCL_EXTRA_HTON_FUNCTIONS=1, _WIN32_WINNT=0x0601.
    let mut build = cc::Build::new();
    build
        .cpp(true)
        .std("c++17")
        .include("third_party/ableton_link/include")
        .include("third_party/ableton_link/asio/include")
        .define("LINK_PLATFORM_UNIX", "1")
        .define("LINK_PLATFORM_LINUX", "1")
        .file("src/link_sync/shim.cpp")
        .warnings(false);
    if let Err(error) = build.try_compile("slim_link_shim") {
        if error.to_string().contains("not found") || error.to_string().contains("No such file") {
            panic!("Building Slimphonic needs a C++17 compiler (g++ 10 or clang 13 or newer): install g++.");
        }
        panic!("{error}");
    }
    println!("cargo:rustc-link-lib=pthread");
}
