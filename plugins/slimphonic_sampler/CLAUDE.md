# Slim Sampler

The bundled Sampler: a CLAP instrument on `resampling` (voices, envelope, interpolation),
`sample_asset` (the asset, edits, `MarkerSet`, `LoopedSampleSource`), `stretch` and `onsets`.
Design history: `docs/design-notes.md`, "G. Sampler". Real-time rules: `src/audio/CLAUDE.md`.
`lib.rs` holds only the shared state (`Shared` for every thread, `AudioState` for the audio
thread), the `clap_plugin` vtable with `process`, and the extension lookup. One concept per
file; every file opens with what it owns and what it does not.

## Map

| File | Owns |
|---|---|
| `src/lib.rs` | `Shared`, `AudioState`, `process` (events bucketed by frame, rendered in segments), `activate`/`reset`, latency, the extension lookup, the descriptor. Plugin-specific glue. |
| `src/params.rs` | Param ids, the one `PARAM_SPECS` table, the `Params` atomics, `envelope_params`, value-to-enum conversions, `value_to_text`. |
| `src/notes.rs` | `Pending` events, which voices an address names, `AudioState::apply` (note-on at a start frame, off, choke; in Slicer mode a key's slice with its end and fades, One-shot or Gate, Mono, and a choke that fades), a key's playback ratio, `NOTE_END` events. |
| `src/note_names.rs` | `clap.note-name`: "Slice 1" .. "Slice N" on the keys that hold a slice in Slicer mode, none in Playback; the host's `changed` once per change of the named keys. |
| `src/regions.rs` | Marker params as fractions of the playing sample, its own length L (`sample_frames`; a mirrored asset is 2L), the play region and loop in frames (`markers`, `loop_settings`, Slicer's none while a slice voice still fades after the switch to Playback), a slice's span (a reversed one in the mirror), `max_crossfade_len`. |
| `src/render.rs` | `render_segment`: every voice from the installed asset, band-limited copies on the cubic path. |
| `src/derive.rs` | The `sampler-derive` worker: `EditToggles`, `DeriveRequest`, `build_derived` (bake edits, stretch with onsets, band-limited copies; in Slicer mode the mirror appended to the asset and to each band copy, `with_mirror`), its second job (the raw sample's ranked onsets, `OnsetStore`, `find_onsets`; `request_callback` when found), `DeriveShared`, start and stop. |
| `src/derive_link.rs` | `process`'s side of the worker: `request_derive` at block end, `install_derived` at block start (voices keep their musical place, a mirror voice in the mirror; a mirror-less build waits while a slice voice still plays in the mirror). |
| `src/sample_swap.rs` | `SamplerSwap` over the `Shared::swap` mailbox and back to the main thread (with the sample's resolved slice table, and a waiting newer one installed right after it), `offer_asset` (a Slicer slicing by Onsets finds them there, and gets its mirrored build there, installed with the sample), `install_pending_swap`, the voice pool built for a sample. |
| `src/sample_source.rs` | The default tone and decoding a file. |
| `src/state.rs` | `clap.state`: version 6 only (params, sample path, slice table; an older one is refused and the host restores params by name and the sample as raw PCM), the raw-PCM blob; a state naming the sample already playing changes only the params and the table. |
| `src/slices.rs` | The slice table the plugin owns (`SliceMain` behind `Shared::slices`): `resolve_slices` on the main thread (ranked onsets when Slicer mode slices by Onsets, else a provisional Play Start; each start snapped back to a zero crossing of the raw mono sum; the base key written at the first complete resolve), `PlayedSlices` (fixed-size, tagged with the asset generation) to `process` through `Shared::slice_install` and `install_slices` (an older generation retired, a newer one waits in `AudioState::slices_waiting` for its swap), re-resolving when Sample Tempo, Play Start, Play End, Mode or Remove DC move (`ResolvedFor`, one callback), and `com.slimphonic.sampler.slices`. |
| `src/voice_info.rs` | `clap.voice-info` and the main-thread `changed` report. |
| `src/ports.rs` | `clap.audio-ports`, `clap.note-ports`. |
| `src/playhead.rs` | `com.slimphonic.sampler.playhead`, the panel's playhead fraction (a mirror frame f read as 2L - f). |
| `src/*_tests.rs` | Tests, one file per concern; each opens with `use super::*;` (the crate root). |

## For a Slicer

A Slicer (one sample, N slices each on a key, played like short samples; later the base of
comping) would be a second plugin that reuses these files; they
move into a shared crate when that plugin exists. No behaviour changed to prepare it.

- Reuse as is: `derive.rs` + `derive_link.rs` + `sample_swap.rs` + `sample_source.rs` (load,
  hand over, bake edits and stretch off the audio thread, install at a block start, retire to
  the main thread); `render.rs` (voices over the installed asset); `notes.rs` (`Pending`,
  addressing, `NOTE_END`); `ports.rs`, `voice_info.rs`, `state.rs`'s framing.
- Slice = a `MarkerSet` (`play_start`/`play_end`, plus loop markers) per key. `regions::markers`
  and `loop_settings` take the markers from the params today; a Slicer feeds a slice's markers
  from its slice table instead and keeps `LoopSettings` and `VoicePool::note_on_at`'s start
  frame, so a slice is a short sample with its own envelope and gain already.
- Plugin-specific, not reusable: `Params`/`PARAM_SPECS` (a Slicer has its own table and a
  per-slice block), `process`'s event walk in `lib.rs`, `activate`.
- Not moved to a crate: no second user yet, and `sample_asset` already owns `MarkerSet`, the
  only region type.
