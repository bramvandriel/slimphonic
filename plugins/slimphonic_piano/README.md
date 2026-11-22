# Slim Piano

A sampled piano as a CLAP instrument (a grand, an upright and an electric piano set). The engine is
`crates/piano_core`; this plugin is the wrapper (parameters, state, events, the sound-set loader).

## The sound sets are not in the repository yet

The sets live in `plugins/slimphonic_piano/sounds/grand/`, `.../sounds/upright/` and `.../sounds/electric/`, read at run
time from beside the `.clap` (`<folder of the real piano.clap>/../sounds/`; a symlink in `~/.clap`
is resolved first). `.gitignore` keeps them out: they are committed only after they have been
listened to, since audio cannot be taken back out of the history. Without them the plugin loads,
plays silence and reports "Sound files missing: <path>" on the Status bar and on stderr.

The plugin is not yet listed among the app's bundled plugins, so to hear it today:

1. Put the sets in place (`sounds/grand/manifest.json`, `sounds/upright/manifest.json` and
   `sounds/electric/manifest.json` must exist; a copy of the builder's output folders is enough).
2. `mkdir -p ~/.clap && ln -sf "$PWD/plugins/slimphonic_piano/x86_64-unknown-linux-gnu/piano.clap" ~/.clap/piano.clap`
   (from the repository root; the app scans `~/.clap` and follows the link).
3. Start the app (or rescan in Manage plugins) and add "Slim Piano" from the Instruments tab.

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

Each set folder carries its own `README` and `LICENSE` (the grand and the upright also `CREDITS.txt`); the builder writes them from
`tools/piano_set_builder/texts/`.
