---
name: plan-review
description: Slimphonic's protocol for reviewing a plan in plans/ before anything is built from it. Bram's questions, review lenses, fact-check stamp, folding findings back. Load whenever a plan is to be reviewed, re-reviewed or declared ready to build, or when asking agents to review one, even if the word review is not used.
---

# Reviewing a plan before it is built

A plan in `plans/` is reviewed before any implementer touches it. A review asks
whether the plan, built as written, does what Bram asked and gives clean code.
It does not ask whether the prose reads well. Reviewing code that already exists
is `AdversarialReviewGuide.md`'s job. Of that guide, a plan reviewer reads chapter
0 up to "Report what's fine" (a fresh reviewer, every finding verified) and
chapter 4 (reviewing a design doc). The rest of chapter 0, on where output goes
and fixing, is about code review and does not apply here.

## 1. Bram's questions (every review answers each one)

0. **Does it answer the ask?** The plan quotes Bram's request word for word.
   - Every requirement in the request maps to a unit. Every unit maps back to a
     requirement, or to a stated reason.
   - The non-goals are listed.
   - The simplest option that would meet the ask is named, with its cost, and
     the plan says why it is not enough.
   - A claimed gain (speed, fewer dropouts, fewer tokens) rests on a
     measurement, not an estimate (`AdversarialReviewGuide.md` chapter 9).
1. **Clean, simple, understandable code.** Will the plan give clean, simple code
   that is easy to understand and easy to debug, for human engineers too?
   - It extends the two data-model patterns (one `Track`/`TrackKind`; library
     clip plus instance) and the existing shared functions. It adds no parallel
     shape, no second store for the same fact (`plugin_prefs.rs` merged two), no
     copy per track kind or panel.
   - Each rule lives in one place that both the UI and the engine read, so the
     two cannot disagree.
   - New state has one writer. No growing parameter lists of the same type.
     Names say what a thing is in the user's terms.
   - No backward-compatibility layer and no shims (pre-1.0): old data is invalid
     input, reported through `load_safety.rs`.
   - Anything saved is stable across a compiler upgrade, a reload and another
     machine (no `DefaultHasher`, no derived data that does not reload bit for
     bit).
   - The failure modes have a visible symptom: a Status line, a counter, or a
     log line naming the input. No silent `unwrap_or_default()`.
2. **Clear and unambiguous.** Could two implementers build the same thing from it?
   - Every behaviour has a stated rule, including the edge cases: empty, one,
     many, overlapping, cancelled, failed, undone and redone, saved and
     reopened, Save As, bad data loaded, tempo change, sample-rate change.
   - Every name, file and line it cites exists on current `master`, at the
     commit the plan states (the fact-check stamp, section 3).
   - Open choices are listed as decisions with a recommendation, never left
     implicit.
   - It is split into units one implementer can build in one run (about 40–50k
     tokens, one worktree, one commit), in dependency order. Units that touch
     the same lines are built strictly in order.
   - Each unit names its files, its tests and what "done" means, and what only
     Bram can judge (by ear or eye) with the smoke run or listening file for it.
3. **Passes the adversarial review.** Would the code it produces survive
   `AdversarialReviewGuide.md`?
   - Correctness and reuse (chapter 1), comments that say why (2), real-time
     safety (3), the design-doc mistakes (4), spec completeness against the
     standard involved (5), untrusted input (7).
   - Every new behaviour has a named test that would fail without it. A constant
     has a test of the invariant it protects. No code path is left with no
     caller.
   - egui: no `ctx.*` or `ui.*` inside a `memory_mut`, `memory` or `input`
     closure.
   - **Pre-mortem:** assume the units were built and merged, and Bram reverted
     them a week later. Write the three likeliest reasons, and check that the
     plan guards against each.
4. **More real-time, lower CPU peaks.** Does it make the audio thread more
   real-time and the CPU peaks lower, or at least no worse?
   - Every audio-thread path keeps the rules of `src/audio/CLAUDE.md`:
     - nothing is allocated or freed;
     - every lock is a `try_lock` whose failure skips the work;
     - data is handed over through `Published`/`Mailbox`;
     - events are sample-accurate;
     - the parallel graph stays bit-identical to the serial mix.
   - Judge the **worst block**, not the average: a per-block cost that can spike
     (a scan, a decode, a `powf` per sample, a growing list) is a finding.
   - Heavy work (decode, resample, file I/O) runs on the GUI or a worker, never
     in the callback.
   - A change to DSP or the audio path names its benchmark (`bench_` tests, old
     and new interleaved in one process, `powerprofilesctl get` noted) and, where
     it applies, the cause log (`SLIMPHONIC_COST_LOG`).
   - Measure the cause before planning the cure. Render-ahead was decided
     against (`plans/done/20261027.RenderAhead.md`) for a gain the cause log had
     not shown.
5. **Best practice for a DAW.** Will Slimphonic match what users of the major
   DAWs have learned to expect?
   - Compare the behaviour with the two or three DAWs closest to it (from
     Ableton Live, Bitwig, Cubase, Logic, REAPER and FL Studio). Cite the manual
     where it says so; label forum evidence as forum evidence.
   - A deliberate difference from them is stated, with the reason.
   - Bram's own UI rules come first: right-click resets or deletes; the region
     names of `CLAUDE.md`; the control scheme in `controls.rs`; one editor window
     at a time.
6. **Reuse first, and shared code made reusable.**
   - Before anything new, name what already does it or nearly does it (a
     function, a crate in `crates/`, a widget in `ui/widgets/`, a pattern such as
     `Published`, the modal render dialog, `LoadWarnings`), and extend that.
   - Logic that two features share, or that a queued feature will need, goes
     into its own file with a narrow, general interface and no knowledge of
     either caller (a crate in `crates/` when it has no app dependency).
   - A third copy of anything is a finding; a second copy needs a stated reason.
   - Generic does not mean speculative: no option, parameter or trait without a
     caller in this plan or the next one already queued.

7. **Portable to Windows and macOS later.** Slimphonic is Linux-first, and a port is not
   planned yet, but a plan must not make one harder than it needs to be
   (`AdversarialReviewGuide.md` chapter 10 lists what is Linux-only today).
   - Every OS call goes behind `src/platform/` (or an existing seam: `audio_backend`,
     `plugin_format`, `embedded_gui`, `web_catalog/tools.rs`, `sndfile.rs`), with a stub or
     an error for other systems, never scattered through feature code.
   - No new Linux-only assumption in shared code: paths built with `Path`/`join` (no `/`
     strings, no `/proc` or `/tmp` outside `platform/`), user folders through the existing
     settings and data-folder helpers, no new dependency on a system tool or `.so` without
     saying what it would be on the other two systems.
   - A new dependency builds on all three (check its docs or crates.io targets), or sits
     under `[target.'cfg(target_os = "linux")'.dependencies]` behind a seam.
   - Nothing assumes x86-64 only (macOS is ARM now): SIMD has a scalar path, and
     `target-cpu` flags stay in `.cargo/config.toml`'s per-target section.
   - Where the plan cannot avoid Linux-only work (X11 embedding, WebKitGTK), it says so in
     one line, names the seam it lives behind, and what the other systems would need.

## 2. Severity and the report

**Severity:**
- **Blocker:** the plan, built as written, gives wrong behaviour, breaks a
  real-time rule, loses data, or has a unit that cannot be built.
- **Major:** a likely bug, a second copy or store, a missing test for a new
  behaviour, or an ambiguity two implementers would resolve differently.
- **Minor:** clarity and wording that would not change the code.

No style findings. A reviewer asked to find problems always finds something;
fixing every finding adds layers and tests for cases that cannot happen.

**Each finding states:**
- the severity and the plan section;
- what breaks, under which input;
- the evidence (file:line or a cited source), marked "verified" or "inferred";
- the fix, as plan text.

**The report:** a one-line verdict first. Then at most about 10 findings, most
severe first. Then what is good and should stay. Then one line per question
0–7. About 1,200 words at most.

## 3. How to run a review

1. **Fact-check first.** Before any lens, one cheap pass (an `explorer` agent, or
   inline for a small plan) checks every file, function, line number and "today
   X does Y" claim against `master`. It writes a stamp into the plan: the commit,
   and the claims it corrected. Lens reviewers trust the stamp and verify only
   what their own findings rest on.
2. **Pick the reviewers, scaled to the plan:**
   - **One or two units:** one reviewer for all questions, or the managing
     session itself if the plan has no audio-thread code.
   - **Three or more units:** two or three reviewers, each with a group of
     questions. For example: 0, 1, 6 and 7; 2 and 3; and 5 when user-visible
     behaviour changes.
   - **Audio-thread code changes:** question 4 gets its own reviewer. It never
     shares one with question 5, because web research crowds out code reading.
3. **Every reviewer is a fresh agent,** never a fork of the author's session
   (a fork carries the author's reasoning), read-only, not the plan's author.
4. **Brief each reviewer** with:
   - the plan's path (in the main checkout; `plans/` is gitignored);
   - Bram's request, quoted;
   - its questions;
   - the area `CLAUDE.md` files the plan touches;
   - the report shape of section 2.

   Mark Bram's dated answers in the plan as settled (reopened only with new
   evidence), and the author's recommendations as open to challenge. Give it the
   plan, not your opinion of it.
5. **Verify each finding yourself** before acting on it. Drop the ones that do
   not hold, and say why. Where reviewers disagree, settle it from the code; if
   the code cannot settle it, it becomes one of Bram's decisions, with both
   positions stated.
6. **Fold the findings into the sections they correct.** Delete superseded text,
   so the plan is always one consistent document. Bump the version, and append a
   short changelog entry: the date, the round, the number of findings, and one
   line per changed section.
7. **Bram decides** what is his to decide. Ask in one go, at most about five
   questions, each with options and a recommendation (the `AskUserQuestion`
   shape). Record his answers in the plan, dated.
8. **Stop:**
   - A second round re-reviews only the changed sections, and only for the
     questions that had a Blocker or Major.
   - Stop when a round returns no Blocker or Major.
   - After two rounds, what is still open goes to Bram as decisions.
9. **A plan is ready to build** when questions 0–7 have a yes or a stated and
   accepted exception, every decision is answered, and the units are ordered and
   sized, each with its tests named. The build then follows
   `.claude/skills/subagents-manager/SKILL.md`.

## 4. Lessons from earlier reviews

These are already folded into the questions above, each listed with the plan it
came from:
- Stale facts: the fact-check stamp (SmoothPlayback §13).
- One store: question 1 (SynthCategories, `plugin_prefs.rs`).
- Saved derived data: question 1 (S2c3's saved hash).
- Unit size and order: question 2.
- Measure the cause first: question 4 (RenderAhead).
- Undo, save and reopen: question 2's edge cases.
- Old code named: a plan that reworks a feature lists the previous shape's functions, fields,
  texts and tests it removes, with the unit that removes them (Bram, 2026-12-15, the layers
  plan; question 1).
- Every key and hash sees the new field: a saved field that changes the sound must be read by
  whatever decides a re-render (`clip_schedule_key`, `hash_track_content`); the layers plan's
  `plays` flag was in neither (question 1, a Blocker).
- Trace the input path: a plan filtered a hit test the clicks never reached, and hooked a
  gesture after the tool that consumed the press (the fact stamp's "not checked" list).
- Patchwork plans: section 3, step 6. The Sampler plan grew to 8,700 words with
  superseded sections.
