# Style guide & tips/tricks: egui panels + CLAP host work in Slimphonic

Not a feature plan — a reference for *how* to build/fix things in this
codebase. Update a section when a new class of mistake gets made and
fixed — that's the whole point. The sections now live next to the code
they are about, under their old numbers, so "StyleGuideAndTips section N"
still finds them through this index:

| § | Section | Now in |
|---|---|---|
| 1 | The recurring bug: unbounded-width layout frames | `docs/ui-lessons.md` |
| 2 | Measure, don't guess | `docs/ui-lessons.md` |
| 3 | Probes in the same frame need their own salt | `docs/ui-lessons.md` |
| 4 | Continuous UI state vs. quantized model state | `docs/ui-lessons.md` |
| 5 | Sizing a panel/window from its own real layout | `docs/ui-lessons.md` |
| 6 | Specific egui gotchas worth remembering | `docs/ui-lessons.md` |
| 7 | Reuse before building — the standing rule | `docs/ui-lessons.md` |
| 8 | Testing discipline for UI/layout code | `docs/ui-lessons.md` |
| 9 | Working in this repo generally | `CLAUDE.md` |
| 10 | Quick checklist for a new plugin's dedicated GUI panel | `docs/ui-lessons.md` |
| 11 | Hosting third-party CLAP plugins / real-time audio engine work (host side) | `src/clap_host/CLAUDE.md` |
| 11 | Hosting third-party CLAP plugins / real-time audio engine work (bundled-plugin side) | `plugins/CLAUDE.md` |
| 12 | Hand-rolling a COM/vtable ABI (VST3) | `src/vst3_host/CLAUDE.md` |
| 13 | Diagnosing a live-reported plugin-hosting segfault | `docs/plugin-hosting.md` |
| 14 | When a fix is "still broken" | `docs/ui-lessons.md` |
| 15 | DSP gain-staging and smoothing gotchas | `plugins/CLAUDE.md` |
| 16 | A method call inside `ui/tracks.rs`'s per-row loop needs the whole `&mut self` | `docs/ui-lessons.md` |
| 17 | A bare `return` inside the per-row closure | `docs/ui-lessons.md` |
| 18 | Rebuilding a plugin the host may have loaded | `plugins/CLAUDE.md` |
| 19 | A drag that starts on a click-only widget | `docs/ui-lessons.md` |
| 20 | Text, glyphs, scroll ids and drags | `docs/ui-lessons.md` |
| 21 | Editor windows for model objects | `docs/ui-lessons.md` |
| 22 | Dynamics-style panels | `docs/ui-lessons.md` |
| 23 | Bram's taste in editor panels (LFO-macher rounds) | `docs/ui-lessons.md` |
| 28 | Bram's taste in effect panels (Flanger and Phaser rounds) | `docs/ui-lessons.md` |
| 24 | Parallel summation stays bit-identical only with a fixed add order | `src/audio/CLAUDE.md` |
| 25 | The DAW look: one primitive, two families (pills, dropdowns, fields) | `src/ui/CLAUDE.md` |
| 26 | The elements of one line share one vertical centre | `src/ui/CLAUDE.md` |

A new section takes the next number and goes into the area file it is
about; add its row here.
