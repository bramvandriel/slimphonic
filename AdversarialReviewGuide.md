# Adversarial Review Guide

A reference for running the kind of skeptical, findings-producing review
passes this project has relied on repeatedly — after a feature ships,
before one is built, and periodically just to re-check old assumptions.
Every "this session" reference below, in every chapter, means one
specific, already-completed past session (2026-09-24) used to write
this guide — not the session you're reading it in now, whenever that
is. Distilled from three sources: the reviews actually run that day (a
correctness/reuse pass, a comments/docs pass, and a CPU-hot-path
performance pass, all on freshly-landed code), the
methodology several `plans/` documents already used for their own
review-shaped work (`20260921.PluginLayoutReview.md`'s design-doc
review, `L.ClapExtensionsReview.md`/`M.VST3Review.md`'s spec-gap
analysis, `T.ThreadingAudioReview.md` + `U.ThreadingAudioFindings.md` +
`Z.ArchitectureReview-20260917.md`'s literature-first threading audit),
and current external best practice for adversarial/AI-assisted code
review generally (including the specific, well-documented failure modes
of using an LLM as the reviewer, not just the target). Topics covered,
each its own chapter below: the general discipline every review pass
should follow regardless of subject (0); correctness, duplication, and
reuse (1); comments and documentation (2); real-time audio safety and
performance (3); reviewing a not-yet-built design doc (4); spec/API-
surface completeness against an external standard (5); re-verifying old
findings across repeated passes over time (6); untrusted input —
foreign file decoding and third-party plugin loading, this project's
actual attack surface (7); dead code, stale `allow(dead_code)`
reasons and irrelevant comments across the whole repo (8); whether
each feature and each of the user's decisions still earns its cost (9); and
whether the code keeps a later port to Windows and macOS possible (10); the work each
trigger repeats (every sample, block, frame, timer, edit, save, worker job, render and
start-up), plus what grows over a long session (11); and whether every control does what its
user expects, in every mode that shows it (12). Read chapter
0 before running any review at all — it's the part that makes the rest
trustworthy.

## 0. General discipline: how to run any review, regardless of topic

**Use a fresh, uninvested reviewer — never the agent that just wrote the
code.** This is the single most load-bearing rule, and it's not just a
Slimphonic convention: current adversarial-review research is explicit
that the agent that wrote a change is measurably a weak checker of its
own work, prone to confidently affirming plausible-looking bugs as
correct because they match patterns it just produced. In this codebase,
that means: don't ask yourself, mid-implementation, "does this look
right?" and call it a review. Start a fresh agent, never a fork (a fork
carries the author's reasoning and is the author), whose only job is to
try to prove the work wrong, with no stake in having written it. Tell it
what changed (a commit range, a file list) instead of handing it your
context.

**Verify every finding against real, current code before trusting it —
this is not optional.** LLM reviewers are optimized for plausibility,
not correctness, and false positives are a real, actively-discussed
failure mode in AI-assisted review generally, not a rare edge case —
maintainers of major open-source projects have reported being
effectively flooded by confident-sounding, unverified AI vulnerability
reports where only a small fraction turned out real. Every review this
project has run that held up did so because findings were checked
against the actual file, at the actual current line, not against the
diff alone or the reviewer's own paraphrase of it. Concretely: when a
reviewer reports "X allocates on the hot path," read `X` yourself before
repeating the claim to the user or committing a fix for it. Three real
examples from this session where that check mattered: confirming
`vec![Vec::new(); BAND_COUNT]` really does allocate unconditionally (not
just plausible-sounding) before calling it a bug; confirming a comment
really did still say a feature "goes there" after that feature had
already shipped a commit later; confirming a style-guide entry's "two
bugs" claim was stale by grepping for how many fixes actually landed.
Discard anything you can't confirm by reading the real, current text —
don't launder an unverified claim into a finding just because a
subagent stated it confidently. One useful, concrete verification
shape when a finding is high-stakes enough to warrant it: run the
argument twice, once trying to confirm the finding and once trying to
refute it (attacking whether the code path is actually reachable, what
preconditions the "bug" needs, whether a caller already guards against
it) — asymmetric effort spent specifically hunting for the refutation
catches plausible-but-wrong findings that a single confirming pass
tends to wave through.

**A fresh reviewer beats more reviewers, past a point.** Starting a
second, independently-scoped check is genuinely useful when the
review's dimensions are separable (this session's own correctness,
docs, and performance passes were three independent reviewers for exactly
this reason). But running a large committee of reviewers on the same
question has diminishing, then negative, returns — more reviewers
mostly means more noise to triage, not more real findings. Default to
one well-scoped reviewer per genuinely separable question, not several
reviewers re-asking the same one.

**Give the reviewer a narrow, concrete brief, not a vague mandate.**
"Review this for bugs" produces shallow, generic output. State exactly
what changed (a commit range, a file list), what to check it against
(a specific hazard class, a specific existing convention, a specific
external spec), and what NOT to do (no fixing, no scope creep into
unrelated files). Every review this session ran gave its reviewer an exact
commit range (`git log --oneline 2c63e82..HEAD`) and an exact list of
dimensions to check, not "look this over."

**A whole-repo review covers every file, and proves it.** Area pointers (the area
`CLAUDE.md` files, the chapters below) aim reviewers well, but they leave gaps. A file that sits
in no area, or between two, is read by nobody. Many files directly in `src/` load no area doc.

The lead therefore builds the assignment from the file list, not from the areas:
- every source file (`src/`, `crates/*`, `plugins/*`, `scripts/`, `tools/`) is in **exactly one**
  reviewer's list, taken from `docs/code-map.md` and each area file's Map table, then checked
  against `git ls-files`;
- every reviewer ends with the files it did not open;
- the lead's report ends with **the files no reviewer opened**, and either covers them or says
  why each one is skipped.

A review that cannot show its coverage list did not review the whole code base.

**Report what's fine, not just what's broken.** `U.ThreadingAudioFindings.md`
states this explicitly and it's worth repeating: "this codebase is
unusually good at this" was the honest headline of that review, with
concrete evidence, *before* the (real, but narrower) findings list. A
review that only ever produces a list of problems either means the code
is uniformly bad (rare) or the review is only looking for problems and
will eventually manufacture some to justify its own existence. State
plainly when a whole category checked out clean — it's information, and
it stops a later reviewer from re-litigating a question that's already
answered.

**Findings need a concrete failure scenario, not just a label.** "This
could be a problem" is not a finding. "A middle-click on the reorder
handle starts a real track reorder instead of doing nothing" is. Every
finding should name what breaks, under what input, and (where
possible) point at the file:line where the actual mechanism lives —
this is what lets the person reading the review decide whether it's
worth fixing without re-deriving the review themselves.

**Rank by actual severity, and say so explicitly.** A confirmed,
unconditional real-time-thread allocation is not the same tier as a
missing regression test for a cosmetic constant. Order findings
most-to-least worth addressing (`20260921.PluginLayoutReview.md`'s own
convention), and don't pad a short, genuinely-clean list with nitpicks
to look thorough — a short list with one real finding is more useful
than a long list with one real finding buried in nine trivial ones.

**Where a review's own output goes**: report it directly in the
conversation with the user (a plain ranked findings list, as this
document's own chapters describe), not as a new file under `plans/`
unless the user specifically asks for one to be kept — the finished
`plans/` documents this guide cites (`Z.ArchitectureReview-20260917.md`
and friends) are historical artifacts of specific past requests, not a
convention every review is expected to reproduce on its own initiative.

**Fix only after the user says so, and re-run the full verification
ritual per project touched.** A review's job is to produce a decision
point, not to auto-apply itself. Once fixes are approved: for every
Rust project touched (the main app, and separately *each* `plugins/*`/
`crates/*` project, since they're independent Cargo workspaces),
`cargo build --quiet && cargo test --quiet && cargo clippy --quiet
--all-targets` clean, `cargo fmt`, then re-verify build+clippy after
formatting. Any change reaching a bundled plugin needs its `.clap`
binary rebuilt and recommitted — the source fix alone doesn't ship.

## 1. Correctness, duplication, and reuse

The default "did we do this well" pass for a chunk of freshly-landed
work. Run it after a feature or fix-cluster is done and committed, on
the actual commit range (`git log --oneline <base>..HEAD`), not on
"the codebase in general" — an unbounded scope produces an unfocused
review.

Check, in this order:

1. **Correctness bugs**, weighted toward the riskiest code touched — FFI/
   unsafe boundaries, real-time-reachable paths, anything doing manual
   index/offset arithmetic. Read the *current* file for each suspect
   area, not just the diff hunk — several real bugs this project has
   found only exist when you look at how a changed line interacts with
   code the diff didn't touch.
2. **Duplication and missed reuse — this project's own explicit
   priority, not a generic nice-to-have.** `CLAUDE.md` states the rule
   directly: "a widget/behavior shared by more than one track kind or
   panel belongs in a shared function," not copy-pasted — read as the
   general principle it's an instance of (shared by more than one call
   site anywhere, not literally limited to UI track/panel code). When
   reviewing, ask three
   distinct questions, because they catch different mistakes:
   - Did this change duplicate something that *already exists*
     elsewhere in the codebase? (Grep for the pattern before assuming
     it's new.)
   - Did this change introduce a new helper/abstraction that itself
     duplicates logic written *within the same change*, at a different
     call site, instead of being the one shared version?
   - Did this change add a "generic-looking" helper that in practice has
     exactly one caller — a false consolidation that looks like reuse
     but isn't. Confirmed real instance from 2026-09-24: a function
     named `bundled_instrument_has_dedicated_panel` had one caller while
     two other places in the same file independently re-checked the
     identical three plugin IDs by hand — a fourth bundled instrument
     later would have needed all three updated in sync, not just the
     "shared" one. (That specific function no longer exists under that
     name — it was itself replaced the same session by one canonical
     `BundledInstrumentKind::from_plugin_id` mapping, `effects_ui.rs`.
     Left as a real, worked example of exactly the pattern this bullet
     asks you to look for, including the fact that it got fixed —
     re-verify a citation like this one against the current repo before
     trusting it, the same way chapter 0 asks you to for any other
     finding; a guide about staying current isn't exempt from going
     stale itself.)
   - Is the new thing a **special case of something that exists**: the
     same formula at one parameter value, at a limit, or in another
     number type? A grep does not find this, because the names and the
     code differ. Put the existing function's formula beside the new
     one and substitute. Real instance, 2026-11-23: a new
     `required_gain_db` (infinite-ratio limiter curve, `f64`) sat
     beside `GainComputer`, whose own formula at `ratio = infinity` is
     that curve exactly; the Limiter only had to pass infinity where it
     passed 1000.
   - When new code says it could not reuse the existing thing, **is the
     reason a requirement of the feature, or of the brief or its
     tests?** In that instance the reason was "the bound of 1e-9 dB
     cannot be met in `f32`", a bound the brief had invented; the audio
     is `f32` and the plan's own tolerance was 1e-5. A tolerance tighter
     than the plan's is a finding against the brief.
   Stay pragmatic about size (Bram, 2026-11-23): a line or two of plain
   arithmetic written in several places (a mono sum `0.5 * (l + r)`, a
   mid/side width) is not a duplication finding. It is not error-prone,
   and reading it costs no more than following a call into a crate.
   The findings worth making are the bigger blocks: a curve, a filter,
   an envelope, a queue, a state machine, a table.
   Also check whether a newly-extracted shared function actually
   replaced *every* pre-existing near-duplicate, not just the one or
   two the task happened to touch — this session's folder-browser
   extraction initially missed a third, older hand-rolled folder
   browser elsewhere in the codebase; the reuse pass wasn't done until
   that one was found and migrated too.
3. **Test coverage gaps in exactly the code just changed.** Two
   specific patterns worth checking every time: (a) a new
   toggle/conditional's *off* path — it's common to test that turning a
   feature on does something and never test that turning it off
   actually stops it; (b) a new hand-tuned layout/sizing constant added
   without the same defensive fit-test an equivalent, earlier constant
   in the same file already got (if constant A has a regression test
   guarding it against its own failure mode, and constant B added in
   the very next commit has the identical failure mode and no test,
   that's an inconsistency worth flagging by name).
4. **Consolidation debt** — does a single concept now have more than one
   source of truth after this change (an enum plus three independent
   string comparisons of the same three values, say)? Prefer resolving
   this to one canonical mapping function every call site matches on,
   not four independent checks that can drift out of sync.

## 2. Comments and documentation

Run this as its own, separate pass — it catches a different class of
problem than a logic review, and mixing the two dilutes both. Scope it
to comments and doc comments *added or changed* within the same commit
range chapter 1 uses (`git log --oneline <base>..HEAD`); don't
re-litigate old, unrelated comments unless they're directly adjacent to
what changed.

Check every comment against three questions:

1. **Is it still true, right now?** This project does a lot of
   iterative back-and-forth editing within a single working session —
   constants renamed, functions removed and rebuilt differently,
   helpers added then deleted. A comment written when a feature was
   *planned but not yet built* ("the toggle goes there") is a live
   landmine once that feature actually ships a few commits later and
   nobody circles back to the sentence describing it as future work.
   Read the code the comment sits above, not just the comment, and
   check every specific claim it makes: does the named function/
   constant/mechanism still exist under that name; does the described
   formula match what the code actually computes (a comment describing
   a `max()` the code never calls is a real, confirmed instance this
   session produced); does a stated count ("two independent bugs")
   still match reality once later commits in the same body of work
   added more instances.
2. **Is it concise relative to what it conveys?** This project's own
   `CLAUDE.md` states the rule plainly: "Comments say *why*, briefly; no
   history narration." A comment can legitimately run long when the WHY
   is a genuinely multi-step mechanism worth walking through — that
   matches this codebase's own dominant, pre-existing convention and
   isn't itself a defect. It *is* a defect when a comment is long
   because it restates something a nearby comment (or the project's own
   `StyleGuideAndTips.md` sections, now in the area `CLAUDE.md` files)
   already says, or narrates the debugging
   process rather than stating the invariant. A concrete smell to check
   for: the same justification phrase appearing twice within a few
   dozen lines — once at a constant's own declaration and again at its
   call site — is padding; one of the two should just point at the
   other.
3. **Does it explain WHY, or just restate WHAT?** A comment that
   describes what the very next line obviously does (given well-named
   identifiers) isn't earning its keep. Flag it if removing the comment
   wouldn't leave a future reader confused about a hidden constraint,
   subtle invariant, or workaround — that's the bar `CLAUDE.md` sets for
   whether a comment should exist at all.

## 3. Real-time audio safety and performance

The highest-stakes review category in this codebase, because a defect
here is audible, not just slow. Two distinct steps, and doing them in
this order matters: build the checklist from general knowledge and the
plugin-format specs *before* reading a single line of this project's
own code (this is exactly how `T.ThreadingAudioReview.md` was
deliberately written — a checklist anchored on literature, not on
"whatever the codebase already happens to do," so it can actually catch
a codebase-wide gap instead of just confirming existing habits); then
map that checklist onto the real code as a separate pass.

**Step 1 — identify what's actually hot.** Not everything that runs is
worth this level of scrutiny. The real-time audio callback
(`audio.rs`'s `mix_callback`, running once per audio block — roughly
every 5-10ms) and everything it transitively calls into (the routing
graph resolution, the automation-evaluation pass, every loaded plugin's
own `process()`, the master-bus oversampled clipper) is the hot path
that matters. A `clap.thread-pool` worker is equally hot if the audio
thread ever blocks waiting on it. GUI-thread work (`SlimphonicApp::
update()`, `poll_plugin_params`) runs often too (~60fps) but tolerates
being merely fast, not real-time-safe — don't apply the same bar to it,
but do check it's not accidentally hiding DSP-shaped work that belongs
on a worker thread instead.

**Step 2 — check every hot path found against these, in priority
order:**

- **Allocation on the audio thread is the single most important thing
  to check, and the most common real defect.** Any `Vec::new()`/
  `with_capacity`/`Box::new`/`.clone()` of anything heap-backed/
  `format!`/`String` construction reachable from `mix_callback` or a
  plugin's `process()` is a candidate bug, not a style nit — even an
  *empty* `Vec::new()` is fine (it doesn't allocate until first push),
  but `vec![x; n]` for a fixed `n > 0` allocates unconditionally every
  single call, which is the exact real bug this project found and fixed
  in its Parametric EQ. The fix pattern, applied repeatedly and
  successfully this session: move the buffer onto the plugin's
  persistent instance state, `clear()` it each call instead of
  rebuilding it, and — if a helper function needs the buffer *and*
  needs `&mut self`/`&mut Instance` as a whole, which the borrow
  checker won't let you split — use `std::mem::take` to move the
  capacity-retaining buffer out for the duration of the call and move
  it back (still empty, capacity intact) at the end. When a real
  allocation turns out to live one layer deeper, in a shared crate whose
  API returns an owned collection by value, weigh whether reworking that
  crate's API is actually in scope before chasing it — a conditional,
  rarely-triggered allocation one level down is real but lower priority
  than an unconditional one at the call site actually under review.
- **Blocking locks.** Confirm every shared-state read reachable from the
  audio thread goes through `try_lock` (or equivalent), never a
  blocking acquire — re-check this for *newly added* code specifically,
  not just the parts of the file that predate the change, since an old
  audit's clean bill of health doesn't cover code written since.
- **Real-time thread scheduling.** Does this hot path actually run on
  the priority-elevated callback thread (or an equally-elevated
  `clap.thread-pool` worker), or is DSP-shaped work quietly running on
  an unprioritized thread? A thread pool the audio thread blocks on is a
  second copy of the priority-inversion hazard even though it involves
  no `Mutex` anywhere in the code — its workers need real-time priority
  too, or the "instant" handoff becomes an unbounded wait under
  scheduler discretion.
- **CPU core pinning — check whether it's present, and don't
  automatically recommend adding it.** Mainstream real-time audio
  software (JACK, PipeWire-based DAWs) generally relies on `SCHED_FIFO`
  plus the OS scheduler rather than explicit core affinity, because
  pinning to a core that's still fielding hardware IRQs can make
  latency *worse*, and doing it correctly needs system-level
  `isolcpus`/`taskset` cooperation an ordinary desktop app can't
  provide on its own. Treat its absence as the reasonable default, not
  a gap, unless a specific, measured latency problem points at it.
- **Memory and branch friendliness.** Pointer-chasing (`Vec<Arc<...>>`,
  `HashMap` lookups, per-sample dynamic dispatch) versus flat,
  contiguous, sequential access in the innermost per-sample loops;
  false sharing (an atomic the audio thread reads sitting on the same
  cache line as an unrelated atomic a different thread writes
  frequently — genuinely hard to confirm without `#[repr(C)]` and
  profiling evidence, so flag it as a hypothesis worth profiling, not a
  confirmed finding, unless you can actually show the layout); whether
  SIMD would matter here at all — at typical DSP block sizes (a 7-band
  EQ, a modest reverb tank) scalar code auto-vectorized by the compiler
  is usually a small fraction of the available per-block time budget,
  so don't recommend hand-SIMD without a concrete reason to think the
  budget is actually tight.
- **Build/codegen configuration.** Check `[profile.release]` in the
  root `Cargo.toml` *and* every bundled plugin's own (each is a
  separate Cargo workspace) for `lto`/`codegen-units` — a missing LTO
  setting is a safe, zero-correctness-risk, apply-everywhere win
  (better cross-crate inlining into shared DSP crates), unlike
  `-march=native` (unsafe for prebuilt binaries shipped to unknown
  end-user CPUs — a real illegal-instruction crash risk) or a blanket
  `-ffast-math` (changes float/NaN/denormal semantics, needs
  case-by-case justification, not a default).

**Run the parameter sweep in every audio review:** `cargo test sweeping_ -- --ignored` (`clap_host/param_sweep_tests.rs`) sweeps every parameter of every bundled plugin inside `process` and lists each (plugin, parameter) that asked the host for a restart or changed its latency, an audible click when automated; an entry in its allow table needs a why read from the plugin's code.

**Safe is not the same as cheap.** The checks above find work that is not real-time safe.
Chapter 11 asks the other question for the same code: does per-sample or per-block work depend
on inputs that did not change? For example, filter coefficients, tables or smoothing targets
recomputed while their parameter stands still. Run both chapters over the audio path,
including the bundled plugins' `process`.

**Report the CPU budget in context, not in isolation.** A finding like
"this loop is O(n²)" means nothing without relating it to the actual
deadline — at 512 samples/48kHz a block has roughly 10.6ms, and most
DSP at DAW-realistic scale (tens of tracks, not thousands) consumes a
small fraction of that even unoptimized. Say so explicitly when a
"problem" isn't actually one at this project's current scale, so a
future reader doesn't over-invest in optimizing something that was
never actually close to the deadline.

## 4. Reviewing a not-yet-built design doc

A different shape of review from the others: the target is a plan, not
code, and "correctness" means "will this plan actually produce the
intended result without a foreseeable mistake," not "does this compile."

**Re-verify the plan's own factual claims against the real, current
codebase before trusting anything else in it.** A plan can be
internally consistent and still be built on a premise that's gone
stale since it was written (a function it names has since been renamed,
a call-site count it states has since changed). State the exact commit
the plan was checked against, and what was re-confirmed, before
reviewing its actual proposal — this is what
`20260921.PluginLayoutReview.md` did explicitly ("baseline re-verified
against `master` @ `d6dd6bd`... every fact still holds") and it's what
makes the rest of that review trustworthy rather than reviewing a
document that might already be describing a codebase that no longer
exists.

**Look specifically for these plan-shaped mistakes, not just generic
bugs:**
- A function signature growing same-typed adjacent parameters (e.g. two
  `Option<Color32>` params next to each other) — a real transposition
  risk a compiler can't catch, worth calling out even though "the code
  would still compile."
- A hidden layout/call-site assumption the plan doesn't state as a
  requirement anywhere (e.g. "this only works because every caller
  happens to be the first line inside a particular kind of container")
  — name the assumption explicitly as a one-line doc-comment addition,
  even when no code change is needed yet.
- A branch/code path the plan's own extension leaves permanently
  unexercised by any real caller ("kept in case a future caller wants
  it") — flag it as a coverage gap now, before it rots silently with no
  test ever having run it.
- An empirical/eyeballed constant with no test coverage of the geometric
  invariant it's actually protecting — propose a shape-level test (not
  a pixel-color test, which can't reasonably be asserted) that would
  catch a future "simplification" silently reintroducing an
  already-rejected, already-fixed layout bug.
- A helper composition (e.g. two function calls chained together) about
  to get a second or third call site under the plan — that's the
  trigger point for extracting it into its own named function now,
  rather than letting a third copy drift from the first two.

**Separate "what's genuinely good, keep as-is" from the findings list.**
A design doc that documents *why* earlier attempts failed, not just the
final answer, is worth explicitly praising and preserving as a pattern
— it's what stops a future implementer from quietly reintroducing a
bug that "looks plausible" without knowing it was already tried and
reverted.

**End with a checkpointed implementation order, not just a flat list of
changes.** Sequence steps by dependency, mark which checkpoints are
"build-green but looks identical" versus "first point where the change
is actually visible/audible and needs a real look," and call out
explicitly which step (if any) touches files a *different*, recent piece
of work also touched — that's the step that should get its own isolated
worktree, so a regression is attributable to one thing at a time.

## 5. Spec/API-surface completeness (gap analysis)

For questions shaped like "what does our CLAP/VST3 host not implement
yet" or "what does this external format/protocol offer that we're not
using" — a coverage review against an external, authoritative reference
rather than a hunt for bugs in existing code.

**Establish ground truth first: what does this codebase actually
implement today, read directly from the code, not recalled or
assumed?** Grep the real call sites (which extensions/methods are
actually queried, not just defined somewhere in an ABI crate) before
comparing against the spec — `L.ClapExtensionsReview.md`'s own opening
section is the model: three explicit lists (what we offer to a plugin,
what we query on a plugin, what's defined in the ABI layer but never
actually called), each backed by exact file:line citations, before a
single gap is named.

**Tier findings by value-per-unit-of-work, not just by spec section
order**, and anchor every "why this matters" in a concrete, current
consequence — not a hypothetical one. The strongest example from this
project's own history: a plugin had already implemented its *own* half
of `clap.latency` (reporting real added latency correctly per spec),
while the host side never queried the extension at all — meaning that
plugin's own correct behavior was silently going nowhere, an audible,
real timing bug in any project using it, not a theoretical gap. That
"we already built half of this and it's currently inert" shape is worth
actively looking for — grep for spec-shaped code that exists but
appears to have no caller on the other side of the boundary.

**Verify against a real, independently-built artifact the moment one's
available — don't defer this until an implementation "feels done."**
Research and ABI transcription can be correct on paper and still miss a
real-world case a spec's own text left ambiguous. The concrete precedent
here: this project's VST3 ABI work was checked against a genuinely
third-party, independently-compiled plugin from the very first line of
code, specifically so any transcription error had something to fail
loudly against immediately — and it found a real case (a plugin
splitting its processor/controller into two separate classes) that had
been planned as "probably rare, scope out for v1" until the very first
real plugin tested against needed it anyway.

**Close with an explicit, ordered "if picking a starting point"
recommendation** — tiers alone don't tell a future reader which single
item to pick up first; state it directly, and say what it's
conditioned on (a bigger prerequisite feature, a blocked dependency)
when it's not simply "do the highest tier."

## 6. Re-verifying old findings across repeated passes

Do this whenever a new review touches ground a past review already
covered, or periodically for anything genuinely safety-critical (the
real-time audio path is the standing candidate in this codebase).

**Explicitly list every prior finding's current status, not just the
new ones found this time.** `Z.ArchitectureReview-20260917.md`'s own
convention: it built on two earlier documents (a literature-derived
checklist, then that checklist's first mapping onto the real code) and
closed by listing every single finding from the *previous* pass with
its current status, rather than only reporting what was newly found.
This is what actually proves a fix held, rather than merely having been
applied once and never re-checked — and it's what lets "this class of
bug hasn't recurred" become a real, checked claim instead of an
assumption.

**State the exact verification baseline every time** — the commit hash
and test/lint state the review was run against — the same way you'd
state it for a design-doc review (chapter 4). A review's findings are
only as trustworthy as the reader's ability to know exactly what state
of the code they describe.

**When a past finding turns out to have already been fixed, say so
plainly rather than silently dropping it from the list** — a reader
comparing this pass to the last one needs "fixed, confirmed" to read
differently from "never true in the first place" and differently again
from "still open." All three are real, distinct outcomes worth
recording explicitly.

## 7. Untrusted input: foreign file decoding and third-party plugin loading

Security review is a near-universal checklist category in general
software review — injection, unsafe deserialization, secrets in the
codebase — most of which doesn't map cleanly onto a local, single-user,
non-networked desktop app like this one. But this project does have a
real, specific untrusted-input surface, and it's worth a periodic,
deliberate look rather than assuming "it's not a server, so there's
nothing here":

- **Foreign audio/MIDI file decoding** (`symphonia` for WAV/AIFF/MP3/
  AAC/MP4-container formats, `midi_file.rs`'s own hand-rolled Standard
  MIDI File reader). A user importing a sample or a MIDI file is feeding
  this project content it didn't create — a malformed or adversarially
  crafted file reaching a panic, an out-of-bounds read, or a hang in the
  decode path is a real, plausible bug class distinct from anything
  exploitable remotely; check for it the same way any file-format parser
  gets checked, with attention to `midi_file.rs`'s own hand-rolled
  reader specifically, since a hand-rolled format parser hasn't had the
  years of fuzzing a mainstream crate like `symphonia` has.
- **`project.json` deserialization** (`project.rs`, hand-written and
  explicitly field-mapped, not a raw `#[derive]` on the runtime session
  structs — see this file's own doc comment for why). A corrupted or
  hand-edited project file crashing the app on Open, rather than failing
  with a clean error, is the realistic failure mode worth checking for —
  Rust's own memory safety already rules out the sharper "malicious
  project file achieves code execution" class this pattern would be
  worth checking for in a C/C++ equivalent.
- **Loading arbitrary third-party plugin binaries** (`clap_host.rs`/
  `vst3_host.rs`, `dlopen`-ing whatever `.clap`/`.vst3`/`.so` file the
  user points the host at). This is fundamentally different from the two
  points above: loading and running a plugin binary *is* arbitrary code
  execution, by design — that's what a plugin host does, and there's no
  "fix" for a user choosing to load an untrusted plugin any more than
  there's a fix for a user choosing to run an untrusted executable. Don't
  flag this as a finding; do treat the *host's own* code around the
  boundary (the `dlopen` call itself, symbol resolution, the ABI structs
  in `crates/clap_abi`/`crates/vst3_abi`) as real, security-relevant code
  worth the same FFI scrutiny section 11 of `StyleGuideAndTips.md`
  (now in `src/clap_host/CLAUDE.md`; VST3's section 12 in
  `src/vst3_host/CLAUDE.md`) already asks for — a wrong-vtable-slot bug in the ABI layer is a
  memory-safety bug regardless of whether the loaded plugin is trusted,
  because it's *this host's own* code reading memory at the wrong offset,
  not the plugin's.

**The actual review action**: when reviewing code that touches any of
these three boundaries, ask whether a malformed/adversarial input
reaches a `panic!`/unwrap/array-index-without-bounds-check versus a
handled `Result`/clean error message — and for the plugin-ABI case
specifically, whether a struct layout was transcribed from the real
spec header (never recalled from memory; see `StyleGuideAndTips.md`
section 11's own opening rule, in `src/clap_host/CLAUDE.md`) and whether it's been checked against a
real, independently-built plugin binary, not just a synthetic test
fixture (section 12's own precedent).

## 8. Dead code, stale suppressions and irrelevant comments

A whole-repo pass, run periodically rather than on a commit range: dead
code accumulates across many small changes, each of which looked fine on
its own. Chapter 2 checks comments inside one change; this chapter
sweeps the whole tree for what outlived its reason.

**Find what the compiler is being told to ignore.** Every
`#[allow(dead_code)]` (and every module-wide `#![allow(dead_code)]`, which
hides everything in the module) is a claim that the code will be used.
Test the claim instead of reading it: in a scratch copy outside the repo
(`git archive HEAD | tar -x -C <scratch>`, its own `CARGO_TARGET_DIR`),
strip the attributes and run `cargo check` for the app and once with
`--all-targets`, per project. The difference between the two runs
separates "dead in the product but used by a test" from "dead
everywhere"; both are findings, worded differently. The 2026-10-27 pass
found about 45 dead items behind 81 markers this way.

**Check each surviving reason against what has shipped.** A reason that
names a planned step ("arrives with C3–C5", "first caller is the
generator editor (G4)", "JACK will call it") is stale once that step is
in `docs/design-notes.md` as built while the code is still unused: the
plan went another way. Look up the step, then report the item as dead
with the stale reason quoted. "Kept for whenever" and "for a future X"
reasons are dead code too, under this project's no-back-compat rule,
unless the user decided to keep it (the 2026-10-18 Browser preset drop
methods are such a decision; say so and leave them).

**Keep what is not really dead.** A field that exists only to keep a
value alive for its `Drop` (a tuple field holding buffers a raw pointer
refers to), a field parsed so `deny_unknown_fields` accepts the input,
and `cfg_attr(not(target_os = "linux"), ...)` for code only another
platform's stub leaves unused all have a real reason; the marker should
state it in one short line.

**Irrelevant comments, repo-wide.** Apply chapter 2's three questions to
comments around the dead items and to any comment that names a plan
step, a date or a person: a comment whose subject no longer exists, a
justification for code nobody calls, a history narration ("used to",
"now", "the original bug") and a reason longer than the code it guards
(the 400-character `allow` reason at `app_samples.rs` was one) are
findings. Each one gets "delete" or a one-line replacement in the report.

**Report** a list grouped as: delete (dead everywhere, stale or no
reason), delete or move to tests (used only by tests), keep with a
better reason, and decided by the user (cite the decision). Like every
review here, it changes nothing until the user says so.

## 9. Do the features and decisions earn their cost?

The other chapters ask whether code is right. This one asks whether it
should exist in its current shape. It goes through the feature requests
and the user's recorded decisions, and asks which of them brought
unintended costs: code far more complex than the gain, CPU or memory spent
on an improvement few would hear, or options in the UI that few users
will understand or use. **It may challenge the user's assumptions and
decisions, and the recommendations behind them**: that is its job, and
Bram asked for it (2026-10-29). Run it after a feature series ships and
before a large review-fix plan is built, so that fixes are not spent on
code that should go.

**Use a reviewer who did not recommend the decisions.** Chapter 0's rule
holds twice over here. Many decisions were taken on an agent's
recommendation, and the agent that proposed a design tends to defend it.
Give the reviewer the record, not the reasons it was built.

**Inputs.** `docs/design-notes.md` (what each plan decided and what
shipped), the decision sections of the plans in `plans/` and
`plans/done/` (each answer is dated there), `git log --stat` for each
feature's commits, the benchmark numbers in those commit messages, and the
latest adversarial-review report (which features produced findings).

**For each feature, option or decision, weigh cost against benefit:**
- **Code cost.** Lines and files it owns, the extra paths it adds (a
  restart path, a cache, a worker, a second clock, a handover protocol),
  the special cases other code must now respect, and how many review
  findings it has produced. A feature that keeps producing majors is
  telling you its shape is wrong.
- **Run-time cost.** Its worst block and median from the benches, its
  latency, its memory (at 48 kHz *and* at 192 kHz), its main-thread time.
- **UI cost.** Each control, switch or menu entry it adds; whether a user
  who has never read the plan can tell what it does from its label;
  whether it defaults off (an option nobody turns on is still code
  everybody pays for).
- **Benefit, with evidence.** Can it be heard or seen? Prefer a measure to
  an opinion: a null test or an alias level in dB for a quality setting,
  a listening A/B, whether Bram's own songs use it, whether another DAW
  offers it (cite the manual, as plan-review question 5 does). An
  improvement under the noise floor of a typical mix, or one that needs a
  test signal to show, is barely noticeable.

**Questions that find the costly ones:**
- Would anyone notice if it were removed, or set to its simplest
  behaviour?
- Is there a cheaper path that gives most of the gain (a preview before a
  render, a fixed default instead of a switch, one rule instead of a list
  of exceptions)?
- Does the option exist because a decision was handed to the user rather
  than made? Two settings that nobody can choose between are one setting.
- Was it kept "just in case" or "for a future X" with no caller queued
  (chapter 8's rule applies to features too)?
- Did its cost grow after it was decided (a review found bugs, a memory
  figure turned out wrong, a second unit was needed)? Then the decision
  was taken on old numbers: ask again.
- Does it reverse or contradict an earlier decision, and is the reason
  stated?

**Verdicts.** One per item: keep; simplify (name the simpler shape);
shelve (revert it, with a `docs/design-notes.md` entry naming the commit
to revive from, the known bugs, and the signals that would show it is
needed after all); remove; or ask Bram. Shelving beats deleting a
feature that may come back: the git history keeps it, the entry keeps
the reasons.

**Worked example (2026-10-29).** Asked which choices drove up
complexity, Bram reversed five in one go: Keys Keep Tempo shelved
(three review findings, a 64 ms latency and a per-voice stretcher for a
niche use); later kept as ReviewFixes D15; the draft `clap.scratch-memory`
extension dropped (a slot scheme for up to eight buffers per plugin, for an extension few plugins use);
"view state is not unsaved work" replaced by one rule (everything saved
counts); the JACK placeholders deleted (code with no caller queued); and
offline stretch rendering given a cheap live preview, shown by one
static colour, in place of a Status line plus a partial mark. Recorded
in `plans/20261029.ReviewFixes.md`, section 6.

**Report** a table ranked by cost over benefit: the item and where it was
decided (plan and date), its cost (code, run time, UI), the evidence for
its benefit, the verdict and the cheaper alternative. End with the
questions for Bram in one go, each with a recommendation. Like every
review here, it changes nothing until Bram decides.

## 10. Portability: what would block a Windows or macOS port

Slimphonic is Linux-first and no port is planned yet (Bram, 2026-10-31: plans and reviews
check that nothing makes one harder than it needs to be). The pattern that keeps a port
possible is already in the code: one seam per OS-specific concern, a stub or an error
elsewhere, feature code that never names the OS. This chapter is the inventory to check
new work against, and the questions to ask of it.

**What is Linux-only today, and behind which seam** (checked 2026-11-07, master `05448352`, after the Windows prework W0..W6; the cross-check of 2026-11-06 counted 63 errors in 12 files, today it counts none). The Windows column is `docs/windows-port.md`'s answer; the handbook has the rows in full and every `// WINDOWS:` marker.

| Concern | Today | Seam | Windows answer |
|---|---|---|---|
| Real-time priority | `SCHED_FIFO`, RealtimeKit over D-Bus (`zbus`), `RLIMIT_RTTIME`, `pkexec` | `platform::rt` (`linux.rs`, `windows.rs`, `stub.rs`), `rt_priority.rs`, `app_rt_raise.rs` | MMCSS (`AvSetMmThreadCharacteristicsW`), each thread for itself |
| Monotonic clock | `clock_gettime(CLOCK_MONOTONIC)` | `platform::clock` | none: the `Instant` arm serves |
| Sleeping to a deadline (MIDI clock sender) | `clock_nanosleep`, `prctl` timer slack | `platform::sleep` | `thread::sleep` to the deadline |
| Shared libraries | `dlopen` (`RTLD_NOW\|RTLD_LOCAL`), eager open, VST3 raw handle, per-OS file names | `platform::dylib` | `LoadLibraryExW`; `InitDll` |
| Files and system facts | mode bits, `statvfs`, `renameat2` exchange, `getpwuid_r`, glibc version | `platform::fs` | no-ops, `GetDiskFreeSpaceExW`, `ReplaceFileW`, `None` |
| Processes | `/proc/<pid>`, `ExitStatusExt::signal`, `/proc/self/exe` | `platform::process` | `OpenProcess`, none, `current_exe` |
| Plugin run loop fds | `poll` with a zero timeout | `platform::fd`, `plugin_run_loop.rs` | not offered: no `posix_fd_support`, no `IRunLoop` |
| CPU count, memory, CPU pressure, stdout redirect | sysfs, `/proc/self/statm`, PSI, `dup2` | `platform::{cpu,memory,pressure,stdout}` | stubs and guesses; the OS's own counters if wanted |
| OS names for tables | `Os::CURRENT`, `target_folder` | `platform::os` | none: every per-OS table keys on it |
| Audio output and input | cpal (ALSA, PipeWire's ALSA layer); JACK (`libjack.so.0` by hand, cfg-gated Linux); libpulse capture and volume; `NoInputs` elsewhere | `audio_backend/` (`AudioBackend`, `AutoBackend`, `jack/`, `pulse_input.rs`, `pulse_volume.rs`, `no_inputs.rs`) | cpal's WASAPI host plus a callback-delivered backend in the shape of `jack/` |
| Plugin GUI embedding | X11 child windows and XEmbed (`x11rb`); CLAP `x11`, VST3 X11 platform type | `embedded_gui.rs`, `clap_host/gui.rs`, `vst3_host` | an HWND parent; CLAP `win32`, VST3 `HWND` |
| Waking the GUI on a file descriptor | `epoll` (the one OS arm outside `platform/`) | `fd_waker.rs` (`mod imp`, non-Linux arm compiles and wakes nothing) | an event or a thread and a channel; moving it into `platform/` is a follow-up |
| Online libraries' web view | WebKitGTK 4.1, `dlopen` in a child process | `online_libraries/child/` (`ffi`, `view`, `bench`, `check` gated; elsewhere `NOT_AVAILABLE`) | WebView2 |
| The web catalogue | `catalog/linux.json`, the "From web" rows, Manage plugins | `web_catalog::available_on`, `web_catalog/manifest.rs` | absent until a `windows.json` exists |
| Downloads and archives | system `curl`, `tar`, `unzip`, `ar`, `7z` | `web_catalog/tools.rs` (the only `Command`; `candidate_names` per OS) | `.exe` and `PATHEXT`; Windows 10+ ships `curl` and `tar` only |
| Plugin formats and folders | CLAP, VST3, LADSPA in Linux paths; `Contents/x86_64-linux` | `plugin_format.rs`, `plugin_library.rs`, each `scan.rs`, `ladspa.rs` | each OS's CLAP / VST3 folders and bundle subdir; no LADSPA |
| LADSPA | Linux only | `plugin_format::formats` | absent (decision 3) |
| FLAC / MP3 / OGG export | `libsndfile.so.1` by `dlopen` | `sndfile.rs` through `platform::dylib` | `sndfile.dll` or `libsndfile-1.dll`, beside the `.exe` or on `PATH`; without it only WAV |
| Bundled plugin binaries | `plugins/<crate>/<target triple>/x.clap` | `plugin_library::bundled_clap` | add `x86_64-pc-windows-msvc/` |
| Build target | `target-cpu=x86-64-v2` for `x86_64-unknown-linux-gnu` only | `.cargo/config.toml` | per-target flags; macOS is ARM (no x86 intrinsics are used today) |

How it stays true: `scripts/ritual.sh --windows-check` (`cargo check --all-targets` for
`x86_64-pc-windows-gnu`, on demand and in CI) fails on any error (the known list is empty) and on
any warning but dead code, so a Linux-only call that slips into shared code stops the build of a
foreign target. `only_platform_names_os_scheduling_calls` (`src/platform/mod.rs`) greps every
`.rs` under `src/` for `libc::`, `std::os::{unix,fd,linux}`, `libloading::os::`, `"/proc`,
`"/sys`, `"/tmp`, `Contents/x86_64-linux` and `.so"` in production lines; its allow-list (the
seams plus eight named exceptions, each with a reason in the test) is where a new exception must
be argued. `every_windows_marker_is_in_the_handbook` keeps `docs/windows-port.md` complete.

Settings and data folders already go through `dirs` (`settings.rs`), and paths through
`Path`/`join`; keep it that way.

**Questions for a review of new code:**
- **Does it call the OS outside a seam?** `libc::`, `/proc`, `/sys`, `/tmp`, `std::process::Command`,
  a `.so` name, an X11 or GTK call, a hard-coded `/` path: each must sit in one of the files in
  the table or in `platform/`, with a stub for other systems. A test already greps for `Command`
  outside `tools.rs` and for OS calls in the audio and pool code (`platform/mod.rs`); a new seam
  deserves the same kind of guard.
- **Does a new dependency build on all three?** Check its targets on crates.io or its docs. A
  Linux-only one goes under `[target.'cfg(target_os = "linux")'.dependencies]` and is reached
  only through a seam.
- **Does it assume x86-64?** SIMD needs a scalar path; no `std::arch::x86_64` without a
  `cfg` and a fallback.
- **Does it assume X11 or a Unix file system?** Window ids as `u32`/`u64` X11 handles, symlink
  or permission-bit logic, case-sensitive file names, `~` expansion done by hand.
- **Does it add Linux-only user-facing behaviour** (a `pkexec` prompt, a desktop-specific
  path in text)? Fine where it must be, but named as Linux-only where it is shown.

Severity: a new OS call outside a seam, or a non-portable dependency in shared code, is a
**Major**; an unavoidable Linux-only piece that sits behind a seam and says what the other
systems would need is fine and not a finding.


## 11. Work per trigger: what runs, how often, and what it costs

Why this chapter exists (Bram, 2026-11-10): the Samples tab lagged while a filter was set and
nothing changed. Every frame, it walked every library folder, copied every path, sorted all
paths in full natural order, lowercased every name, and then sorted the matches a second time,
which made the first sort pure waste. A once-a-second check also re-read the metadata of every
searched folder on the GUI thread. Many reviews had passed over this code without catching it:
- chapter 3 looks at cost only on the audio thread;
- the consistency review looks for the same thing done in several ways, not one thing done
  twice in a row;
- the tests checked what the Browser shows, with six-file libraries, not how much work each
  trigger does at a realistic size.

The lesson is wider than the GUI. **Every piece of work runs on some trigger.** A review that
only asks about one trigger misses waste on all the others.

### The trigger inventory (build it first)

Fill this table from the code before judging anything. One row per trigger; each cell records
what runs on that trigger and what its cost grows with.

| Trigger | Where it starts | Reviewed for |
|---|---|---|
| Per sample, per block | the audio callback, the parallel graph's workers, every plugin's `process` | chapter 3 (real-time safety); this chapter (repeated work) |
| Per GUI frame | `SlimphonicApp::update` and everything it reaches: `ui/`, `piano_roll.rs`, **and** the per-frame passes in `app_*.rs` and `main.rs` (publishing notes and automation, the plugin service, song-length and layout passes) | this chapter |
| Per viewport frame | each editor window's closure (immediate viewports also redraw with the root) | this chapter |
| Timers and sweeps | `request_repaint_after` callers, the plugin service interval, folder sweeps, `fd_waker`, pollers of any kind | this chapter |
| Per edit | undo snapshots, re-derived data (stretch, onsets, peaks), re-publishing after a change | this chapter |
| Per save | continuous save, versions, sweeps of unused files | this chapter, chapter 7 for safety |
| Per worker job | decode, derive, the web catalogue, the take writer, probes, `one_shot` jobs | this chapter |
| Offline renders | export, freeze, bake, bounce | this chapter |
| At start-up | plugin scans, catalogue load, quarantine re-check, settings and project load | this chapter |

### Questions for every row

1. **Does it do work whose inputs did not change since the last time it ran?** Walking a tree,
   sorting, ranking, lowercasing, `format!` per item, collecting into a new `Vec`, cloning
   paths or whole clips, recomputing filter coefficients, re-rendering an unchanged track.
   - Such work must be **memoized on its inputs**: a key of the query, a generation counter, or
     whatever the result depends on. Or it must be **done when the inputs change**: on the
     edit, the load, or a worker's result.
   - Per-frame work should scale with what is visible, not with what exists.
2. **Does it touch the filesystem or the OS where it shouldn't?**
   - `read_dir`, `metadata`, `is_dir`, `exists`, `canonicalize`, opening a file, a process or
     library probe.
   - These never run per frame or per block. On the GUI thread they run on an event, or on a
     worker through `one_shot::OneShot`.
   - A periodic check has an explicit interval, says why it needs that interval, and checks
     only what is on screen.
3. **Does its cost grow with the size of the data rather than with what changed or what is
   visible?** Then state the data size it was designed and tested for (a 10,000-file library, a
   5,000-note clip, 100 tracks, a three-hour project). A list that can grow unbounded needs
   memoization, incremental updates or `show_rows`.
4. **Is a result ordered and then reordered?** Sorted by path, then re-sorted by rank; filtered
   twice; a stable sort undone by a later one; a value computed and then recomputed downstream.
   The first one is waste. Remove it, or let the later step rely on it.
5. **How often does this trigger actually fire?** Check what drives it. GUI frames come every
   frame during playback, at 10 Hz with a plugin loaded, and on pointer movement. Saves can come
   every few seconds with continuous save. A 5 ms cost that is harmless once costs 30 % of a
   core at 60 fps.

### Long sessions

No short test notices what grows over hours. For every cache, history, log, ring, queue and
per-instance table, ask:
- **What bounds it?** A capacity, an eviction rule, a trim, or nothing.
- **What empties it?** Project close or reopen, a plugin swap, a track delete, or nothing.
- **Does reopening a project, or swapping a plugin many times, leak** a thread, an fd, a mapped
  library, or memory?

A cache with no bound that the user can grow (folder listings, image thumbnails, waveform
peaks, undo history) is a finding. **Proof:** the long smoke run
(`SLIMPHONIC_SMOKE=1 SLIMPHONIC_SMOKE_SECS=600`), with the process's resident memory sampled at
the start and at the end (through `platform::memory`). It must not grow after warm-up.

### The counting pass (cheap, first)

Grep everything the triggers above reach for the usual suspects, then read only those call
sites. That means **all of `src/`**, not just the UI folders: the per-frame passes live in
`app_*.rs` and `main.rs` too.

    grep -rnE --include='*.rs' --exclude='*tests*.rs' \
      '\.sort(_by|_unstable|_by_key)?\(|to_lowercase\(|read_dir\(|\.metadata\(|\.is_dir\(|canonicalize\(|\.collect::<Vec|\.clone\(\)' \
      src

For each hit:
- establish which trigger reaches it (follow the callers up to a draw function, `update`, a
  timer, an edit, a save, a worker or the callback);
- establish whether its inputs can change between two firings of that trigger.

For the bundled plugins (`plugins/*`, `crates/*`), the same question applies per block and per
sample: does a coefficient, a table or a smoothing target get recomputed while its parameter
stands still?

### Proof a fix holds

- **A test hook that counts the expensive call.** For example a counter on the cache, or a
  `#[cfg(test)]` call counter. Assert that it runs **once** over several firings while nothing
  changes, and again only after an input change. This is the regression guard; a timing alone
  is not.
- **Realistic fixture sizes** for anything whose cost grows with data. Generate them in the
  test's temp folder (thousands of files, thousands of notes), never on the user's libraries.
  **A test at toy size proves correctness only, not cost, anywhere in this guide.**
- Where the cost matters, a line in `bench_gui_frame`, or a sibling `bench_*` test, old vs new.

### Severity

- **Major:**
  - a filesystem call per frame on the GUI thread;
  - per-trigger work that grows with data the user can make large (libraries, clips, tracks, a
    plugin's parameter list, session length);
  - an unbounded cache the user can grow.
- **Minor:** a redundant ordering, or per-trigger allocation over a small fixed set.
- **Not a finding:** work that is cheap and bounded by what is visible or what changed.

## 12. Does every control do what its user expects?

The other chapters start from the code and ask whether it is right, fast or needed. This one
starts from the panel: a musician reads a name, turns a knob and expects something to happen.
Does it, in every mode the control is shown in?

**Why it exists (Bram, 2026-12-19, after the Sampler's Xfade):** the knob was drawn, saved,
automated and tested for three months, and did not work in any loop mode.
- In Forward it faded into the audio *after* Loop Start and then jumped back to Loop Start: the
  jump was moved, and was often larger than with no fade.
- In Ping-Pong it did nothing. The doc comment said "no crossfade applied for this mode yet";
  the panel drew the fade region all the same.
- Let go inside the fade, Fwd + release jumped.

Every earlier review passed it, because the code was consistent with itself. The one test checked
that the blended value lay *between* its two sources, which is true of a wrong blend too.

### Method

1. **List the controls of the scope** (one panel, one window, one menu; never "the whole UI" for
   one reviewer): every knob, pill, dropdown, field, menu entry, key and drag, and every drawing
   that claims to show a setting (a region, a marker, a curve, a meter). One row each: name, hover
   text, the modes in which it is shown active.
2. **Write the expectation down before reading the code.** One sentence per control, from its
   name, its hover text and what the same control does in two other well-known products (look it
   up, do not recall it). An expectation written after reading the code describes the code.
3. **Follow the control to its end, once per mode.** Widget, parameter, state, and the code that
   uses it; the end is a sample, a pixel, a file or a sent event, never "the value is stored".
   Every `match` on a mode along the way is a place where one arm can leave the control out.
4. **Measure the promise; do not stop at reading.** Render the same note with the control at its
   lowest, middle and highest value and measure what the name promises: the step at the loop
   point for a crossfade, dB per octave for a slope, milliseconds for a time, cents for a tuning,
   level for a gain. A ten-line calculation is enough to settle a suspicion, as it did for Xfade.

### Questions for every row

- **Is it dead in some mode?** Shown active but without effect is the Ping-Pong case. Either it
  works there or it is drawn inactive and says why.
- **Does all of its travel do something,** in one direction, with the effect the name gives it?
  Look for a silent cap, a dead end stretch, a sign turned round, a unit that is not the one shown.
- **Is the default neutral or sensible,** and does off mean off, bit for bit where that is claimed?
- **When something limits it, is the user told?** A fade capped by the audio available, a value
  clamped to the sample, a feature that needs a saved song.
- **Does the drawing show what is used,** or what was asked for?
- **Does it hold in combination?** Released half-way through, reversed, stretched, automated,
  moved while a note sounds; after undo, after save and reopen, after Freeze; in an export as in
  playback.
- **Do two controls promise the same thing,** or does one quietly overrule the other?
- **Does the hover text state the effect,** truthfully, for the mode the panel is in?

### The counting passes (cheap, first)

- **Confessions in comments** beside anything a control reaches:

      grep -rnE --include='*.rs' --exclude='*tests*.rs' \
        '\byet\b|not implemented|no[- ]op|for now|has no effect|is ignored|unused in|TODO' \
        src plugins crates

  Each hit is either true and shown to the user (inactive, with a reason), or a finding.
- **Parameters by consumer:** for each parameter id, the places that read it outside the panel,
  the state code and the tests. None is a dead control; one that is read in only some arms of a
  mode `match` is a suspect.
- **Tests by what they prove:** for each control, would any test fail if the control were
  disconnected, and would any fail if it did the wrong thing? "The value changed", "the output
  differs" and "the result lies between two values" prove neither.

### Proof a fix holds

A test that measures the promised effect in its own unit, against a threshold a listener would
care about, as a table over every mode that shows the control, with the uncontrolled case beside it
(the same loop without a fade does have the step). See it fail on the old code.

### Severity and report

- **Major:** a control with no effect, the opposite effect or a harmful one, in a mode that shows
  it active; a drawing that shows something that does not happen.
- **Minor:** a dead part of the travel, an unexplained limit, a hover text that promises more or
  other than the control does.
- **Not a finding:** a control that works as named but that you would have designed differently.
  If the expectation itself is open (two products disagree), report both and leave it to the user.

Report one line per control, the good ones included ("works, measured"): the list shows what was
checked. Each finding gives the expectation, what happens instead, the measurement and the
`file:line` where the chain breaks. The reviewer changes nothing.
