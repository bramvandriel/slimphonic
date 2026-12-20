# Slim Piano

A sampled piano as a CLAP instrument (a grand, an upright, an electric piano and a harpsichord set). The engine is
`crates/piano_core`; this plugin is the wrapper (parameters, state, events, the sound-set loader).

## The sound sets

The sets are committed in `plugins/slimphonic_piano/sounds/grand/`, `.../sounds/upright/`,
`.../sounds/electric/` and `.../sounds/harpsichord/` (about 37 MB), read at run time from beside the `.clap`
(`<folder of the real piano.clap>/../sounds/`; a symlink in `~/.clap` is resolved first, so
`tools/install_clap_plugins.sh` needs nothing extra). The plugin is a bundled one: the app lists it
under Native in the Instruments tab, straight from a checkout. If a set is missing the plugin loads,
that sound plays silence and "Sound files missing: <path>" shows on the Status bar and on stderr.

Rebuild after editing: `scripts/ritual.sh rebuild-clap slimphonic_piano`.

## Credits the sets require

**Grand**: Salamander Grand Piano V3 (Yamaha C5) by Alexander Holm, remastered as
Accurate-Salamander 6.2e by Chisato Yamauchi, licensed CC BY 3.0
(<https://creativecommons.org/licenses/by/3.0/>). Derived from Accurate-Salamander 6.2e by
Chisato Yamauchi, from Salamander Grand Piano by Alexander Holm; layers selected, trimmed, looped,
re-encoded, levels voiced. Sources: <https://archive.org/details/SalamanderGrandPianoV3>,
<https://www.ir.isas.jaxa.jp/~cyamauch/AccurateSalamander/>. No endorsement by the authors is
implied.

**Upright**: the notes are the Meta Piano (Meta Open Sound,
<https://github.com/facebookincubator/Meta-open-sound>), CC0 1.0; the key-release and pedal noises
are Upright Piano, Knight, from the Versilian Community Sample Library (VCSL,
<https://github.com/sgossner/VCSL>), sampled by Simon Dalzell, CC0 1.0. Layers selected, thinned
to every third key, trimmed, looped, re-encoded to Ogg Vorbis, levels voiced; the noises
trimmed, re-encoded and level-voiced against the notes. Both are public-domain dedications; the
credit is a courtesy.

**Electric**: the sampled data of the mda ePiano, MIT: Copyright (c) 2008 Paul Kellett;
Copyright (c) 2021-2025 M.I. Hollemans (JUCE version,
<https://github.com/hollance/mda-plugins-juce>).

**Harpsichord**: Harpsichord, Unk, from the Versilian Community Sample Library (VCSL,
<https://github.com/sgossner/VCSL>; folder Chordophones/Zithers/Harpsichord, Unk), CC0 1.0. Every
third key kept (21 of 61 notes), trimmed, looped where a good loop exists, re-encoded to Ogg
Vorbis; the key-release sounds mixed to mono, trimmed, re-encoded and level-voiced against the
notes. A public-domain dedication; the credit is a courtesy.

Each set folder carries its own `README` and `LICENSE` (the grand, the upright and the harpsichord also `CREDITS.txt`); the builder writes them from
`tools/piano_set_builder/texts/`.
