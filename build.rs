//! Compiles the Ableton Link shim (`src/link_sync/shim.cpp`) over the vendored headers in
//! `third_party/ableton_link/`. Inert off Linux: the Windows check has no MinGW `g++`, and the
//! Rust side compiles a stub there. On a Mac it instead builds the bundled plugins.

use std::path::{Path, PathBuf};

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/link_sync/shim.cpp");
    println!("cargo:rerun-if-changed=third_party/ableton_link");
    // MACOS: no `.clap` is committed for a Mac, so its build makes them.
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("macos") {
        build_bundled_plugins();
    }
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

// MACOS: everything below runs only when building for a Mac.
// MACOS-CHECK: `cargo build` on a fresh clone must end without a "failed to build" warning or a
// wait on a cargo lock, with each plugin's `.clap` in `plugins/<crate>/aarch64-apple-darwin/`.
/// Builds every `plugins/<crate>` that has a committed Linux `.clap`, under the same file name.
fn build_bundled_plugins() {
    if std::env::var("CARGO_CFG_TARGET_ARCH").as_deref() == Ok("x86_64") {
        println!("cargo:warning=Bundled plugins not built: the app only looks for them in the Apple Silicon folder (aarch64-apple-darwin).");
        return;
    }
    let watch = |dir: &Path| {
        for part in ["src", "Cargo.toml"] {
            println!("cargo:rerun-if-changed={}", dir.join(part).display());
        }
    };
    entries("crates").iter().for_each(|dir| watch(dir));
    for dir in entries("plugins") {
        watch(&dir);
        let mut linux = entries(dir.join("x86_64-unknown-linux-gnu")).into_iter();
        let Some(clap) = linux.find(|path| path.extension() == Some("clap".as_ref())) else {
            continue;
        };
        let name = dir.file_name().unwrap_or_default().to_string_lossy();
        match build_plugin(&dir, &name, &clap) {
            Ok(true) => println!("cargo:warning=Built the bundled plugin {name}."),
            Ok(false) => {}
            Err(error) => println!("cargo:warning=Bundled plugin {name} failed to build: {error}"),
        }
    }
}

/// The paths in `dir`, none when it cannot be read.
fn entries(dir: impl AsRef<Path>) -> Vec<PathBuf> {
    let found = std::fs::read_dir(dir).into_iter().flatten().flatten();
    found.map(|entry| entry.path()).collect()
}

/// Builds the plugin in `dir` and puts its dylib in place; `false` when the copy was current.
// MACOS-CHECK: the app must list each plugin and load its single-file `.clap` from
// `aarch64-apple-darwin/`, and the Piano and Winds must find their `sounds/` one level above it.
fn build_plugin(dir: &Path, name: &str, clap: &Path) -> Result<bool, String> {
    let io = |error: std::io::Error| error.to_string();
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut build = std::process::Command::new(cargo);
    build
        .current_dir(dir)
        .args(["build", "--release", "--target-dir", "target"]);
    // What cargo set for this build script must not reach the nested build.
    let outer = "CARGO_TARGET_DIR CARGO_ENCODED_RUSTFLAGS RUSTFLAGS CARGO_MAKEFLAGS \
        CARGO_PRIMARY_PACKAGE TARGET HOST PROFILE OPT_LEVEL DEBUG NUM_JOBS OUT_DIR";
    for (key, _) in std::env::vars_os() {
        let name = key.to_string_lossy();
        if name.starts_with("CARGO_CFG_")
            || name.starts_with("CARGO_FEATURE_")
            || outer.split_whitespace().any(|outer| outer == name)
        {
            build.env_remove(&key);
        }
    }
    let output = build.output().map_err(io)?;
    if !output.status.success() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let first = stderr.lines().find(|line| line.starts_with("error"));
        return Err(first.map_or_else(|| output.status.to_string(), str::to_owned));
    }
    let dylib = dir.join(format!("target/release/lib{name}.dylib"));
    let folder = dir.join("aarch64-apple-darwin");
    let copy = folder.join(clap.file_name().unwrap_or_default());
    let modified = |path: &Path| std::fs::metadata(path).and_then(|meta| meta.modified());
    let built = modified(&dylib).map_err(io)?;
    // Not `>`: a copy on a Mac keeps the source's time.
    if modified(&copy).is_ok_and(|copied| copied >= built) {
        return Ok(false);
    }
    // Renamed over, never copied onto: a running app has the old one mapped.
    let beside = copy.with_extension("clap.tmp");
    std::fs::create_dir_all(&folder).map_err(io)?;
    std::fs::copy(&dylib, &beside).map_err(io)?;
    std::fs::rename(&beside, &copy).map_err(io)?;
    Ok(true)
}
