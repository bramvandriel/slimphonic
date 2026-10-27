---
name: plan-review
description: Slimphonic's protocol for reviewing a plan in plans/ before anything is built from it. Bram's six questions, the review lenses, how reviewers are briefed and how findings are folded back into the plan. Load before reviewing a plan or asking agents to review one.
---

# Reviewing a plan before it is built

A plan in `plans/` is reviewed before any implementer touches it. A review asks
whether the plan, built as written, gives clean code that does what Bram wants.
It does not ask whether the prose reads well. Reviewing code that already exists
is `AdversarialReviewGuide.md`'s job. Its chapter 0 (a fresh reviewer, every
finding verified) and chapter 4 (reviewing a design doc) apply here too, so read
both before reviewing.

## 1. Bram's six questions (every review answers each one)

1. **Clean, simple, understandable code.** Will the plan give clean, simple code
   that is easy to understand and easy to debug, for human engineers too?
   - It extends the two data-model patterns (one `Track`/`TrackKind`; library
     clip plus instance) and the existing shared functions. It adds no
     parallel shape, no second store for the same fact, no copy per track kind
     or panel.
   - Each rule lives in one place that both the UI and the engine read (for
     example one pure function computing what both draw and play), so the two
     cannot disagree.
   - New state has one writer. No growing parameter lists of the same type.
     Names say what a thing is in the user's terms.
   - No backward-compatibility layer and no shims (pre-1.0): old data is invalid
     input, reported through `load_safety.rs`.
   - A human can debug it: the failure modes have a visible symptom (a Status
     line, a counter, a log line naming the input that changed). No silent
     `unwrap_or_default()`.
2. **Clear and unambiguous.** Could two implementers build the same thing from it?
   - Every behaviour has a stated rule, including the edge cases (empty, one,
     many, overlapping, cancelled, failed, undone, saved and reopened, tempo
     change, sample-rate change).
   - Every name, file and line it cites exists on current `master`. Check them
     and state the commit you checked against.
   - Open choices are listed as decisions with a recommendation, never left
     implicit. Where two sections disagree, the plan says which one wins.
   - It is split into units one implementer can build in one run (about 40–50k
     tokens, one worktree, one commit), in dependency order. Each unit names its
     files, its tests and what "done" means.
3. **Passes the adversarial review.** Would the code it produces survive
   `AdversarialReviewGuide.md`?
   - Correctness and reuse (chapter 1), comments that say why (2), real-time
     safety (3), the design-doc mistakes (4), spec completeness against the
     standard involved (5), untrusted input (7).
   - Every new behaviour has a named test that would fail without it. A
     constant has a test of the invariant it protects. No code path is left
     with no caller.
   - egui: no `ctx.*` or `ui.*` inside a `memory_mut`, `memory` or `input`
     closure.
4. **More real-time, lower CPU peaks.** Does it make the audio thread more
   real-time and the CPU peaks lower, or at least no worse?
   - Every audio-thread path in the plan keeps the rules of `src/audio/CLAUDE.md`:
     - nothing is allocated or freed;
     - every lock is a `try_lock` whose failure skips the work;
     - data is handed over through `Published`/`Mailbox`;
     - events are sample-accurate;
     - the parallel graph stays bit-identical to the serial mix.
   - Judge the **worst block**, not the average: a per-block cost that can
     spike (a scan, a decode, a `powf` per sample, a growing list) is a finding.
   - Heavy work (decode, resample, file I/O) runs on the GUI or a worker, never
     in the callback.
   - A change to DSP or the audio path names its benchmark (`bench_` tests,
     old and new interleaved in one process, `powerprofilesctl get` noted) and,
     where it applies, the cause log (`SLIMPHONIC_COST_LOG`) that would show the
     effect.
5. **Best practice for a DAW.** Will Slimphonic match what users of the major
   DAWs have learned to expect?
   - Compare the behaviour with Ableton Live, Bitwig, Cubase, Logic, REAPER and
     FL Studio, and cite where each one's manual says so.
   - A deliberate difference from them is stated, with the reason.
   - Bram's own UI rules come first: right-click resets or deletes; the region
     names of `CLAUDE.md`; the control scheme in `controls.rs`; one editor
     window at a time.
6. **Reuse first, and shared code made reusable.** Does the plan build on what
   already exists, and does any logic it needs in more than one place live once,
   in a generic module that is easy to call again?
   - Before anything new, name what already does it or nearly does it (a
     function, a crate in `crates/`, a widget in `ui/widgets/`, a pattern such
     as `Published`, the modal render dialog, `LoadWarnings`), and extend that
     instead of writing a sibling.
   - Logic that two features share, or that a second feature is likely to need
     soon, goes into its own source file with a narrow, general interface and
     no knowledge of either caller (a pure `fn` over plain data where possible;
     a crate in `crates/` when it has no app dependency, which then also
     follows the building-block licence).
   - The plan names those shared pieces and their callers, so the reviewer can
     check no copy is left behind. A third copy of anything is a finding; a
     second copy needs a stated reason.
   - Generic does not mean speculative: no option, parameter or trait without
     a caller in this plan or the next one already queued.

## 2. Lessons from earlier plan reviews

Each of these was found by a review and changed a plan:
- **Facts go stale.** File locations, function names and "today X does Y"
  claims were wrong in several plans by the time of review. The feasibility
  review of `20261027.SmoothPlayback.md` (section 13) corrected file locations
  and an assumption that freeze switched the chain off. Verify against the code,
  with line numbers.
- **One store, not two.** The structure review of
  `20261012.SynthCategories` caught two per-plugin preference stores with two
  writers and merged them into one (`plugin_prefs.rs`).
- **Saved derived data breaks.** The S2c3 spec replaced a saved hash (Rust's
  `DefaultHasher` is not stable, and plugin params do not reload bit for bit)
  with a saved flag plus an in-memory baseline. Ask, of anything saved: is it
  stable across a compiler upgrade, a reload and another machine?
- **Feasibility per unit.** A unit too big for one implementer run fails
  halfway. Units that touch the same lines must be built strictly in order
  (the `render_track` tap points, the chain skip path).
- **Real-time claims need a mechanism.** Render-ahead was decided against after
  research (`plans/done/20261027.RenderAhead.md`), because it added a second
  clock and two handover protocols for a gain the cause log had not yet shown.
  Measure the cause before planning the cure.
- **Undo, save and reopen are edge cases too.** Every feature is checked
  through one undo step, redo, save, Save As, reopen and a load of bad data.
- **Review findings are binding text in the plan,** not chat. Earlier rounds
  are kept short "for the record". A later section wins over an earlier one,
  and the plan says so.

## 3. How to run a review

1. **Pick the lenses.** Use one fresh reviewer per lens, in parallel, read-only,
   none of them the plan's author:
   - **Structure and simplicity:** question 1.
   - **Clarity and feasibility:** question 2, unit by unit.
   - **Adversarial correctness:** question 3, plus the edge cases.
   - **Real-time and CPU:** question 4. Include it whenever audio-thread code
     changes.
   - **DAW practice:** question 5, with web research. Include it whenever
     user-visible behaviour changes.
   - **Reuse:** question 6. It may share a reviewer with question 1.

   A small plan may combine lenses, but question 4 never shares a reviewer
   with question 5.
2. **Brief each reviewer** with the plan's path (in the main checkout; `plans/`
   is gitignored), its lens and questions, the area `CLAUDE.md` files the plan
   touches, and "verify every claim against current master and cite
   file:line". Give it the plan, not your opinion of it.
3. **Findings come back** with a severity, the plan section, the evidence
   (file:line or a cited source) and a proposed fix. Each reviewer also lists
   what is good and should stay.
4. **Verify each finding yourself** before acting on it. Drop the ones that do
   not hold, and say why.
5. **Fold them into the plan** as a new binding section, "vN review findings"
   (dated). Bump the plan's version. Correct the earlier sections or say which
   section wins.
6. **Bram decides** what is his to decide. Ask in one go: each question with
   options and a recommendation (the `AskUserQuestion` shape). Record his
   answers in the plan, dated.
7. **A plan is ready to build** when all six questions have a yes, or a stated
   and accepted exception; every decision is answered; and the units are
   ordered, sized and each one has its tests named. The build then follows
   `.claude/skills/subagents-manager/SKILL.md`.
