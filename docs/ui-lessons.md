# UI lessons (the long text)

The numbered lessons of `StyleGuideAndTips.md` that are about the GUI, moved out of
`src/ui/CLAUDE.md` so that file loads shorter. Not auto-loaded: `src/ui/CLAUDE.md`
has a one-line summary per lesson under "Lessons"; open the one you need here. Lesson 25
(the DAW look) stays in `src/ui/CLAUDE.md`.

## 1. The recurring bug: unbounded-width layout frames

This is the single most repeated mistake across three different panels
(TriWave's Osc cards, the generic ADSR cluster, and — worst — Delay's
entire panel on a first pass). Know it by name so it's recognized
immediately next time.

**The mechanism:** an egui layout that centers or right-aligns content
within a reference frame (`Layout::right_to_left`, `Layout::top_down(
Align::Center)`, or any layout using `Align::Center`/`Align::Max` on the
cross axis) "pretends" to fill whatever frame it's given if that frame
itself has no explicit width bound. If the *parent* `Ui` is itself
content-sized (`styled_pane`'s `fixed_width: None`, or any container
that just wraps its children), the "frame" ends up being the whole
window's available width — so the layout centers/right-aligns against
the *window edge*, not against its own content. The knob then visibly
drifts further right/center as the window is resized, and the
surrounding pane balloons to fill the row.

**Where this bit us:**
- `triadic_synth_ui`'s Osc cards, using the generic ADSR knob helper with a
  bare `ui.with_layout(Align::Center, ...)` — screenshots showed
  "Step"/"Fine" labels wrapping ("Ste"/"p") because the frame was far
  wider than intended, not because of an unrelated wrapping bug.
- Delay's very first panel version: every pane used `widgets::
  right_aligned_knob` (label beside knob, `Layout::right_to_left`)
  inside a content-sized (`fixed_width: None`) `styled_pane`. The user's
  report was exact and diagnostic: *"much, much too wide / even beyond
  window boundaries... some elements move further to the right with the
  window."* That sentence alone should trigger this diagnosis
  immediately in the future — it's the signature of this bug class.

**The fix, and the rule going forward:**
- `right_aligned_knob` (and anything else using `right_to_left`/
  `Align::Center` without its own bound) is **only safe inside a
  `styled_pane` given an explicit `fixed_width`** (e.g. TriWave's Mod/
  Unison column, `MOD_COLUMN_WIDTH`). Never pair it with `fixed_width:
  None`.
- The general-purpose fix is `labeled_knob_control_sized`
  (`ui/widgets/`): it allocates its own **exact-size child `Ui` up
  front** — `let desired = vec2(size.px() * width_factor,
  ui.available_height()); ui.allocate_ui_with_layout(desired, ...)` —
  so it self-bounds regardless of how wide a row it sits in. A
  content-sized pane wrapping several of these correctly measures the
  *sum* of self-bounded columns instead of one unbounded guess.
- When writing a new self-bounding widget, follow this exact shape:
  compute a `desired: Vec2` from real content needs, then
  `ui.allocate_ui_with_layout(desired, layout, |ui| { ... })`. Never
  `ui.with_layout(...)` directly on an unbounded `ui` when the layout
  uses centering/right-alignment.
- **Diagnostic shortcut**: if a user reports a pane/knob "too wide",
  "beyond the window", or "drifts right as the window resizes", check
  every `right_to_left`/`Align::Center` layout in that panel for a
  missing width bound before looking anywhere else.

- **Latest instance (2026-09-19):** wrapping an effect slot's parameter
  `ScrollArea` in a `ui.horizontal` (to put a hand-drawn scroll bar in a
  gutter on its left) handed the list an unbounded width, and every
  label-plus-knob row spread across the whole MIDI and audio effects pane.
  Reverted to the plain `ScrollArea` with egui's own bar on the right; a
  left-hand bar needs a bounded column (`allocate_ui_with_layout` with
  an explicit width), not a bare `horizontal`.

- **Same mechanism, a different widget (2026-09-23): `ui.vertical_
  centered` needs a *known* width to center against too**, exactly
  like `right_to_left`/`Align::Center` above. During `draw_triadic_
  synth_panel`'s own invisible width-measuring probe pass
  (`fixed_width: None`), the row's own width is unbounded, so centering
  a small vertical letter-strip (the Triadic Synth's oscillator-name column)
  inflated it to egui's own ~10,000pt headless-pass fallback,
  ballooning the whole row — caught immediately by this bug class's own
  regression tests (`measured_size_is_finite_and_sane`, `osc_row_does_
  not_balloon_in_an_ultra_wide_row`). Fixed the same way as every other
  instance here: allocate an *explicit* bounded-width column (measured
  via `layout_no_wrap`, section 2's own pattern) instead of relying on
  `vertical_centered`'s implicit one. Any `Align::Center`/`Align::Max`-
  based layout is a candidate for this bug, `vertical_centered` and
  `right_to_left` alike — the fix is always the same explicit bound.

## 2. Measure, don't guess

Every width/height constant in this codebase that matters for legibility
was, at some point, wrong when hand-typed and right after being
measured. Constants like `TIME_KNOB_WIDTH_FACTOR`, `FILTER_KNOB_WIDTH_
FACTOR`, `BAND_KNOB_WIDTH_FACTOR`, `SAMPLER_KNOB_WIDTH_FACTOR` all exist
because someone measured a real label's rendered width first.

**The probe pattern** (used repeatedly, safe to reuse verbatim):

```rust
let ctx = egui::Context::default();
let mut width = 0.0;
let _ = ctx.run(Default::default(), |ctx| {
    egui::CentralPanel::default().show(ctx, |ui| {
        width = ui.painter().layout_no_wrap(text.into(), egui::FontId::default(), egui::Color32::WHITE).size().x;
    });
});
```

Use this to pick a `width_factor` constant, then leave a comment citing
the *measured* number ("~55px measured") next to the constant — every
existing width-factor constant in this codebase does this; it's what
lets a future reader trust the number instead of re-measuring.

**Don't default a shared helper's width factor to "generously wide".**
An earlier version of `labeled_knob_control_sized` tried a single shared
constant "wide enough for everything" — this grew TriWave's own
headless-measured wrapper window out from under it, because TriWave's
`measure_panel_size` sizes the window to the *exact* layout pass, so any
slack anywhere shows up as visible extra window space. Every caller
picks its own factor from its own measured labels.

**"Measure, don't guess" applies to glyph *choice*, not just size.**
egui bundles a small, curated icon font (the same glyphs its own demo
widgets use — `⏹`/`▶`/`⏺` and similar), not full Unicode coverage. A
plausible-looking symbol picked from memory (a plain "●" for a record
dot, a geometric triangle for a metronome) can render as a missing-glyph
tofu box even though it's a perfectly normal character — this has
happened for real (the record-dot prefix on a bound Recording track's
name, `app_inputs.rs`). Before using a new icon glyph, check it with
`ctx.fonts(|f| f.has_glyph(&FontId::default(), c))` inside the same
`ctx.run(...)`-primed probe pattern above, the same way a width gets
measured before being trusted — `top_bar.rs`'s own
`transport_button_glyph_tests` is the reusable shape for this. Basic
musical notes (`♩♪♫♬`) and plain geometric shapes (`▲△▴`) are covered by DejaVu; transport
glyphs (`⏹⏵⏸⏺`) and every emoji pictograph are not (no fallback font: they draw as boxes,
and the transport buttons are painted) — don't assume either way without checking.

## 3. Probes in the same frame need their own salt

**The bug, freshly re-discovered this session:** any invisible
measurement probe (`ui.new_child(...).invisible()`, real layout, zero
paint) that runs in the *same frame* as the real draw pass must use a
different widget-id salt than the real draw. If it reuses the real
salt, the widget ids collide — same id allocated twice in one frame —
and egui's own debug painter draws a warning ("first use of widget
id", flame-graph-style squiggles) directly over the widget. This reads
to a user as a leftover debug overlay, not a duplicate-id bug: *"There
is something over the widget: flames and 'first use of widget id' -
seems like something for debug to me, remove."* It's not a stray debug
flag to strip out — it's a real signal that two widgets in the frame
share an id, and the actual fix is giving the probe pass its own salt.

**`compressor_ui.rs` and `transient_shaper_ui.rs` have the right convention** —
a `PROBE_SALT` constant added to the panel's
own `salt` before every probe call — but `delay_ui.rs`'s own Character-
height probe was written without it, reusing the bare `salt`, which is
exactly what produced this bug. Fixed by adding one `PROBE_SALT`
constant and applying `salt.wrapping_add(PROBE_SALT)` to *every* probe
in the file (height and width alike) — one offset is enough, since
different probes within the same pass already use different internal
suffix keys (`"time_l"` vs `"fb_l"` vs `"highcut"`).

**Rule going forward: any `ui.new_child(...).invisible()` measurement
probe inside a real (non-headless) frame must salt its ids differently
from the real draw.** A *fully separate* headless `egui::Context::
default()` (used by `measure_panel_size` and by tests) doesn't need
this — a different `Context` has its own id-collision tracking, so
reusing the same salt there is fine.

## 4. Continuous UI state vs. quantized model state

A knob that must visually turn smoothly while the value it *writes* is
quantized (Delay's Time knob in Sync mode: smooth drag, but the plugin
param snaps to one of 13 note divisions) needs **two separate values**,
not one:

- the knob's own **raw, continuous, never-rounded** position — this is
  what `knob_ui`/`knob_at_rect` reads and writes every frame
- a **derived, rounded** value computed *from* the raw one, written
  into the actual model/plugin param, never fed back into the knob

**Why this matters mechanically:** `knob_at_rect`'s drag math adds a
*per-frame* mouse delta onto whatever value it's handed — it's not
tracking an absolute cursor-to-value mapping. If you round that value
and feed the rounded result back in as next frame's starting point, the
knob's own position jumps between quantized steps instead of gliding,
because each frame's "start" is itself already snapped. This is subtle
because it *looks* plausible in isolation and only shows up as visibly
wrong once you actually drag it — the earlier `time_knob` version passed
`cargo test`/`clippy` cleanly and still had this bug; it took the user
actually dragging the knob to catch it. **A round-trip through a model
value is not enough validation for a drag widget — actually drag it, or
write a test that simulates two frames in the same `egui::Context` and
checks the raw value didn't move.**

**The fix pattern is now one shared widget: `widgets::knob_control_ui`**
(the only way a knob should be bound to an `EffectControl` — it also
carries the touch/user-controlled hooks automation needs). Hand it a
stepped `KnobFormat` (`StepLabels`/`Steps`, `KnobFormat::is_stepped`)
and it becomes a stepped knob: the raw, never-rounded position lives in
`ui.memory` under `id.with("stepped_raw")` and runs over `[min, max + 1)`,
the control receives the raw position **rounded down**, so every whole
step owns an equal share of the arc (five values: `1.0..6.0`, each a
fifth of the turn). Don't hand-roll this again (the Delay's Sync knob,
the EQ's Type/Slope and the synth's Voices/Coarse all go through it),
and never "snap" a control after drawing a plain knob for it — that
re-seeds the drag from the snapped value every frame and the knob
stops turning (the EQ's Type knob shipped that way for one round).

The old "raw doesn't resync from an external write" limitation is gone:
the widget re-seeds its raw position mid-step whenever the control's
step differs from the raw position's, which can't be the case mid-drag
because the control then holds the knob's own last write.

## 5. Sizing a panel/window from its own real layout

Two related patterns, both established by `triadic_synth_ui.rs` first and
reused since:

**A. Height/width-matching between panes** (e.g. "make the Output pane
just as tall as the Character pane" or "align Output directly under
Filter"): run an invisible probe pass of the *reference* pane(s) first,
read the real `Rect` back, then pass that as a `fixed_width`/`min_height`
into the pane(s) that need to match. Don't hand-type a number — it will
drift the moment the reference pane's own content changes. If a real
draw and a probe need to share the exact same content function (not
just the same size), extract that content into its own `_contents`
function so both call sites run identically instead of risking two
copies drifting apart (`triadic_synth_ui`'s `unison_contents`/`envelope_
contents`, `delay_ui`'s `character_contents`).

**B. Sizing the wrapper window itself**: don't hand-type a window size
guess in `effects_ui.rs`'s `draw_effect_editor_window` — it drifts the
moment the panel's own content changes (this happened twice: TriWave's
window used to be a guess before `measure_panel_size` existed, and
Delay's `[560.0, 330.0 + WRAPPER_BAR_HEIGHT]` guess drifted wide once
the panel's own knobs were tuned narrower). Instead:
1. Have the panel's draw function return its own real, measured
   `egui::Vec2` size (the union of everything drawn — usually
   `ScrollArea::both().show(...).content_size`, not `ui`'s available
   space, which is normally larger than the panel's natural footprint).
2. Add a `measure_panel_size()` function that lays the panel out once
   inside a throwaway headless `egui::Context::default()` — against a
   synthetic/probe control set if the panel doesn't strictly need a real
   plugin instance to lay out (`delay_ui::probe_controls`) — and caches
   the result in a `static OnceLock`, since the layout only depends on
   which named controls exist, not their values.
3. Add a small safety margin (`MEASURED_SIZE_SAFETY_MARGIN`, `4.0px` in
   both `triadic_synth_ui` and `delay_ui`) — egui's layout has a little
   float-rounding slack frame to frame, and a window sized to the
   *exact* measured content can come up a fraction of a pixel short
   later and trigger `ScrollArea::both()`'s own scrollbars.
4. Call this from `effects_ui.rs`'s size-decision `if`/`else` chain
   instead of a literal array.
5. **Add `2.0 * CENTRAL_PANEL_MARGIN` to both axes of the result before
   handing it to `with_inner_size`.** `measure_panel_size`'s own probe
   lays the panel out *inside* an `egui::CentralPanel::default()`, same
   as the real window's own central panel — so the measured size is
   already net of that panel's default inner margin, not gross of it.
   Passing it straight through lets the real window's own `CentralPanel`
   inset the content a *second* time, silently shrinking the usable area
   by `2 * CENTRAL_PANEL_MARGIN` per axis versus what was measured. This
   is a genuinely easy step to forget — it was missed once for TriWave
   (symptom: *"still missing a dozen-odd pixels, in both directions, no
   matter how much margin I add inside the panel itself"*) and then
   missed *again* for Delay's own first `measure_panel_size` pass
   (symptom: *"roughly 12 pixels too small and too low on opening"*) —
   worth double-checking explicitly any time a new panel gets this
   treatment, not just trusting that copying `measure_panel_size`'s
   shape also copied this part. `wrapper_size_for_native` (the sibling
   path for a plugin's own native `clap.gui` size) needs the identical
   add-back, for the identical reason — check both when adding a third.
6. **A panel with an `egui::Grid` needs every pass of the probe frame.**
   `ctx.run` runs the frame again when a widget asks for a second pass,
   and a `Grid` sizes its columns on that second pass; the first comes
   out narrower. `panel_probe::probe_frame`/`PerScale::measure` draw only the
   first pass (their closure is `FnOnce`), so the Drum Kit's pad grid
   measured 65 px short there. Measure such a panel in a `ctx.run` whose
   closure draws on every pass and keeps the last size
   (`drumkit_ui::measure_panel_size`), and test the measured size against
   a real frame's rect.

## 6. Specific egui gotchas worth remembering

- **`egui::Grid`'s default `min_col_width`** is `ui.spacing().interact_
  size.x` (~40px in this app's style), not the cell's own content
  width. A 24px icon button in a `Grid` cell silently gets padded out
  well past the `spacing()` gap you actually configured. Fix: pin
  `min_col_width` explicitly to the real content width
  (`Grid::new(...).min_col_width(24.0)`).
- **`Layout::bottom_up` measurably over-reports its own height** in
  this egui version — confirmed via a headless probe: a 20px budget
  came back reporting 30px used, a 48px budget came back as 58px (a
  fixed ~10px overshoot). This is what made `triadic_synth_ui`'s Mod/Envelope
  panes grow taller than the Osc card they were meant to match. Don't
  use `bottom_up` to bottom-align a single child; use `push_to_floor`
  (`ui/widgets/`) instead — a plain `ui.add_space(gap)` ahead of an
  ordinary top-down child, which only ever reports space actually used.
- **`bottom_up` flips add order.** If you do need it, the *last* thing
  added ends up visually lowest — write child rows in reverse of how
  you want them to read top-to-bottom (`triadic_synth_ui.rs`'s
  `bottom_up` block carries a comment on this).
- **Child `Ui`s inherit the parent's `Style` (including
  `spacing_mut().item_spacing`)** at the point `new_child`/`allocate_ui_
  with_layout` is called — set spacing on the parent *before* creating
  children that should inherit it, not after.
- **`styled_pane` returns `(egui::Rect, R)`** — the pane's own real
  outer bounding rect (background + margin) plus whatever its content
  closure returned. Read the rect back directly for measurement rather
  than re-deriving pane bounds a second way.
- **A `styled_pane`'s content `Ui` inherits the *layout direction* of
  whichever `Ui` built it — never resets to a fresh top-down default.**
  `styled_pane` builds its content via `ui.new_child(UiBuilder::new().
  max_rect(inner_rect))`, and `UiBuilder::layout`'s own doc comment says
  it plainly: "Will otherwise be inherited from the parent." Call
  `styled_pane` from inside a `ui.horizontal(|ui| { pane_a; pane_b; })`
  row (`drumkit_ui.rs`'s 3-column layout: pad grid + two side panes) and
  every widget inside that pane's own closure — title, separator, knob
  rows — silently lays out left-to-right instead of stacking, unless
  you wrap the whole closure body in `ui.vertical(|ui| { ... })` first
  to force it back. The visible symptom is distinctive: a title reads
  vertically centered next to what looks like a stray *vertical* rule
  (that's `ui.separator()` drawing itself sideways, since a horizontal-
  layout `Ui` makes a separator draw as a vertical line, not the
  horizontal one you'd expect), and multiple label+knob rows land side
  by side on one line instead of stacking as a list. `triadic_synth_
  ui.rs`'s own `styled_pane` calls already wrap every one of their
  closures in `ui.vertical` for exactly this reason (e.g. `unison_
  contents` starts with `ui.vertical(|ui| { ui.strong("Unison"); ... })`)
  — copy that shape for any new pane built from inside a horizontal row,
  don't assume a fresh child `Ui` defaults to vertical stacking.
- **Ctrl+C/Ctrl+X/Ctrl+V never arrive as `Key::C`/`X`/`V` presses.**
  `egui-winit`'s own keyboard handler (`on_keyboard_input`) recognizes
  those combinations at the raw OS-event layer and pushes `egui::Event::
  Copy`/`Cut`/`Paste(text)` instead, `return`-ing before the plain `Key`
  event would otherwise be pushed — so `ctrl && i.key_pressed(egui::
  Key::C)` (or `X`/`V`) can never be true, on any platform, no matter
  what has focus. This was a real, reported bug: the piano roll's copy/
  cut/paste shortcuts did nothing at all, silently, because they were
  written exactly that way. Detect these via `i.events.iter().any(|e|
  matches!(e, egui::Event::Copy))` (`Cut`, `Paste(_)`) instead — and if
  you're wiring a *new* clipboard-like shortcut, grep for `Key::C`/`Key::
  X`/`Key::V` first to make sure you're not repeating this. `Event::
  Paste`'s own payload is the OS text clipboard's contents; a feature
  with its own internal, non-text clipboard (the piano roll's own note
  clipboard lives in `ui.ctx()` memory) only needs the event's presence,
  not its string. A regression test for this needs to drive the real
  `ui.input()` wiring, not just the pure mutation function behind it —
  `piano_roll.rs`'s `ctrl_c_then_ctrl_v_copies_and_pastes_a_selected_
  note_through_real_input_events` runs the actual `draw_panel` through
  `egui::Context::run` with an injected `RawInput { events: vec![egui::
  Event::Copy], .. }`, since a test that only calls `paste_notes`
  directly (bypassing `ui.input()` entirely) is exactly the kind of test
  that let this bug ship unnoticed in the first place.
- **`egui::ComboBox`'s own dropdown popup hardcodes `Order::Foreground`,
  with no public override** (confirmed by reading egui's own source —
  no builder method touches it). This clashes with any dialog drawn at
  a *higher* order: `dialog_popup_with` moved to `Order::Tooltip`
  earlier this session (to win against the Mixer's own routing-cable
  painter, itself `Order::Foreground`), and a `ComboBox` nested *inside*
  one of those dialogs then rendered its own dropdown list *underneath*
  the dialog's surface instead of above it — a click meant for a
  dropdown option fell through to whatever was actually on top,
  unusable, and read as "the whole dialog closes itself" (two
  independent live reports, weeks apart: the Root note/Scale picker,
  then the Save-preset dialog's Category field). **Rule: never nest a
  plain `egui::ComboBox` inside a `dialog_popup_with` popup.** Use an
  inline `selectable_label` row or grid instead (`scale_keyboard_
  picker_button`'s own scale list, `triadic_synth_ui.rs`'s Category
  picker) — no second, separately-ordered popup surface to ever
  misorder against the dialog itself.
- **`Ui::scroll_with_delta` queues onto `PassState::scroll_delta`, a
  single value shared by *every* `ScrollArea` in the whole frame, not a
  per-`ScrollArea` channel** — confirmed by reading `scroll_area.rs`'s
  own `Prepared::end`, which unconditionally `take()`s it "to avoid
  leaking to other scroll areas." That guarantee only holds if exactly
  one `ScrollArea` reads it per frame: if the intended target contains
  *nested* child `ScrollArea`s (the Effects pane's own per-slot
  parameter-list scroller, nested inside the row's outer horizontal
  scroller, which holds the MIDI and the audio group alike), whichever one's own `end()` runs first drains the whole
  value — for a nested area, that's always the *inner* one, since it
  finishes before its own parent does. A middle-drag meant to pan the
  outer row instead silently vanished into the first slot's own
  vertical scroll (which genuinely applied it, just on the wrong axis/
  area) — the outer row never panned at all. **Fix: write directly into
  the target `ScrollArea`'s own persisted offset**
  (`egui::scroll_area::State::load`/`.store`, or its
  `.horizontal_scroll_offset()`/`.vertical_scroll_offset()` builder
  methods) instead of `scroll_with_delta`, any time a nested
  `ScrollArea` is anywhere in play.
- **`Response::dragged()`/`.drag_started()`, and `is_pointer_button_
  down_on()` alongside them, are button-agnostic by default** — the
  `dragged`/`drag_started` doc comments say so plainly ("to find out
  which button(s), use `dragged_by`"), and `is_pointer_button_down_on`
  doesn't even have a "_by" sibling to reach for. Easy to forget either
  way, since a widget's *primary*-button behavior is usually the only
  thing exercised during development. This produced four independent,
  live-reported bugs in one session, once the pattern was recognized it
  kept turning up: a MIDI and audio effects slot picked up and reordered on
  a *middle*-mouse pan gesture, a Tracks-pane clip did the same, then
  the track reorder handle, then the name-button long-press-to-rename
  check (which needed the primary button's own global down-state as a
  stand-in, since no `_by` variant exists to check against directly).
  **Rule: any drag- or press-classification code sitting in a screen
  area that also has a middle-mouse pan gesture must scope every
  `.dragged()`/`.drag_started()`/`is_pointer_button_down_on()` call to
  the primary button explicitly** — scoping only the cursor-icon check,
  or only the drag-start memory write, and missing a later plain
  `.dragged()` read of the same gesture, leaves the bug half-fixed.
- **Two silent repaint loops.** (a) Every `send_viewport_cmd`/
  `send_viewport_cmd_to` also requests an immediate repaint of that
  viewport, so a command sent every frame (the main window's `Title`,
  a wrapper's `Visible`) keeps the whole app repainting at the
  display's full rate, 240 Hz on Bram's laptop, forever. Send a
  viewport command only when its value changes (`sent_window_title`). (b) `request_repaint_after(d)`
  is brought forward by the viewport's predicted frame time (about
  17 ms), so any `d` below that is an immediate repaint: the plugin
  wrapper's old fixed 16 ms "service the timers" request was a loop at
  the display rate. For a frame at a real time, add `predicted_dt`
  back (`pace::repaint_delay_for`). Something that moves asks
  `pace::keep_moving`, never `request_repaint()` in a loop: one immediate
  request sets the whole window's rate. An idle app draws nothing: what happens off the GUI
  thread wakes it through `gui_wake::wake()`, nothing polls on frames. To find what keeps a window
  repainting, `ctx.repaint_causes()` names the file and line of every
  request (only those; a viewport command's shows egui's own
  `context.rs`).
- **A new window of ours is created visible**, its size and place in the builder (an editor through
  `WindowPlacements::place`, a dialog through `place_dialog_in_main_window`); one that may not show
  yet is created later. Never `with_visible(false)` to show it later: our windows went white on
  Windows. The rule in full: `WindowPlacements::place`'s comment.

## 7. Reuse before building — the standing rule

Per the user's own explicit instruction pattern this session ("first
check what you can reuse, make that part of our library or
functionality, and then start building") and the saved memory rule
"grep the modeled-after panel + `widgets/`/`timeline.rs` first;
extract, don't reimplement":

- Before writing a new panel (a new plugin's GUI, a new effect), grep
  the panel it's visually modeled after (usually `triadic_synth_ui.rs`, the
  most mature one) and `ui/widgets/` for anything already built —
  `styled_pane`, `pill_button`/`control_pill_row` (`pill_row` for a plain
  lit-index row), `knob_ui`/`labeled_knob_
  control_sized`, `push_to_floor`, `KnobSize`/`KnobFormat`. Don't
  hand-roll a second gradient box, a second pill toggle, a second knob
  painter.
- If a widget/behavior is genuinely needed by a *second* panel and
  currently lives private inside the first panel's own file, that's the
  trigger to **extract it into `widgets/`** (as `pub(crate)`), not
  copy-paste it. This happened concretely: `styled_pane`/`pill_button`/
  `control_pill_row`/`right_aligned_knob`/`push_to_floor` and their spacing
  constants were pulled out of `triadic_synth_ui.rs` into `widgets/`
  specifically so `delay_ui.rs` could reuse them instead of duplicating.
- Same principle one level up: a genuinely reusable *DSP* building
  block (not just UI) gets its own small crate under `crates/`, not a
  module living inside one plugin. `crates/mix_law` (the dry/wet
  "spillover" blend law) exists as its own crate specifically so *the
  next* effect's Mix knob reuses the identical curve instead of a
  second hand-rolled crossfade — same shape as `crates/biquad`/
  `crates/resampling`/`crates/clap_abi`.
- A widget/behavior shared by more than one panel belongs in a shared
  function — this is also stated directly in `CLAUDE.md`'s own
  "Established conventions" section; it isn't new guidance, just
  repeatedly the actual mistake to avoid.

- **A popup that picks one item goes through `widgets::picker_popup`**,
  never a bare `egui::Popup`: the bare popup draws its items as
  framed grey buttons ("many grey pills"), while an egui *menu* draws
  flat full-width entries — the look the user liked on the "Change
  Instrument" submenu. `picker_popup` applies egui's own (private) menu
  style inside a `widgets::popup_below`, so "+ Add", the effect
  chain's "+" and an Automation track's connect list all read the same.
- **Buttons, toggles, dropdowns and input fields are the DAW look's widgets**, never
  stock egui ones: lesson 25 has which widget for which job and the audit tests.
- **A tab row is `widgets::tab_strip`**, one call per row (never a tab
  button per tab: the baseline is the strip's).
  The Parametric EQ's "Display: Curve / Histogram / Heatmap" row stays
  `selectable_label`s on purpose: it is a view switch inside the
  analyzer's toolbar, beside its toggles, with no content pane opening
  under it for a tab to join.
- **A widget that is off is inactive, not disabled** (Bram, 2026-10-18):
  `widgets::widget_state_scope(ui, WidgetState::active_if(..), ..)`, or
  `titled_pane_in_state` for a whole pane, never `add_enabled_ui` (a test forbids it; escape `// not inactive: <why>`; `widget_state_scope_why` puts a reason on the cover), whose
  fade dims every colour toward the background. Inactive is exactly a
  bypassed effect slot's look (`inactive_look`, which `effects_ui::slot_look`
  also reads): the accent in `selection.bg_fill` becomes the text colour
  (knob arcs, curves), every text the weak grey
  (`override_text_color`, which also dims the knob outline), a heading's
  title that grey and its rule the pane-border grey. Beyond the slot's
  look, a pane's left edge is `InactiveLook::edge` (the pane fill a tad
  lighter), a selected pill that grey with the plain text grey, an
  unselected one `InactiveLook::pill` (the pane a little darker, not the
  black `extreme_bg_color`), so nothing inert stands out. The scope covers its
  content with one click-and-drag area, so nothing in it is clicked,
  dragged or hovered; a widget reading raw `ui.input` asks
  `takes_raw_input` (the knob's right-click does). The cover's id is the
  scope's `unique_id`: `ui.id()` is the same for sibling scopes, and two
  covers sharing it clash and let clicks through. Inactive today: the
  EQ's Gain knob for a
  band type without gain, the Drum Kit's next-choke-group square
  until it can start a group, and the Luthier's unplaced string pills,
  its "-"/"+" at the fewest/most, a greyed pane's per-string rows and
  the Top view's full chips, and the Sampler's envelope cluster (Envelope
  off), Root (Key track off) and loop controls and markers (Loop Off).
- **Every pill, button or toggle is painted by one core**, `widgets::pill_core`, in one
  of two `PillStyle`s (DAW chrome, plugin PANEL): lesson 25.
- **A step row's gestures are fixed, the one exception to the control scheme**
  (`widgets::step_row`, the Schrittmacher and the Groovebox): Shift + drag is a step's
  pitch (up/down) or pan (left/right), Shift + click resets both, whatever the scheme's
  modifiers mean elsewhere, because a step has no fine mode, copy or selection for them to
  mean. The Control scheme dialog's `describe` does not cover them; the Groovebox's F1 list
  names them as fixed.
- **Every audio-frequency knob uses `KnobFormat::Frequency`**, never
  `Raw { suffix: " Hz" }`: equal rotation per octave (20 Hz..20 kHz is
  ten octaves at a tenth of a turn each), Hz/kHz display, "2.5k" typed
  entry. A linear Hz knob spends 99% of its travel above 200 Hz. Rates
  (LFO/Mod Rate, sub-audio) and percent "damping amounts" aren't
  frequency selectors and stay as they are.

## 8. Testing discipline for UI/layout code

- **Prefer a pure-function extraction over a pixel-integration test**
  when the thing being verified is really arithmetic (e.g. "Character's
  width = Time+Feedback+gap"). `delay_ui::row_two_widths` exists
  specifically so the column-alignment math has a direct, deterministic
  unit test instead of a brittle test that re-lays-out the whole panel
  and measures pixels — and so a future change to that arithmetic can't
  accidentally test against its own (possibly wrong) re-derivation
  inside the test.
- **A regression test that simulates dragging should reuse the *same*
  `egui::Context` across multiple `ctx.run` calls** if it needs to prove
  state survives between frames (e.g. the continuous-position memory
  test) — a fresh `Context::default()` per iteration has empty memory
  each time and can't catch a frame-to-frame regression.
- **When you change a parameter's default value, immediately re-run the
  full test suite, not just the file you touched.** Changing `PARAM_
  SYNC`'s default from `0.0` to `1.0` silently broke four *existing*
  tests that set `PARAM_TIME_L_MS` without also setting `PARAM_SYNC`,
  because they'd been implicitly relying on the old default to mean
  Free mode. This class of bug is invisible from reading the diff of
  the file you actually changed.
- **Distinguish a wrong test from a wrong product** before "fixing"
  either. `mix_at_50_percent_...` initially asserted an absolute
  `wet_peak > 0.9` and measured `0.68803144` — this looked like a
  mix-law bug but was actually correct, physically-real filter smearing
  of a broadband impulse through the (wide-open, but still real)
  Low Cut/High Cut chain. The fix was comparing the 50% peak
  *relative to* the 0%/100% extremes (which share the identical filter
  chain), not lowering the threshold or "fixing" the DSP. When a test
  fails, ask whether the *expectation* or the *implementation* is wrong
  before changing either.
- **`cargo build --quiet && cargo test --quiet && cargo clippy --quiet
  --all-targets` clean, plus a runtime smoke test, is the actual
  definition of "done"** for any change in this codebase (`CLAUDE.md`'s
  own stated convention) — not "it compiles" and not "the specific test
  I was thinking about passes." A layout bug, an id-collision bug, and
  a stale-default bug were all things that passed a narrow check and
  failed a broad one.
- **A test that needs a modifier key (Shift/Ctrl/Alt) held during a
  simulated click must set it on `egui::RawInput`'s own top-level
  `modifiers` field, not (only) on the individual `Event::PointerButton`/
  `Event::Key`'s own `modifiers` field.** `ui.input(|i| i.modifiers)`
  reads the top-level one; a per-event `modifiers` is that event's own
  record and isn't what a widget's interaction code actually checks. A
  shift-click test that only set the event's own field silently read as
  a *plain* click every time — `drumkit_ui.rs`'s `pad_rename_tests`
  caught this only because its "plain click must not rename" negative
  test would otherwise have passed for the wrong reason (clicks not
  registering as shift-clicks at all, not "correctly ignored").
- **A simulated click (press then release) needs its press and release
  on two separate `ctx.run` frames, not both `Event::PointerButton`s in
  one `RawInput.events` list.** A same-frame press+release does not
  reliably produce `Response::clicked() == true` in this egui version;
  splitting them into consecutive frames (matching how a real gesture
  actually arrives) does.
- **Testing a channel-wide state change (a CC/pitch-bend-style value,
  not per-note) needs two separately-configured track instances, not
  two sequential renders on one.** A single voice's own phase/envelope
  keeps evolving between `render_for_test` calls on the same track, so
  two sequential blocks will differ from each other regardless of
  whether the state change under test does anything at all — a test
  shaped to pass even if the feature were never wired up, proving
  nothing. `triadic_synth_mod_wheel_toggle_scales_modulation_by_the_
  wheel` (`app_tracks.rs`) configures two identical fresh notes on two
  separate track instances, differing only in the one CC value under
  test, *before* either one's first render — isolating the one real
  variable. The same reasoning applies to any plugin-wide (not
  per-voice) state: pitch bend, mod wheel, aftertouch, sustain pedal.

## 10. Quick checklist for a new plugin's dedicated GUI panel

1. Grep the most similar existing panel (usually `triadic_synth_ui.rs`) and
   `ui/widgets/` first — reuse `styled_pane`, `control_pill_row`, `knob_ui`/
   `labeled_knob_control_sized`, `KnobSize`/`KnobFormat` rather than
   reinventing them.
2. For every knob/label width, measure the real text first (headless
   `layout_no_wrap` probe) before picking a `width_factor` constant;
   leave the measured number in a comment.
3. Never pair `right_to_left`/`Align::Center` layouts with a content-
   sized (`fixed_width: None`) parent — use `labeled_knob_control_sized`
   or an equivalent self-bounding `allocate_ui_with_layout` pattern.
4. Any invisible same-frame measurement probe gets its own salt offset
   (`PROBE_SALT`-style), never the real draw's own salt.
5. If a knob needs to look continuous but write a quantized value, keep
   the continuous position in `ui.memory()` and only round the
   *derived* value written to the model — never round the value fed
   back into the knob itself.
6. Size the wrapper window from the panel's own real, measured layout
   (`measure_panel_size`, `OnceLock`-cached, `+4px` safety margin) —
   not a hand-typed guess — wired into `effects_ui.rs`'s size `if`/
   `else` chain.
7. Lay it out to Bram's taste from the first draft (section 23): rows edge to
   edge with the main display, panes in a row one height and none resizing
   with a mode (a pane with its own on/off puts the switch in the heading:
   `titled_pane_with_switch`), matching knobs in matching columns, pills that hug their
   labels, no control he would rarely touch.
8. Before calling it done: `cargo build --quiet`, `cargo test --quiet`,
   `cargo clippy --quiet --all-targets`, and a redirected `SLIMPHONIC_SMOKE=1 timeout 30
   cargo run --release --quiet` smoke test, all clean.
9. State the window's resize fact (`PanelResize`: Fixed, Width or Both) next to the panel's
   size, in `dedicated_effect_window_size` or the instrument size match.

## 14. When a fix is "still broken" — the next report is new evidence, not a restatement

From the Delay Sync-mode "spring effect" distortion — two real,
independently-valid fixes landed and were *kept*, and neither was the
actual bug.

- Rate-limiting the Sync-mode time smoother's slew and compensating
  Drive's makeup gain were both genuine, correct fixes for real,
  separate issues — but the user's very next report ("Sorry, still
  broken... it seems to be only there if the GUI is shown; then small
  'spring effect' distortions become audible") proved neither was the
  root cause of the distortion they'd originally reported. **Don't
  read a "still broken" after a real fix as proof the fix was wrong —
  read the user's new, more specific wording as new diagnostic
  evidence and keep investigating.** The precise phrases here — "only
  if I move the knobs," later refined to "only if the GUI is shown" —
  were what actually pinned the bug down; a vaguer restatement would
  have been much harder to act on.
- **The actual bug**: `delay_ui.rs`'s invisible size-measurement probe
  (see section 5's own "measure, don't guess" pattern) was handed the
  *real*, audio-thread-shared `EffectControl` slice instead of the
  existing `probe_controls()` synthetic fixture. Because the Sync-mode
  Time knob keeps a persistent, `ui.memory()`-cached "raw" position
  (section 4's continuous-vs-quantized pattern, deliberately never
  re-synced after its first seed), the probe's own *separately-salted*
  copy of that cache froze at whatever value existed on the panel's
  very first draw — and then wrote that stale value back into the
  *real* shared atomic on every single subsequent frame, immediately
  before the real draw pass (later in the same frame) corrected it
  back. Net effect: a continuous, sub-frame flicker on a real,
  audio-thread-read parameter — audible as periodic zipper noise, only
  while the panel was actually open, invisible to any single-frame
  screenshot or synchronous test. This matches the user's report
  exactly once you already know the mechanism, and not remotely
  obviously beforehand.
- **Rule going forward: a measurement probe must never be handed real,
  live model/shared state — always a throwaway/synthetic fixture
  (`probe_controls()`-style), even when the probe "only measures
  size" and looks read-only.** A probe can still mutate real state as
  a side effect of drawing widgets that happen to cache something in
  `ui.memory()`, purely because it was handed the real data to draw in
  the first place. Any panel using the section-5 probe pattern is
  worth a quick grep for this specifically: does the probe call site
  pass `c` (real controls) or a fixture?
- **This class of bug is real but not worth chasing with a new
  regression test.** It's only observable via GUI-open, timing-
  dependent behavior between two draw passes in one frame — no
  single-frame unit test can see it. Once the fix makes the probe
  provably have *zero* access to the real shared state (no
  `Arc<AtomicF32>` in scope at all, not just "currently unused"), that
  is the correctness proof; don't invent a fragile timing-based test
  to "cover" it.

## 16. A method call inside the Tracks pane's row loop (`ui/tracks.rs`, `ui/tracks/row.rs`) always needs the whole `&mut self`, even when a field write right next to it doesn't

The Tracks pane's row loop (`for (i, track) in self.tracks.iter_mut().
enumerate() { ... }`) holds a live mutable borrow of `self.tracks` for
the whole loop body. Rust 2021's disjoint closure capture lets a
closure *literal* inside that body — `|| { self.some_field =
Some(i); ... }`, passed straight to `draw_track_context_menu` — borrow
only the specific `self` fields it writes, which don't overlap `self.tracks` and so compile fine
right next to `track: &mut Track` from the same loop. A *method* call
written the same way — `self.refresh_input_sources()` — does not get
this treatment: a method always needs `&mut self` as a whole, which
conflicts with the loop's own borrow of `self.tracks` regardless of
what the method's body actually touches. The fix used throughout this
pane already (the deferred `TracksPaneActions` in
`ui/tracks/actions.rs`): never call a `&mut self` method from inside
the row loop; set a plain local flag/`Option` instead and apply it in
one pass after the loop ends. Recognize the error by its shape, not
just its text: `cannot borrow *self as mutable more than once at a
time`, with the *first* borrow pointing at the `for` loop's own `.iter_
mut()` and the *second* at a method call several hundred lines lower,
inside what looks like an ordinary closure. Swapping the method call
for a direct field write, if the method is a one-liner, also works,
but only if every field it reads/writes is truly disjoint from
`self.tracks` — the deferred-flag pattern is the safe default.

## 17. A bare `return` inside the per-row closure skips the rest of that row's own UI, not just the current `if`

While adding the automation lane's point-drag priority check (Part B of
`20260919.WaveformLodAndInlineAutomation`) to the `lane_response.drag_
started()` block, an early draft short-circuited the "priority 1 already
won, skip the generic edge/body classifier" case with a bare `return;`
inside that `if`. It compiled fine — the surrounding code is itself a
closure body (the per-row rendering closure passed to whatever lays out
one track's row), so `return` is perfectly legal Rust there — but its
effect is to bail out of the *entire rest of that row*: `draw_lane`, the
live-take overlay, everything after the drag-handling block for that
track, silently never runs for the row where the drag started. Nothing
panics and nothing warns; the symptom would have been "the row you're
dragging on flickers/vanishes mid-drag," easy to misdiagnose as an egui
layout or state bug rather than stray control flow. The fix: never
`return` out of a mid-row conditional to skip "the rest of this branch"
— wrap the code that should still run in its own `if`/`else` (as
`ui/tracks.rs`'s `drag_started` handling now does: `if point_press.is_
none() { /* generic classifier */ } else { /* just record no resize
state */ }`) so control always falls back out to the row's own
remaining code.

## 19. A drag that starts on a click-only widget goes to the drag-sensing widget under it

egui gives a drag to whatever widget under the press senses drags. A
button that senses only clicks (Mute, Solo) does not stop it: once the
track row's background was made drag-sensing (so a track drags by its
body, grouping chunk 1b), a drag that began on Mute moved the whole
track. When you make a large area drag-sensing, give every click-only
control on top of it its own drag sense and ignore the drag there (the
"drag guard" on Mute/Solo in `ui/tracks/row.rs`), and test it with a
real drag (`a_drag_starting_on_mute_does_not_move_the_track`). The same
rule makes the name button carry its own drag sense: that way its
drag is never read as a click, so it never starts a rename.

## 20. Text, glyphs, scroll ids and drags: lessons from the 2026-10-09 visual pass

**Measure with `fonts::context()`.** A headless `egui::Context::default()`
measures egui's own face at its own sizes, and a glyph's advance snaps to
a whole physical pixel, so the same text is a few points wider at 1.5
than at 1.0. `fonts::context()` has the app's fonts and text sizes at the
window's scale (`set_probe_pixels_per_point`, set every frame), so panel
probes, width tests and `wrapper_window_size` inputs see what the window
will draw. The wrapper sizes (W14) and the Luthier panel budget were each
wrong until their probes ran in it.

**The breathing-room rule.** The face is tight, so every tab, pill and
button adds `fonts::text_breathing_room` (two measured spaces) either
side of its label *on top of* its own padding; egui buttons get it
through `sync_button_padding`, which sets `spacing.button_padding`. Tabs
may squeeze to one space at narrow widths, no further. Never type a
pixel padding for a label: use the measured value.

**Glyphs come from `ui/icons.rs` only.** One named `&str` constant per
glyph; `every_icon_renders_with_the_apps_fonts` checks each against
`fonts::font_definitions()` (a missing glyph draws as a box, as undo/redo
and the folds once did), and `no_glyph_literal_outside_icons_rs` fails if
another file in `src/ui` spells one. To add one: pick a character the
fonts have (run the test), add the constant with a one-line doc of where
it is used, use it at the site. A symbol that is not a text glyph is
painted, like `paint_metronome`, `paint_power` and `paint_broom`; inside a
text label it goes over an em-space slot constant (`BROOM_SLOT`,
`TOOL_PILL_SLOT`). A new line-art glyph draws with `icons::line_art_stroke`
(0.075 of its side): Bram found the power symbol's first 0.1 too heavy.

**A `ScrollArea`'s persisted id is not its salt.** `id_salt(x)` wraps `x`
in `egui::Id::new` before `ui.make_persistent_id`, so code that reads or
writes the area's state by id (the effects row's middle-drag pan) must do
`ui.make_persistent_id(egui::Id::new(salt))`; using the raw salt finds
nothing and the offset snaps back every frame. Test it by driving the
gesture over several frames and asserting the offset.

**A drag cannot start in a secondary OS viewport.** X11's implicit grab
keeps the pointer events with the window that got the press, and egui's
drag threshold needs motion across frames, so a draggable placed in a
second viewport (the Web inspector) never starts. Put draggables in the
main window (the Web tab's per-plugin chips sit under the row for this
reason).

## 21. Editor windows for model objects: lessons from the Schrittmacher (G2/G4)

**`ui.min_rect()` under a `CentralPanel` is the whole panel.** A probe
that draws a panel and reads `ui.min_rect()` gets the window's panel
rect, not the content's, and sizes the window to itself forever. Draw
the content in a scoped child and measure that: `PanelOutput.size`
carries the scope's rect, and the window sizes from it (section 5).

**A panel drawn in a viewport loop that holds `iter_mut()` on the
library cannot touch `self`.** The generator editor is drawn while
`midi_library.iter_mut()` is borrowed, and `push_app_undo` snapshots
that same library. Section 16's rule applies to editor windows too: the
panel returns deferred edits (`GeneratorEdit`, each carrying the whole
new value so two changes in one frame compose) and
`apply_generator_edits` applies them after the loop. The Schrittmacher's "Bake MIDI" (right end of the action row, aligned to the rows pane width of the previous frame) is such an edit (`bake`); its note names go through `note_name_in_key` with `KeyboardLayout::note_key()` (`GeneratorPanelCtx.note_key`), as the piano roll's do: sharps unless the picker's "Note names: By key" is chosen.

**The LFO editor is the same shape, for an automation clip** (`lfo_macher_ui.rs`):
`draw_automation_editor_windows` sends a generated clip to `lfo_macher_ui::window_body`
instead of the points editor, the panel returns `LfoEdit`s and the history step, and
`apply_lfo_window_output` applies them after the loop. Its knobs are not
`EffectControl`s, so `float_knob`/`int_knob` read and return a value and
`value_gesture_edge` (a knob's rule, wheel runs folded) or `drag_gesture_edge` is called
**every frame of a widget, changed or not**: the remembered
"a drag's undo step is open" flag must end with the drag, or the next drag's first
change reads as a `Continue` and folds into the last step. The example-run view
classifies a press from `pointer.press_origin()` (the pointer has moved on by
`drag_started`), draws the render as a polyline (a dense render through
`paint_curve` would be thousands of dots) and keeps its zoom in egui memory, fitted until
the user zooms. Tests find knobs by the rect each records (`test_geometry`), not by
guessing where a label's column puts them. Its panes share one height: each reports the
height its content needs (the cursor, since `titled_pane` stretches the min rect to
`min_height`) and the next frame gives all of them the largest, so the row also shrinks
back. A fade knob is `nested_knob_ui` (the AHDSR Attack's shape: the length on the outer
ring, the tension a small knob on top); a test grabs the ring off-centre, since the
centre is the inner knob.

**A lane draws a clip's curve with `automation_ui::curve_polyline`**: one polyline of the
visible stretch, straight segments as their two ends, folded to each pixel column's
first, lowest, highest and last point. Drawing every segment as its own
`segment_screen_points` shape (25 vertices each) cost about 225,000 vertices a frame
for one dense LFO clip.

**An integer knob keeps its raw float in egui memory or it never
moves.** Length, Velocity and Offset knobs take whole numbers; feeding
the rounded value back each frame re-seeds the drag from the snapped
value and the knob sits still. Section 4 again: the raw position lives
in `ui.memory`, the model gets the rounded one.

**`EditHistory` stores the state before an edit.** Push it on the
gesture's press edge (`GestureEdge::Begin`), not on every frame, and
fold the drag's later frames (`Continue`) into the open app-undo step
with `within_last_undo_step`; a click, menu action or preset load is
one `Instant` edit. Undo and redo apply their result through a setter
that does not push the history again.

**A temp file name shared between parallel tests is a flaky test.** G0's
Browser tests each wrote the same wav name in the temp dir; a parallel
run deleted another test's file mid-read. Every test that writes a file
owns a unique name (or a directory of its own).

## 22. Dynamics-style panels: lessons from the Transient Shaper

**The dynamics panels' measure helper assumes a 150 px top row.**
`measure_dynamics_panel` sizes a panel around `DYNAMICS_TOP_ROW_HEIGHT`
(150 px). A panel whose top is a scrolling scope over several panes does
not fit that shape; it measures itself with its own probe
(`invisible_probe` plus `PerScale::measure`) instead of bending the shared
constant, and a test checks the probe's controls against the real
plugin.

**A GUI scope gets exact audio-thread values from a per-block ring on
`PluginReadouts`, with one packed atomic per slot and no lock.** The
audio thread writes the block's applied gain into slot `head % N` and
then advances `head`; the GUI reads `head`, copies the slots, and
re-reads `head` to drop any slot the audio thread lapped meanwhile
(`gain_trace`). The value is the plugin's own number, not a second
detector run on the GUI side that would lag the audio.

## 23. Bram's taste in editor panels: lessons from four LFO-macher rounds

The LFO-macher editor (`lfo_macher_ui.rs`) took four rounds of Bram's corrections
(2026-10-25). Each rule below is one he asked for; build a new panel to them from the
first draft. `lfo_macher_ui.rs` has the code for each.

**One grid, edge to edge.** Every row of the panel is exactly as wide as its widest
element (the main display): a strip of thumbnails stretches its buttons to that width,
and a row of panes ends on the display's right edge, the last pane taking whatever is
left (`pane_row`: `row_left + VIEW_SIZE.x - cursor`). Measure it; the first LFO row
overhung by 94 px and nobody saw it until Bram asked. Win room by tightening pills and
columns, never by letting a pane spill.

**Panes in a row share one height, and no pane changes height when a mode does.** The
tallest pane sets the height of all of them (`equal_pane` reports what its content
needs from the cursor; `pane_row` hands the largest to every pane next frame). Space
that only some modes use stays reserved: when another shape is picked, the Custom
curve's canvas is drawn as its bare outline in the grid grey, not hidden. Give spare
height to the element that can use it, ending on a line another pane already draws (the
canvas ends level with the Down pill: `level_floor`).

**Line things up across panes.** Matching pairs of knobs in neighbouring panes sit in
the same column widths (`knob_pair_columns`: Centre and Depth stand exactly as Rate and
Phase do). A knob under a pill is centred on that pill; a column of option pills stacks
under its knobs, centred, not beside them. The preset bar does the same over the Drum Kit's pads: Init, Load, the
arrow pair and Save one pad wide each, a pad's gap apart (`BAR_CELL`, `BAR_GAP`), on
every panel. Test the geometry (`test_geometry` rects), not the pixels.

**Pills hug their labels.** A choice pill is its widest label plus a few pixels
(`pill_width_tight`, or label + 4 px a side when a row must fit); equal widths within a
row, so the rows of a pill grid line up with whatever is drawn under them.

**Fewer controls.** Bram removes what he would rarely touch: no undo/redo buttons in an
editor window (Ctrl+Z / Ctrl+Y are enough); no button whose
effect another control already gives (Invert is Phase at 180°); no separate "New seed"
when the click that picks a random shape can draw one. Hide a dropped knob's call, keep
its code (`shape_detail_knobs`, `#[allow(dead_code)]` with the reason) in case it comes
back.

**Time-length knobs are big knobs with their curve on top.** A length that has a shape
(a fade, an attack) is an L knob with its tension as an S knob nested in its centre
(`nested_knob_ui`, the AHDSR Attack's look), on a row with its label on the left and
the knob flush right. Lengths are continuous with fine musical steps (eighths of a bar,
0 to 8 bars), shown without trailing zeros ("2.375 bars", "1 bar"), the unrounded
position kept in egui memory (lesson 4).

**Tension feels like an amount of push.** A positive tension makes a fade arrive early
(swell in fast, hold out late); dragging a curve upward raises it. Bram turned the first
version around because it read backwards.

**Displays: a quiet grid, the wave in front.** In a curve view the 50 % line is as bright
as a bar line; a baseline that has moved off its default (the centre off 50 for
Bipolar, the floor off 0 for Up, the ceiling off 100 for Down) gets a fainter line of its
own. Every other grid line is the beat grid's grey (`paint_grid_line`), never the
accent: the accent belongs to what can be grabbed (the fade envelopes), drawn on the
side of the wave that moves (the bottom for Down). A preset thumbnail shows a few cycles
of its own rate (`THUMB_BEATS` per preset), not one span for all: a fast LFO over four
bars is a solid block.

**A "nothing changed" report: check the binary first.** Bram's round-3 screenshot showed
round 1. Both binaries in the main checkout were older than the merge. Compare
`ls -l target/{debug,release}/slimphonic` with the commit time before you debug the
code.

## 28. Bram's taste in effect panels: lessons from the Flanger and Phaser rounds

The Flanger's panel took four rounds of Bram's corrections on 2026-12-13, the effect boxes one,
and the Phaser follows the result. Each rule is one he asked for; build a new effect panel to
them from the first draft. Lesson 23 holds the rules from the LFO-macher rounds.

**A label never wraps.** "Feedback" broke over two lines in a column sized for shorter words.
Measure the knob column from the widest label of its row (`pill_width_padded` over the labels,
never below `l_knob_column_width()`); do not widen the panel for one word.

**A control on a line of its own moves into a row with a free column.** Low cut had its own
label-left line under Delay and Feedback; it became the third knob of that row and the line
went.

**A row keeps its places and its height in every mode.** What a mode replaces takes the same
cell: in Tape the Invert pill sits in Feedback's cell, sized by the unseen knob and centred
on the knobs' centre line (lesson 26), and Delay and Low cut do not move. The window has one
size for all modes.

**Full words where there is room; a short form must not read as another word.** "Envelope",
not "Env". For a three-letter knob label, DLY, not DEL (which reads as delete).

**Sibling effects share one layout, one panel width and one window width.** The Phaser takes
the Flanger's panes and columns. What they share is one function with a parameter, never a
copy and never a wrapper kept only so the sibling stays untouched.

**The window fits its panel.** No empty strip beside it: a plugin window's minimum width is
what its bar draws (`bar_floor`), not one number for every window.

**An effect box's drawing fills the box with equal gaps,** with four or five knobs beside it,
none of them a value the drawing's handle or the heading already sets.

**A drawing shows only what is heard.** Tape has no feedback amount, so its graph has no
resonance (`flanger::tape_response`); a curve never draws a control that is switched out.

**A moving curve must not flicker.** Detail finer than a pixel is averaged in power per drawn
point, with a faint band between the lowest and highest level where notches crowd. Sampling a
curve with nulls on the pixel grid makes a notch's depth jump from frame to frame.

**A mode's hover text says in plain words what it sounds like** ("an analog pedal, darker,
growls at high Feedback"), not how it is built.

