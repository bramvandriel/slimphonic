//! Ildaeil's named exception to the CLAP init path (`library::init_path`): the rule on
//! made-up layouts, and a live check that the real Ildaeil then uses the Carla tools in its
//! own bundle.

use super::library::init_path;
use super::*;
use std::path::Path;

fn touch(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"").unwrap();
}

/// Ildaeil's binaries beside its Carla tools get the bundle directory; nothing else does.
#[test]
fn only_ildaeil_in_its_bundle_gets_the_bundle_directory() {
    let tmp = crate::web_catalog::tools_tests::TempDir::new();
    let ildaeil = tmp.path().join("Ildaeil.clap");
    touch(&ildaeil.join("carla-bridge-native"));
    for name in ["Ildaeil-FX.clap", "Ildaeil-Synth.clap", "Ildaeil-MIDI.clap"] {
        touch(&ildaeil.join(name));
        assert_eq!(init_path(&ildaeil.join(name)), ildaeil, "{name}");
    }

    // The same layout, a binary not on the list.
    let other = ildaeil.join("Other.clap");
    touch(&other);
    assert_eq!(init_path(&other), other);

    // Ildaeil's binary without the Carla tools beside it.
    let bare = tmp.path().join("Bare.clap").join("Ildaeil-FX.clap");
    touch(&bare);
    assert_eq!(init_path(&bare), bare);

    // Beside the tools, but not in a `*.clap` bundle directory.
    let loose = tmp.path().join("loose");
    touch(&loose.join("carla-bridge-native"));
    touch(&loose.join("Ildaeil-FX.clap"));
    assert_eq!(
        init_path(&loose.join("Ildaeil-FX.clap")),
        loose.join("Ildaeil-FX.clap")
    );

    // Cardinal (binaries at the bundle root) and Firefly Synth 2 (`Contents/x86_64-linux/`).
    let cardinal = tmp.path().join("Cardinal.clap").join("CardinalFX.clap");
    touch(&cardinal);
    assert_eq!(init_path(&cardinal), cardinal);
    let firefly = tmp
        .path()
        .join("FireflySynth2.clap/Contents/x86_64-linux/FireflySynth2.clap");
    touch(&firefly);
    assert_eq!(init_path(&firefly), firefly);

    // A plain single-file plugin, named like Ildaeil's or not.
    for name in ["Plain.clap", "Ildaeil-FX.clap"] {
        let plain = tmp.path().join("single").join(name);
        touch(&plain);
        assert_eq!(init_path(&plain), plain);
    }
}

/// Runs `f` with this process's stdout (fd 1) going to a file, and returns what was written
/// to it: Carla reports through C `stdout`, which the test harness does not capture.
fn capture_stdout(f: impl FnOnce()) -> String {
    let tmp = crate::web_catalog::tools_tests::TempDir::new();
    let file_path = tmp.path().join("stdout.txt");
    let file = std::fs::File::create(&file_path).unwrap();
    unsafe {
        libc::fflush(std::ptr::null_mut());
        let saved = libc::dup(1);
        assert!(saved >= 0);
        libc::dup2(std::os::fd::AsRawFd::as_raw_fd(&file), 1);
        f();
        libc::fflush(std::ptr::null_mut());
        libc::dup2(saved, 1);
        libc::close(saved);
    }
    std::fs::read_to_string(&file_path).unwrap_or_default()
}

/// The real Ildaeil-FX, loaded through this host's scan and effect path from an unpacked
/// `Ildaeil.clap` with no system Carla: it reports its own bundle as its binary path, and
/// the `carla-discovery-native` there, run the way Ildaeil's discovery runs it, lists the
/// LV2 plugins on `LV2_PATH`.
///
/// `SLIMPHONIC_ILDAEIL_GATE` is the gate's scratch folder (default `target/live/ildaeil-gate`
/// of this checkout): `ildaeil-dl/Ildaeil.clap` plus LV2 bundles under `root/usr/lib/lv2` and
/// `gxroot/usr/lib/lv2`, used for `LV2_PATH` when it is not set. Run:
/// `cargo test ildaeil_uses_its_own_carla_tools -- --ignored --nocapture`.
#[test]
#[ignore = "needs an unpacked Ildaeil.clap; run with --ignored --nocapture"]
fn ildaeil_uses_its_own_carla_tools() {
    let gate = std::env::var_os("SLIMPHONIC_ILDAEIL_GATE")
        .map(PathBuf::from)
        .unwrap_or_else(|| Path::new(env!("CARGO_MANIFEST_DIR")).join("target/live/ildaeil-gate"));
    let bundle = gate.join("ildaeil-dl/Ildaeil.clap");
    let fx = bundle.join("Ildaeil-FX.clap");
    if !fx.exists() {
        eprintln!("skipping: {} missing", fx.display());
        return;
    }
    eprintln!(
        "[ildaeil] system Carla: /usr/lib/carla {}, /usr/share/carla {}",
        if Path::new("/usr/lib/carla").exists() {
            "present"
        } else {
            "absent"
        },
        if Path::new("/usr/share/carla").exists() {
            "present"
        } else {
            "absent"
        },
    );
    let lv2_path = std::env::var("LV2_PATH")
        .ok()
        .filter(|p| !p.is_empty())
        .unwrap_or_else(|| {
            let path = format!(
                "{}:{}",
                gate.join("root/usr/lib/lv2").display(),
                gate.join("gxroot/usr/lib/lv2").display()
            );
            // Carla reads it when an instance is created; this test runs on its own.
            std::env::set_var("LV2_PATH", &path);
            path
        });
    assert_eq!(init_path(&fx), bundle);

    let mut loaded = None;
    let printed = capture_stdout(|| {
        let info = plugins_in_file(&fx)
            .expect("Ildaeil-FX lists its plugin")
            .into_iter()
            .next()
            .expect("one plugin");
        loaded = Some(instantiate(&info, 48_000, 512).expect("Ildaeil-FX loads").0);
    });
    let binary_path = printed
        .lines()
        .find_map(|l| l.split("Using binary path: ").nth(1))
        .map(|p| p.trim().to_string())
        .unwrap_or_else(|| panic!("no \"Using binary path\" line in {printed:?}"));
    eprintln!("[ildaeil] Using binary path: {binary_path}");
    assert_eq!(Path::new(&binary_path), bundle);

    let mut inv = crate::web_catalog::tools::Invocation::for_program(
        Path::new(&binary_path).join("carla-discovery-native"),
        ["lv2", ":all"],
    )
    .env("CARLA_DISCOVERY_PATH", &lv2_path)
    .env("CARLA_DISCOVERY_NO_PROCESSING_CHECKS", "1")
    .with_timeout(std::time::Duration::from_secs(120));
    inv.stdout_cap = 4 << 20;
    let out = crate::web_catalog::tools::run_raw(inv).expect("carla-discovery-native runs");
    let found: Vec<&str> = out
        .stdout
        .lines()
        .filter_map(|l| l.strip_prefix("carla-discovery::name::"))
        .collect();
    eprintln!(
        "[ildaeil] carla-discovery-native lists {} LV2 plugins, e.g. {:?}",
        found.len(),
        &found[..found.len().min(5)]
    );
    assert!(!found.is_empty(), "no LV2 plugin found: {}", out.stderr);
    drop(loaded);
}
