# Slimphonic

[![CI](https://github.com/bramvandriel/slimphonic/actions/workflows/ci.yml/badge.svg)](https://github.com/bramvandriel/slimphonic/actions/workflows/ci.yml)

A lightweight digital audio workstation for Linux, written in Rust with a
native [egui](https://github.com/emilk/egui) GUI. No GTK or Qt: the
whole app needs only X11/Wayland, OpenGL and ALSA (PipeWire's ALSA layer
works). JACK is optional: with `pipewire-jack` (or any JACK server) installed the app finds
`libjack.so.0` at run time, with nothing needed to build, and uses it first; without it the app
plays through ALSA. The Backend row in Settings > Audio… (Auto, JACK, ALSA) chooses, and a script can set
`SLIMPHONIC_BACKEND=auto|jack|cpal`. `SLIMPHONIC_DATA_DIR=<folder>` names the folder of the bundled plugins, factory presets and drum kits (default: `../lib/slimphonic` beside the executable when it exists, else the source checkout). `slimphonic --version` prints the version and exits; `slimphonic --self-test` runs headless (no window, no sound device; it works in a temporary home folder it deletes, so your settings and plugin folders stay untouched), checks that every bundled plugin loads, renders a short song offline and exits 0 on success, 1 on failure. Under JACK the app relinks its outputs when all their links
are dropped; `SLIMPHONIC_JACK_AUTO_RECONNECT=0` leaves them unlinked. The real-time audio engine
and the UI are strictly separated.

## What it does

- Tracks (instrument, bus, sample, automation), a piano roll, a mixer
  with cable-style routing between any tracks, and a per-track effect
  chain.
- Hosts **CLAP** (with embedded native GUIs), **VST3** and **LADSPA**
  plugins through hand-written hosts, not SDK crates.
- Ships its own CLAP plugins: Sampler, Drum Kit, Triadic Synth, a SoundFont Player (SFZ),
  Parametric EQ, Delay, Reverb, Gate, Compressor, Limiter, Saturation,
  Wummsgeber (a sidechain ducker), a Transient Shaper and Zuiver (a pitch corrector: Fast or
  Precise, to a note set, or to the notes you play).
- A **Web** tab in the Browser lists a curated catalogue of free,
  open-source plugins (43 entries: Surge XT, Dexed, Odin 2, Dragonfly Reverb, ...).
  Install downloads the upstream release, checks its checksum, test-loads
  the plugin in a separate process and puts it in your own `~/.clap` or
  `~/.vst3`; no root is needed. Nothing is redistributed: every entry names
  its licence and source and points at the project's own download. The
  list is maintained in
  [slimphonic-catalog](https://github.com/bramvandriel/slimphonic-catalog).
- The Sampler follows the song tempo when Stretch is on (onset attacks kept, pitch
  unchanged), and a sample clip on a Samples track stretches to the song tempo from
  its menu or by dragging a grip in its lower corner.
- The Sampler's Slicer mode cuts a sample into slices, one per key, by equal divisions,
  beats, detected hits or by hand, each with its own gain, pitch and reverse; it turns
  them into a MIDI clip or a Drum Kit with a pad per slice, and the Drum Kit shows all
  128 pads in banks of 16.
- MIDI generators: the Schrittmacher, an 8-row step sequencer, is a
  clip you drag onto an instrument lane like any MIDI clip.
- MIDI effects (CLAP and VST3, the bundled Arpeggiatore among them) stack before a
  track's instrument and take clip notes and live keys alike.
- Play helpers for live MIDI: Grid assist holds an early key until the grid, record
  Strength moves a take's notes towards it (one Undo away), and Latch holds a chord.
- Track automation, controller curves in MIDI clips, sample-accurate note delivery,
  plugin delay compensation, an oversampled master clipper.
- External hardware in and out: an Output Bus sends a mix or MIDI notes to a
  port, an Input Bus records what a synth or an effect unit returns, and Measure latency
  times the round trip (five pings) so the return lines up; audio out needs JACK
  (ALSA offers inputs and MIDI out).
- Projects are plain folders: `song.json` and its piece files, `samples/*.wav`,
  `midi/*.mid`.
- Continuous save with crash recovery: the project is written a few seconds after every
  change and reopened after a crash; `slimphonic --safe-mode <folder>` opens a project without
  loading its plugins.
- A double-click on a `.slimphonic` file opens it (the Linux package registers the file type);
  `slimphonic <file or song folder>` does the same.

## Building and running

Requires a stable Rust toolchain, a C++17 compiler (g++ 10 or newer; the Ableton Link shim is
built by `build.rs`) and, on Debian and Ubuntu, these development packages (CI's list):

```sh
sudo apt-get install pkg-config libasound2-dev libxkbcommon-dev libwayland-dev \
  libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libgl1-mesa-dev libpulse-dev
```

```sh
cargo run --release
```

The bundled plugins under `plugins/` are separate Cargo projects whose
built `.clap` binaries are committed, so the main build does not need
them. To rebuild them all and symlink them into `~/.clap` for other
CLAP hosts:

```sh
tools/install_clap_plugins.sh
```

No Mac binaries are committed, so a Mac build (Apple Silicon) also builds the bundled plugins, which
makes the first one take long, with no progress shown for that while (cargo prints the build
script's lines only when it ends).

### Packaging

`scripts/release.sh` builds `dist/slimphonic_<version>_amd64.deb` for Ubuntu 24.04, Mint 22,
Debian 13 and newer (`--binary <path>` packages an existing binary), then unpacks it and runs its
`--version` and `--self-test`. It needs `dpkg-dev` and `binutils`, no root, and packages only
files git tracks. It refuses while no `.slimphonic` song is committed in `assets/songs/demo` or
`assets/songs/templates` (`--without-songs` for tests: the file name then ends
`-without-songs.deb`). `<version>` is `Cargo.toml`'s plus the
script's `prerelease` (`~alpha1`; empty at the final release).
`scripts/deb-install-test.sh <package>` installs it on a clean Ubuntu 24.04 and Debian 13
(Podman), runs the self-test there and opens the window under a virtual X server. The desktop
entry and metadata are in `packaging/linux/`.

## Repository layout

| Path | Contents |
|---|---|
| `src/` | The application: `audio.rs` (engine), `clap_host.rs`/`vst3_host.rs`/`ladspa.rs` (plugin hosts), `app_*.rs` (session model), `ui/` (one file per panel) |
| `crates/` | Shared DSP and ABI crates (biquad, fft, resampling, clap_abi, vst3_abi, ...), each independently testable |
| `plugins/` | The bundled CLAP plugins, one Cargo project each |
| `tools/` | The plugin install script, a `clap.gui` probe and the Slim Piano's offline sound-set builder |
| `third_party/clap/` | The header-only CLAP SDK (MIT), the reference `crates/clap_abi` is transcribed from |
| `third_party/ableton_link/` | Ableton Link (GPL-2.0-or-later, used under GPL-3.0-or-later) and asio (BSL-1.0), vendored unmodified with their licences and a `NOTICE`; the app's Ableton Link support builds on them |
| `CLAUDE.md` | The architecture in brief, the real-time rules, the conventions and an index; detail sits in a `CLAUDE.md` next to the code (`src/ui/`, `src/clap_host/`, `plugins/`, ...) |
| `docs/` | The longer references: the design-notes history, the session model, plugin hosting |
| `scripts/ritual.sh` | The before-commit checks in one command |
| `StyleGuideAndTips.md` | An index of the lessons on building and fixing things here without repeating known mistakes |

## Contributing

See [CONTRIBUTING.md](CONTRIBUTING.md).

## License

The app (everything outside `crates/`, `plugins/`, `tools/clap_gui_probe/` and
`tools/piano_set_builder/`)
is licensed under the GNU General Public License, version 3 or (at your option)
any later version: see [LICENSE](LICENSE).

The building blocks (every crate in `crates/`, every bundled plugin in
`plugins/`, `tools/clap_gui_probe/` and `tools/piano_set_builder/`) are dual-licensed under
[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE), at your option, so they can
be reused in any project. `crates/vst3_abi` and `crates/clap_abi` are
transcribed from Steinberg's and the CLAP project's MIT-licensed headers; their
notices are in `LICENSE-STEINBERG-VST3` and `LICENSE-CLAP` beside them.
`crates/stretch` implements the design of Signalsmith Stretch (MIT,
`LICENSE-SIGNALSMITH` beside it). The bundled font is DejaVu (Bitstream Vera
licence, `assets/fonts/DejaVu-LICENSE`).

One dependency is not permissive: `symphonia`, the audio decoder behind
`crates/audio_decode` (and so the Sampler and Drum Kit), is MPL-2.0, which is
GPL-compatible and applies per file; it is used unmodified.

The licences of all third-party crates are listed in `THIRD-PARTY-LICENSES.txt` (the app) and
`plugins/<name>/THIRD-PARTY-LICENSES.txt` (each plugin), generated with `cargo-about`.

The app also writes its messages (and what plugins print) to `~/.cache/slimphonic/slimphonic.log`
(at most 2 MB, plus the previous file as `slimphonic.log.1`): look there after a crash.

The Slim Piano plays four sample sets, committed beside the plugin in
`plugins/slimphonic_piano/sounds/` (about 37 MB; each set folder carries its own `README`, `LICENSE`
and `CREDITS.txt`). The grand is Salamander Grand Piano by Alexander Holm, CC BY 3.0, as remastered
in Accurate-Salamander 6.2e by Chisato Yamauchi: layers selected, trimmed, looped, re-encoded,
levels voiced; no endorsement by the authors is implied. The upright's notes are the Meta Piano
(Meta Open Sound) and its key-release and pedal noises are Upright Piano, Knight, from the
Versilian Community Sample Library, sampled by Simon Dalzell; both are CC0 1.0. The electric piano
is built from the sampled data of the mda ePiano by Paul Kellett (MIT, with the JUCE version by
M.I. Hollemans). The harpsichord is a harpsichord of the Versilian Community Sample Library
(VCSL; CC0 1.0, https://github.com/sgossner/VCSL; the library does not say who built it): every
third note and the sound of every key let go, thinned, trimmed, looped, re-encoded, levels voiced.
These sets are data read at run time, not code linked into the plugin; the
app's panel names all four.

The Slim Wind Instruments plays two sample sets, committed beside the plugin in
`plugins/slimphonic_winds/sounds/` (about 4 MB; each set folder carries its own `README`, `LICENSE`
and `CREDITS.txt`): a trumpet from VSCO 2 Community Edition by Versilian Studios (Sam Gossner,
Simon Dalzell) and a tenor saxophone from the Versilian Community Sample Library (VCSL), both
CC0 1.0 (https://github.com/sgossner/VSCO-2-CE, https://github.com/sgossner/VCSL): notes selected,
pitch and overtones steadied, looped, re-encoded, levels voiced. They are data read at run time,
not code linked into the plugin.

VST is a registered trademark of Steinberg Media Technologies GmbH.

Slimphonic supports Ableton Link (tempo, beat and phase sync, a quantized start and an optional Start Stop Sync); it is not in a release yet. Ableton and Link are trademarks of Ableton AG; this does not imply endorsement by Ableton. The Link badge and logo are not used.
