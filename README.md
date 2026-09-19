# Slimphonic

[![CI](https://github.com/bramvandriel/slimphonic/actions/workflows/ci.yml/badge.svg)](https://github.com/bramvandriel/slimphonic/actions/workflows/ci.yml)

A lightweight digital audio workstation for Linux, written in Rust with a
native [egui](https://github.com/emilk/egui) GUI. No GTK or Qt: the
whole app needs only X11/Wayland, OpenGL and ALSA (PipeWire's ALSA layer
works). The real-time audio engine and the UI are strictly separated.

## What it does

- Tracks (instrument, bus, sample, automation), a piano roll, a mixer
  with cable-style routing between any tracks, and a per-track effect
  chain.
- Hosts **CLAP** (with embedded native GUIs), **VST3** and **LADSPA**
  plugins through hand-written hosts, not SDK crates.
- Ships its own CLAP plugins: Sampler, Drum Kit, Triadic Synth,
  Parametric EQ, Delay, Reverb, Gate, Compressor, Limiter, Saturation,
  Wummsgeber (a sidechain ducker) and a Recorder.
- Track-bound and clip-bound automation, sample-accurate note delivery,
  plugin delay compensation, an oversampled master clipper.
- Projects are plain folders: `project.json`, `samples/*.wav`,
  `midi/*.mid`.

## Building and running

Requires a stable Rust toolchain.

```sh
cargo run --release
```

The bundled plugins under `plugins/` are separate Cargo projects (plus
one C file, built with `gcc` against the CLAP headers vendored in
`third_party/clap`) whose built `.clap` binaries are committed, so the
main build does not need them. To rebuild them all and symlink them
into `~/.clap` for other CLAP hosts:

```sh
tools/install_clap_plugins.sh
```

## Repository layout

| Path | Contents |
|---|---|
| `src/` | The application: `audio.rs` (engine), `clap_host.rs`/`vst3_host.rs`/`ladspa.rs` (plugin hosts), `app_*.rs` (session model), `ui/` (one file per panel) |
| `crates/` | Shared DSP and ABI crates (biquad, fft, resampling, clap_abi, vst3_abi, ...), each independently testable |
| `plugins/` | The bundled CLAP plugins, one Cargo project each |
| `tools/` | The plugin install script and a `clap.gui` probe |
| `third_party/clap/` | The header-only CLAP SDK (MIT), used only by the C synth |
| `CLAUDE.md` | The architecture description |
| `StyleGuideAndTips.md` | How to build and fix things here without repeating known mistakes |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

MIT, see [LICENSE](LICENSE).
