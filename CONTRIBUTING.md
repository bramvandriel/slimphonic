# Contributing

Slimphonic is pre-1.0 and MIT licensed. Contributions are welcome; by
submitting one you agree it is licensed under the same terms.

## Before you start

Read `CLAUDE.md` (the architecture) and `StyleGuideAndTips.md` (the
recurring mistakes and how to avoid them). The two rules that matter
most:

- **The audio thread never blocks.** Everything it reads live is an
  atomic; anything else is `try_lock`ed, and a miss means "skip this
  block", never "wait". Nothing allocates in the callback.
- **Reuse before building.** A widget or DSP block needed by a second
  panel or plugin moves to `src/ui/widgets.rs` or its own crate under
  `crates/`; it is never copy-pasted.

## The before-commit ritual

All four must be clean:

```sh
cargo build --quiet
cargo test --quiet
cargo clippy --quiet --all-targets
timeout 20 cargo run --release --quiet > /tmp/smoke.log 2>&1
```

Redirect the smoke run to a file rather than piping it: piping through
`timeout` has silently dropped output before.

CI (`.github/workflows/ci.yml`) runs the first three on every push and
pull request with warnings denied, plus `cargo fmt --check`, and does
the same for each crate under `crates/` and each plugin under `plugins/`
as its own project. The smoke run stays local: it needs a display and
an audio device.

Formatting is `rustfmt` with `max_width = 100` (`rustfmt.toml`); run
`cargo fmt` in the main project and in any crate or plugin you touched.

## Bundled plugins

Each plugin under `plugins/` is its own Cargo project and its built
`.clap` binary is committed. After editing one, rebuild it as its
`src/lib.rs` header says (`cargo build --release` then copy the `.so` to
the `.clap` name), or run `tools/install_clap_plugins.sh` to rebuild
them all. The one C plugin, `slimphonic_triadic_synth`, is built by
that script with `gcc` against `third_party/clap` (the vendored CLAP
headers); its source file's header comment has the one-line command. The host-side tests in `src/clap_host.rs` load the committed
binaries, so commit the rebuilt binary together with its source.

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
