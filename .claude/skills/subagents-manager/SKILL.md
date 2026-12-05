---
name: subagents-manager
description: How the managing session delegates Slimphonic work to subagents and merges it back. Load before spawning any implementer or explorer agent, and when deciding whether to delegate at all.
---

# Delegating work in Slimphonic

The user (Bram) works directly on `master` and plays the app from the main checkout.
Agents build in worktrees; the managing session reviews, merges by cherry-pick, pushes
and reports. Agents never merge or push.

## 1. Delegate or do it inline

- **Inline** when the cause is known and the change fits one file or a few dozen lines.
  Delegation roughly doubles the spend on such a fix: a brief, a wait, a review, a merge.
- **Delegate** when the work is long, when several units are independent, or when the
  value is a fresh pair of eyes (a review).
- **One implementer at a time.** A second implementation agent may run only on files
  that cannot overlap (a data-only catalogue unit beside an app unit). Read-only
  explorers and reviewers may run in parallel with anything.

## 2. Diagnose before you brief

Read the code until you can name the mechanism, the owning files with line ranges and
the test that proves the fix. If you cannot write those three things, you do not
understand the task well enough to hand it off. When the owning file is unknown, spawn
an `explorer` with one narrow question first; its answer becomes the brief. The
implementer must never have to hunt.

## 3. Set up the worktree yourself

Implementers run one at a time, so they share **one worktree path and one warm build
folder** (Bram, 2026-11-05: compiling was most of every unit's time; a cold target per unit
rebuilt every dependency for both toolchains). The path stays the same from unit to unit,
so cargo's fingerprints keep matching and only the changed crate rebuilds.

```
git worktree add -b <unit> .claude/worktrees/agent2 master
ln -s <main>/plans .claude/worktrees/agent2/plans   # gitignored, never committed
```

Give the agent `.claude/worktrees/agent2`, `CARGO_TARGET_DIR=~/.cache/slimphonic/agent2-target`,
`CARGO_INCREMENTAL=1` and `CARGO_BUILD_JOBS=6` (all spelled out in the brief's command prefix),
and say the target is shared: never clean it.

**Incremental compilation is ON for agents** (measured 2026-11-26, power-saver, one-line edit in
`src/piano_roll/`, then `cargo test --no-run`): 27-32 s with `CARGO_INCREMENTAL=1` against 78-108 s
with 0; an edit plus one test filter 33 s against 87 s. A cold build is slower with it on (148 s
against 111 s) and the folder is bigger (8 GB against 3 GB after one cycle; it grows without bound:
15 GB filled the disk on 2026-11-06), which is why it was off while the disk was at 3-5 GB. The disk
has about 80 GB free since 2026-11-25, so: before each unit check `df -h /` and
`du -sh ~/.cache/slimphonic/agent2-target`; when the folder is past about 30 GB or the disk under
about 25 GB free, delete `~/.cache/slimphonic/agent2-target/debug/incremental` (ours; the compiled
dependencies stay). No other pruning is needed. Memory, not disk, is the limit on this machine
(14 GB): never let two builds of the app run at once (two were killed on 2026-11-24), and never let
two worktrees build in one target: cargo can call the other one's build fresh and run its code. A
second implementer running in parallel (a catalogue-only unit) gets its own path and target.

## 4. The brief

Spawn with `subagent_type: implementer` (its definition in `.claude/agents/implementer.md`
carries the standing rules, so the brief holds only the task). Use these headings,
in this order, and keep the whole brief under about a page:

- **Goal**, one sentence, in the user's terms.
- **Mechanism**: what is wrong or missing and why, as you verified it.
- **Change**: each file with the line range and what to do there.
- **Test home**: the test file to extend and the fixtures to use (`docs/recipes.md`).
- **Guards you will hit**: the entries of `docs/guards.md` this change touches (new file
  Map row, process spawning, button audit ...).
- **Plan**: `<absolute path in the main checkout>` (`plans/` is gitignored; the worktree
  symlink makes it readable).
- **Reading list**: the files above plus at most one area `CLAUDE.md` or `docs/` file,
  then the words "nothing else".
- **Ritual**: one line, `Ritual: unit checks` or `Ritual: full` (section 8 says which).
- **Tests**: name the few cases that prove the behaviour rules, as a table where the rule repeats
  over items; the implementer's six test rules apply (`.claude/agents/implementer.md`). Eight to
  twelve named tests per small unit was most of 2026-12-05's test volume: name fewer.
- **Proof**: the filtered test commands, then for a full-ritual unit `scripts/ritual.sh --auto --no-smoke` run before the commit, judging the unit's own changes (never
  the full ritual: the smoke run plays the song out loud, and only the managing
  session runs it, once, on `master` after the merge; Bram, 2026-10-18)
  (`--crate`/`--plugin` for a crate or plugin). Name every test case to write.
- **Done when**: a short checklist the report must answer.
- **Worktree, target dir, attribution lines** for the commit (the implementer's model
  on the `Co-Authored-By` line and this session's `Claude-Session` URL).
- **Out of scope**: the adjacent things it must not touch.

## 5. Review and merge

**Every unit gets an independent review before it merges; this is never the step to save time on**
(Bram, 2026-12-05). Spawn a fresh read-only reviewer (`general-purpose`, Opus) that did not write
the commit, give it the commit hash and the questions that matter for this change, not your
opinion of it, and have it read through `git show` only. Small units and deletion-only units
included; reading the diff yourself (step 1 below) comes on top, it is not the review. On
2026-12-05 every review of the day found a real bug or 40 to 85 removable lines. Its findings
become a follow-up unit before the merge; a finding that only guards a rare, visible or temporary
state is dropped at this point, not briefed (`CLAUDE.md`, "Pre-1.0", and the owner's rules on
transient states and unused audio). Ask each reviewer which new tests cannot fail and what could
be deleted.

1. Read the diff with `git -C <worktree> show <hash>`, not the agent's summary. Scan
   any egui change for `ctx.`/`ui.` calls inside `memory_mut`/`memory`/`input`
   closures (a deadlock the tests cannot catch).
2. `git status --short` on the main checkout: if the user's uncommitted edits overlap
   the changed files, stash them aside first; otherwise cherry-pick.
3. `git cherry-pick <hash>` onto `master` in the main checkout. Never checkout or
   switch branches there.
4. Check master on top of what the agent checked. The agent ran `scripts/ritual.sh --auto
   --no-smoke` on its changes before committing. If master did not move since the agent's base, the
   cherry-picked tree is exactly the tree it checked (`git diff <agent-commit> HEAD` is
   empty): run `scripts/ritual.sh --merge-check` on master. It takes the tier over the
   unpushed commits (`origin/master..HEAD`): full and plugin get the release build and both smoke runs
   (audible, the managing session's alone; a plugin-tier range keeps them because the committed
   `.clap` is what the song plays); docs and normal print "no smoke needed" and pass
   (`--dry-run` shows the decision first; `--smoke-only` still forces the smoke runs).
   If master moved, or the diff is not empty, run `scripts/ritual.sh --auto --base origin/master` on master.
   `ritual.sh` holds a machine-wide lock (`/tmp/slimphonic-smoke.lock`) around the smoke
   run, so two rituals never play at once.
5. Check the ritual's "files past 4,000 lines" warning: a file new to the list gets a split
   queued as its own unit (agents never bend code around the limit).
6. `git push origin master`, then `git worktree remove -f -f .claude/worktrees/agent`
   and `git branch -D <unit>`; the build folder stays for the next unit. Delete the branch on `origin` too if it was ever pushed.
7. Report to the user: what changed, where it lives, what was verified, what was left
   out and why. Ask first only for anything risky (a schema change, a plugin-swap lock
   window, a deleted feature).

## 6. Watch the cost

A one-file fix should cost an implementer about 40k tokens. The task notification
reports tokens and tool calls. When an agent spent far more, open the first ten tool
calls of its transcript: nearly always it read the long instructions and whole files it
never edited. Fix the brief or the agent definition, not the agent. The implementer's
report ends with what it had to read that the brief should have named; fold that into
the next brief.

## 7. Watch for stalls

Nothing reports a hung agent: a stalled implementer looks exactly like a busy one, and the
whole queue waits behind it (eight hours on 2026-11-24, found only when Bram asked).

- A unit normally takes 20 to 50 minutes, and its longest silent stretch is one ritual
  run (about seven minutes). When you spawn or resume an implementer, note the time. If
  no report has arrived after **45 minutes**, check, in this order: the worktree
  (`git -C <worktree> log -1`, `git -C <worktree> status --short`), the processes
  (`ps -eo pid,etime,args | grep -E "cargo|rustc|ritual" | grep -v grep`), and the
  age of the agent's output file (`ls -l`, never read it).
- Edits or a commit and a live cargo process: it is working; check again in 15 minutes.
- No cargo process and an output file older than 15 minutes: it has stalled. Resume it
  with `SendMessage` ("continue from your uncommitted edits; rerun any lost command in
  the foreground"), and end by pid any shell of its own that has been waiting for hours.
- In a background session with no user turn to wake you, schedule the check yourself when
  you spawn (a one-shot scheduled wakeup 45 minutes out); cancel or ignore it once the
  report is in. Every status message to Bram while an agent runs says when it last
  showed life.
- The implementer's side of this is "Never stall" and "Fail fast" in
  `.claude/agents/implementer.md`: do not repeat those rules in a brief.

## 8. The full ritual once per branch, not once per unit

Bram, 2026-11-24. A whole-app ritual is about seven minutes; six chained units paid it six
times (and most twice) for one feature.

- **Units chained on one branch:** every unit but the last gets `Ritual: unit checks` in its
  brief: the implementer's fail-fast set (fmt, clippy with warnings denied, the tests of the
  modules it changed and of the modules that read what it changed) plus the own ritual of each
  crate or plugin it touched. You still read each commit before the next unit builds on it.
- **The last unit of the branch, and any single-unit branch:** `Ritual: full`, which is
  `scripts/ritual.sh --auto --no-smoke` on that unit's changes (a clean tip is checked with
  `--base <branch base>`). A docs unit at the end
  of a branch is a fine carrier for it.
- **Nothing reaches `master` without it:** before the cherry-pick, the branch tip must have
  a clean full ritual in its implementer's report; then `--merge-check` on `master` as in
  section 5. If you add a fix commit after the last unit, the ritual runs again on the new tip
  (run it yourself in the worktree with the agent target, or brief it).
- **When the end-of-branch ritual fails,** the failing test names the module; `git log
  --oneline master..HEAD -- <file>` names the unit. Small breakage is fixed by the last
  implementer; anything else goes back as its own fix unit.
- **Keep the per-unit full ritual** for a unit that changes a schema, an audit test, a
  shared widget or a type many files read (the cases where a far-away test breaks): say so
  in the brief with `Ritual: full`.

## 9. Benchmarks once per branch, by the managing session

Bram, 2026-11-24. An implementer's benchmark needs a release build of the app's tests in the
agents' build folder: over ten minutes from cold, twice (before and after), and it has timed
out and stalled units. The main checkout's release build is warm from the merge check.

- A brief never asks an implementer for `bench_mix_callback`, `bench_clap_host` or any other
  app benchmark. It may ask for a crate's or plugin's own small ignored bench.
- For a branch that changes DSP or the audio path, run the benchmarks yourself on `master`
  after the cherry-pick and before the push, while no agent is building:
  `cargo test --release bench_ -- --ignored --nocapture --test-threads=1`, old against new
  in one process (`SLIMPHONIC_BENCH_BASELINE=<dir of the old .clap files>`, taken from
  `git show origin/master:<path>` into a scratch folder; `SLIMPHONIC_BENCH_COMPARE=1` to
  bit-compare), with `powerprofilesctl get` noted. Separate-binary old/new of
  `bench_mix_callback` has about 2.5 % folder bias and bimodal runs on this laptop: under
  about 4 % is noise.
- A regression found there goes back as a fix unit before the push (reset the pick with
  `git reset --hard origin/master` only when nothing else is unpushed; otherwise revert).
- Report the figures to Bram with the merge.
