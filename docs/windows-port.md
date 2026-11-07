# The Windows port: the handbook

Where a Claude Code session on Windows starts. The Linux side prepared the seams (plan
`plans/20261107.WindowsPrework.md`, local to the Linux checkout; its record is in
`docs/design-notes.md`); this file says what exists, what Windows fills in, and in what order.
Rows and sections are added by the prework units as they land.

## Decisions (Bram, 2026-11-07)

1. Toolchain: `x86_64-pc-windows-msvc` for everything a user runs; `x86_64-pc-windows-gnu` is the
   portability check from Linux and CI (`scripts/ritual.sh --windows-check`).
2. No Windows code from Linux: every seam has a Linux arm and a non-Linux stub that compiles and
   returns an error, `None` or "not on this system" (never `todo!()`), marked `// WINDOWS: <what
   to fill in>`.
3. LADSPA is absent on Windows; the format registry lists it on Linux only.
4. Online libraries: the non-Linux answer is "not available on this system yet" until a WebView2
   child lands, the first feature unit after audio.
5. The web plugin catalogue is absent until a `windows.json` exists in the catalogue repo.
6. Bundled `.clap` plugins live in `plugins/<crate>/<target>/x.clap`, the folder chosen by
   `platform::Os::target_folder`; the Windows session adds `x86_64-pc-windows-msvc/`.
7. The cross-check runs on demand and in CI, not in the full ritual.

## The two seam shapes

- **A per-OS table** (search roots, the bundle folder, library names, a tool's executable test)
  is a pure function of `platform::Os` (`enum Os { Linux, Windows, MacOs }`, with `Os::CURRENT`
  chosen by cfg). All three arms are ordinary code compiled everywhere and tested on Linux for
  all three values.
- **A per-OS call** (poll, sleep, statvfs, exchange, is-alive, passwd home) has a Linux arm gated
  `#[cfg(target_os = "linux")]` holding today's code and tests byte for byte, and a stub arm
  gated `#[cfg(not(target_os = "linux"))]`, as `platform/rt/` and `fd_waker.rs` do. The stub is
  proven by the cross-check only; it is never compiled on Linux, so no Linux test claims it.

## Seams

| Seam | Linux arm | Windows fills in | Test |
|---|---|---|---|
| `platform/rt` | `SCHED_FIFO`, RealtimeKit, `RLIMIT_RTTIME`, PipeWire raise (`platform/rt/linux.rs`) | a stub today; MMCSS thread priority | none on Windows; the cross-check compiles the stub |
| `platform/clock` | `clock_gettime(CLOCK_MONOTONIC)` | nothing: the `Instant` arm already serves | `src/platform/mod.rs` audits |
| `audio_backend` | cpal (ALSA) and JACK; `NoInputs` when no capture exists | a WASAPI-backed cpal device, capture input, device names | `audio_backend::fake` |
| `embedded_gui` non-Linux arm | X11 embedding | an HWND child window per plugin GUI | none yet |
| `fd_waker`'s `mod imp` | `poll` on an eventfd/pipe | an event or socket based waker | the Linux arm's tests |
| `sndfile.rs` | dlopen of `libsndfile.so.1` | the DLL name and search path | none on Windows |
| `platform::dylib` | `dlopen` with `RTLD_NOW\|RTLD_LOCAL`; the VST3 `ModuleEntry` raw handle | `LoadLibraryExW`; `InitDll` | `platform::dylib` `file_names`, every plugin-loading test |
| `platform::fd` | `poll(…, 0)` on the GUI thread, `POLL*` mapping | nothing: fd support is not offered on Windows; a plugin asking for `posix_fd_support` gets no extension | the run loop's tests |
| `platform::fs` | `chmod 755`, `is_file` + mode bit, `statvfs`, `renameat2(RENAME_EXCHANGE)`, `getpwuid_r`, `gnu_get_libc_version` | no mode bits (no-op); `PATHEXT` via `candidate_names`; `GetDiskFreeSpaceExW`; `ReplaceFileW` or a `MoveFileExW` pair (`place` falls back to remove + rename on `Unsupported`); none (`dirs::home_dir` serves); none (an unknown glibc never blocks) | `platform::fs` tests, `web_catalog` install tests |
| `platform::process` | `/proc/<pid>` exists; `ExitStatusExt::signal`; `/proc/self/exe` | `OpenProcess` + `GetExitCodeProcess` (stub says "alive"); none; `current_exe` | `platform::process` tests, `tools::candidate_names` test |
| `platform/os` | `Os::CURRENT`, `target_folder`, `Display` | nothing; the per-OS tables key on it | `platform::os` tests |
| Plugin search roots (`clap_host/scan.rs` `system_roots`, `vst3_host/scan.rs` `default_roots`, `ladspa.rs` `search_paths_for`) | the Linux folders; macOS `Library/Audio/Plug-Ins` filled in; LADSPA Linux only | confirm `%COMMONPROGRAMFILES%\CLAP`/`VST3` and `%LOCALAPPDATA%\Programs\Common\CLAP`/`VST3` (written from memory) | `roots_for_the_three_systems` in each file |
| VST3 bundle binary (`plugin_library::bundle_binary`) | `Contents/x86_64-linux`, `.so` | confirm `Contents/x86_64-win`, `.vst3` (from memory) | `bundle_binary_per_os`, `the_vst3_bundle_subdir_is_one_literal` |
| Online libraries (`online_libraries/child/mod.rs`) | the WebKitGTK child (`ffi`, `view`, `bench`, `check` gated to Linux) | a WebView2 child; until then `child::run` answers every command with `NOT_AVAILABLE` ("Online libraries are not available on this system yet"), which `check_libs` reports and the tab greys its rows with | `the_non_linux_child_answers_check_libs_with_not_available`; the cross-check compiles the stub |
| LADSPA (`plugin_format::formats`) | `[LADSPA, CLAP, VST3]` | `[CLAP, VST3]`: LADSPA stays absent (decision 3); a LADSPA key in a loaded project is an unlisted prefix | `the_registry_lists_ladspa_on_linux_only`, `a_ladspa_key_off_linux_is_an_error_naming_the_format` |
| Web plugin catalogue (`web_catalog::available_on`) | `catalog/linux.json`, the "From web" rows, the Manage plugins button | absent until a `windows.json` exists (decision 5) | `the_catalogue_is_available_on_linux_only`, `no_from_web_section_and_no_manage_button_off_linux` |
| `platform::sleep` | `clock_nanosleep` + `prctl` | high-resolution waitable timer + `timeBeginPeriod` | `platform::sleep` tests, `midi_sync` timing tests |

## First day on Windows

1. Install the MSVC toolchain (`rustup default stable-x86_64-pc-windows-msvc`) and the Visual
   Studio build tools.
2. Build the bundled plugins for the target (decision 6) into `plugins/<crate>/x86_64-pc-windows-msvc/<name>.clap` (a renamed `.dll`; the code needs no path change, `plugin_library::bundled_clap` picks the folder).
3. `cargo build`. Then `grep -rn "// WINDOWS:" src crates plugins`: each marker is a stub to fill.
4. The order: sleep and poll first (the stubs everything waits on), then libraries (dlopen names),
   folders (the `dirs` crate already answers them), then the features: the audio backend, HWND
   plugin GUIs, WebView2 for the online libraries.
5. Run `scripts/ritual.sh --windows-check` from Linux or CI after any shared change; the known
   list `scripts/windows-check-known.txt` shows what is still open.
6. `cargo test` builds; the Linux-only tests are gated `cfg(all(test, target_os = "linux"))`, listed by `grep -rn 'all(test, target_os' src`.

## Open questions for the Windows session

- MMCSS priority for the audio thread: which task name and class, and whether it needs the
  `AvSetMmThreadCharacteristics` handle kept alive.
- WASAPI shared versus exclusive mode, and the buffer sizes each allows.
- `scripts/ritual.sh rebuild-clap` and `tools/install_clap_plugins.sh` are bash and `.so`-shaped (they write `plugins/<crate>/<host triple>/`); what replaces them on Windows.
- The smoke run there: it plays out loud on the real device.
- Test builds use a `cfg!(test)` temporary root set before `main` through `.init_array`
  (`platform/test_tmp.rs`); Windows needs another way.
