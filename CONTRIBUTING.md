# Contributing

Slimphonic is pre-1.0. Contributions are welcome; by submitting one you
agree it is licensed under the terms of the part it changes: the app under
GPL-3.0-or-later, the crates in `crates/`, the plugins in `plugins/`,
`tools/clap_gui_probe/` and `tools/piano_set_builder/` under MIT OR Apache-2.0 (see the README's License
section). A building block must never take code from the app, which would
put GPL code under the permissive licence.

## Before you start

Read `CLAUDE.md` (the architecture, with an index of where each area's
detail lives: a `CLAUDE.md` beside the code, or `docs/`) and the lessons
`StyleGuideAndTips.md` indexes (the recurring mistakes and how to avoid
them). The two rules that matter most:

- **The audio thread never blocks.** Everything it reads live is an
  atomic; anything else is `try_lock`ed, and a miss means "skip this
  block", never "wait". Nothing allocates in the callback.
- **Reuse before building.** A widget or DSP block needed by a second
  panel or plugin moves to `src/ui/widgets/` or its own crate under
  `crates/`; it is never copy-pasted.

## The before-commit ritual

`scripts/ritual.sh` runs all of it and must end in `ritual: OK`
(`--help` for checking one crate or plugin, or skipping the smoke run).
`scripts/ritual.sh --auto` picks a cheaper tier when only documentation (audits only) or only
the UI look (no pinned-toolchain clippy, no smoke run) changed; any other path, and any doubt,
runs everything below. It prints the tier and the file that decided it.
By hand, all of these must be clean:

```sh
cargo build --quiet
cargo test --quiet
cargo clippy --quiet --all-targets -- -D warnings
cargo fmt --check
SLIMPHONIC_SMOKE=1 timeout 30 cargo run --release --quiet > /tmp/smoke.log 2>&1
```

The smoke run plays the song once per audio backend, cpal then JACK, each `[smoke]` line naming
its backend; a JACK run with no server is reported as skipped (`SLIMPHONIC_SMOKE_JACK=1` makes
that a failure).

After a dependency change, rerun `scripts/ritual.sh licenses` (needs `cargo-about` and the network)
and commit the regenerated `THIRD-PARTY-LICENSES.txt` files; the ritual's `licences` step fails
when they are stale and is skipped without `cargo-about`.

Redirect the smoke run to a file rather than piping it: piping through
`timeout` has silently dropped output before.

CI (`.github/workflows/ci.yml`) runs all but the smoke run once a day (including clippy on the
pinned toolchain `scripts/ritual.sh` names, which its normal tier skips) (03:17 UTC,
or by hand from the Actions tab; warnings denied through
`CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS`, which adds to the
`x86-64-v2` target-cpu flag in `.cargo/config.toml` where `RUSTFLAGS`
would replace it), and does
the same for each crate under `crates/` and each plugin under `plugins/`
as its own project. The smoke run stays local: it needs a display and
an audio device.

Formatting is `rustfmt` with `max_width = 100` (`rustfmt.toml`); run
`cargo fmt` in the main project and in any crate or plugin you touched.

## Bundled plugins

Each plugin under `plugins/` is its own Cargo project and its built
`.clap` binary is committed. After editing one, rebuild it with
`scripts/ritual.sh rebuild-clap <name>` (the binary lives in `plugins/<crate>/<target triple>/`,
e.g. `x86_64-unknown-linux-gnu/`), or as its `src/lib.rs` header
says (`cargo build --release`, copy the `.so` to
`X.clap.tmp`, then `mv` it over `X.clap`; never `cp` straight onto the
`.clap`, which crashes a running host that has it loaded), or run
`tools/install_clap_plugins.sh` to rebuild them all. The host-side tests
in `src/clap_host/bundled_plugin_tests.rs` load the committed binaries,
so commit the rebuilt binary together with its source.

## The app log

Stderr (status lines, plugin failures, panics with file and line) is also written to
`~/.cache/slimphonic/slimphonic.log` in the GUI run, 2 MB per file with one rotated
`slimphonic.log.1`; `src/app_log.rs` has the details.

## The plugin catalogue

The list of installable plugins (the Instruments and Effects tabs' From web section) is not edited here: additions
and corrections go to
[slimphonic-catalog](https://github.com/bramvandriel/slimphonic-catalog),
and `catalog/linux.json` is synced from it (see `CLAUDE.md`, "Established
conventions").

## Conventions

- Never `git add -A`; stage files by name.
- Pre-1.0 there is no backward compatibility to preserve: rename,
  restructure or remove rather than adding a migration layer.
- Comments explain *why*, briefly. Don't narrate history or restate what
  the code says.
- Extend the existing shapes (one `Track` with a `TrackKind`; library
  clip plus instance) instead of adding a parallel one.
- A pure function with a unit test beats a pixel-level layout test when
  the thing being checked is arithmetic.
