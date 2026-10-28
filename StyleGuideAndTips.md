# Style guide & tips/tricks: egui panels + CLAP host work in Slimphonic

Not a feature plan — a reference for *how* to build/fix things in this
codebase. Update a section when a new class of mistake gets made and
fixed — that's the whole point. The sections now live next to the code
they are about, under their old numbers, so "StyleGuideAndTips section N"
still finds them through this index:

| § | Section | Now in |
|---|---|---|
| 1 | The recurring bug: unbounded-width layout frames | `src/ui/CLAUDE.md` |
| 2 | Measure, don't guess | `src/ui/CLAUDE.md` |
| 3 | Probes in the same frame need their own salt | `src/ui/CLAUDE.md` |
| 4 | Continuous UI state vs. quantized model state | `src/ui/CLAUDE.md` |
| 5 | Sizing a panel/window from its own real layout | `src/ui/CLAUDE.md` |
| 6 | Specific egui gotchas worth remembering | `src/ui/CLAUDE.md` |
| 7 | Reuse before building — the standing rule | `src/ui/CLAUDE.md` |
| 8 | Testing discipline for UI/layout code | `src/ui/CLAUDE.md` |
| 9 | Working in this repo generally | `CLAUDE.md` |
| 10 | Quick checklist for a new plugin's dedicated GUI panel | `src/ui/CLAUDE.md` |
| 11 | Hosting third-party CLAP plugins / real-time audio engine work | `src/clap_host/CLAUDE.md (host side), plugins/CLAUDE.md (bundled-plugin side)` |
| 12 | Hand-rolling a COM/vtable ABI (VST3) | `src/vst3_host/CLAUDE.md` |
| 13 | Diagnosing a live-reported plugin-hosting segfault | `docs/plugin-hosting.md` |
| 14 | When a fix is "still broken" | `src/ui/CLAUDE.md` |
| 15 | DSP gain-staging and smoothing gotchas | `plugins/CLAUDE.md` |
| 16 | A method call inside `ui/tracks.rs`'s per-row loop needs the whole `&mut self` | `src/ui/CLAUDE.md` |
| 17 | A bare `return` inside the per-row closure | `src/ui/CLAUDE.md` |
| 18 | Rebuilding a plugin the host may have loaded | `plugins/CLAUDE.md` |
| 19 | A drag that starts on a click-only widget | `src/ui/CLAUDE.md` |
| 20 | Text, glyphs, scroll ids and drags | `src/ui/CLAUDE.md` |
| 21 | Editor windows for model objects | `src/ui/CLAUDE.md` |
| 22 | Dynamics-style panels | `src/ui/CLAUDE.md` |
| 23 | Bram's taste in editor panels (LFO-macher rounds) | `src/ui/CLAUDE.md` |
| 24 | Parallel summation stays bit-identical only with a fixed add order | `src/audio/CLAUDE.md` |
| 25 | The DAW look: one primitive, two families (pills, dropdowns, fields) | `src/ui/CLAUDE.md` |

A new section takes the next number and goes into the area file it is
about; add its row here.
