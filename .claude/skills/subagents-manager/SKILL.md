---
name: subagents-manager
description: How the managing session delegates Slimphonic work to subagents and merges it back. The brief, the worktree, review, cherry-pick, merge check, benchmarks, stall watch. Load before spawning any implementer, explorer or reviewer agent, before merging an agent's commit, and whenever deciding whether to do a change inline or delegate it.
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
- **Models** (Bram, 2026-12-12): explorers and mechanical units (moves, renames, registrations)
  on Haiku, feature and DSP units on Sonnet, reviewers on Opus. Pass `model` when you spawn.
- **Two or three implementers at once** (Bram, 2026-12-24: "you seem faster with two to three
  agents in parallel and I have not experienced problems using the computer"), each on its own
  area, worktree, branch and target folder. Never more: they share one build queue
  (section 3), and a fourth only waits. Read-only explorers and reviewers run beside them.

## 2. Diagnose before you brief

Read the code until you can name the mechanism, the owning files with line ranges and
the test that proves the fix. If you cannot write those three things, you do not
understand the task well enough to hand it off. When the owning file is unknown, spawn
an `explorer` with one narrow question first; its answer becomes the brief. The
implementer must never have to hunt.

Two premises that were wrong in plans of 2026-12 and cost a review round each: check them
before the brief, with an explorer when needed.

- **Where the event arrives.** For a click, drag or drawing change, trace which function
  actually sees the input before planning a filter there (a plan changed a hit test the clicks
  never reached).
- **"Only X changes."** A claim that an edit touches only some pieces is checked against the
  code (a plain track reorder rekeys unmoved tracks' `order_keys`).

## 3. Set up the worktree yourself

Each implementer has **its own worktree and its own warm build folder**, kept from unit to
unit (Bram, 2026-11-05: compiling was most of every unit's time; a cold target rebuilds every
dependency). **Every command that compiles the app goes through `scripts/buildq.sh <command>`**:
one app build at a time, in line. Agents write the whole unit before they queue, and put clippy
and their tests in one turn. While Bram makes music or tests, nothing builds: agents write their
code and wait for your word, or build under `nice -n 15` with `CARGO_BUILD_JOBS=3`.
On Windows the queue is `scripts\buildq.ps1` and the bundle check `scripts\check.ps1`.

```
git worktree add -b <unit> .claude/worktrees/agent2 master
ln -s <main>/plans .claude/worktrees/agent2/plans   # gitignored, never committed
```

Give the agent `.claude/worktrees/agent2`, `CARGO_TARGET_DIR=~/.cache/slimphonic/agent2-target`,
`CARGO_INCREMENTAL=1` and `CARGO_BUILD_JOBS=6` (all spelled out in the brief's command prefix),
and say the target is shared: never clean it. In your own shell, start every command with
`cd <worktree> &&` and reach the main checkout with `git -C <main>`: a bare `cd` to the main
checkout moves the session there.

**Incremental compilation is ON for agents** (measured 2026-11-26, power-saver, one-line edit in
`src/piano_roll/`, then `cargo test --no-run`): 27-32 s with `CARGO_INCREMENTAL=1` against 78-108 s
with 0; an edit plus one test filter 33 s against 87 s. A cold build is slower with it on (148 s
against 111 s) and the folder is bigger (8 GB against 3 GB after one cycle; it grows without bound:
15 GB filled the disk on 2026-11-06), which is why it was off while the disk was at 3-5 GB. The disk
has about 80 GB free since 2026-11-25, so: before each unit check `df -h /` and
`du -sh ~/.cache/slimphonic/agent2-target`; when the folder is past about 30 GB or the disk under
about 25 GB free, delete `~/.cache/slimphonic/agent2-target/debug/incremental` (ours; the compiled
dependencies stay). No other pruning is needed. Memory, not disk, is the limit on this machine
(14 GB): never let two builds of the app run at once, the merge check included (two were killed
on 2026-11-24; `scripts/buildq.sh` sees to it), and never let two worktrees build in one target:
cargo can call the other one's build fresh and run its code.

## 4. The brief

Spawn with `subagent_type: implementer` (its definition in `.claude/agents/implementer.md`
carries the standing rules, so the brief holds only the task). Use these headings,
in this order, and keep the whole brief under about a page:

- **Goal**, one sentence, in the user's terms.
- **Mechanism**: what is wrong or missing and why, as you verified it.
- **Change**: each file with the line range and what to do there. Name the primitive to extend
  (the function, the struct, the test helper) and say "no second mechanism". A
  user-visible wording (a title and an F1 row count too) is Bram's: give the brief his approved
  text to the letter. When he is away and none is approved, the manager proposes the text in
  the brief (agents never invent one); it is built, merged and kept on a "wordings to confirm"
  list for him (Bram, 2026-12-11).
- **Line budget**: production and tests apart; the report is compared with it. It is a signal,
  not a wall: the implementer commits simple code up to half over it and stops beyond that. A unit that must
  come out smaller says so, with "stop when half the budget is spent and report what costs the
  lines".
  Count 10 to 25 lines for each behaviour rule, then add half (Bram, 2026-12-13): your own
  estimate is usually low. Tests are where units overran in 2026-12: `rustfmt` roughly doubles a
  frame test that builds pointer input. Give both numbers as explicit stop lines ("production
  +70, stop at +105") and say "count `git diff --numstat` BEFORE committing".
- **Pinned values**: when the change can move a golden hash or a bit-identity figure, the brief
  says "STOP and report, do not re-pin"; the reviewer is asked for the cause (`CLAUDE.md`).
- **Test home**: the test file to extend and the fixtures to use (`docs/recipes.md`).
- **Guards you will hit**: the entries of `docs/guards.md` this change touches (new file
  Map row, process spawning, button audit ...).
- **Plan**: `<absolute path in the main checkout>` (`plans/` is gitignored; the worktree
  symlink makes it readable).
- **Reading list**: the files above plus at most one area `CLAUDE.md` or `docs/` file,
  then the words "nothing else".
- **Tests**: name the few cases that prove the behaviour rules, as a table where the rule repeats
  over items; the implementer's six test rules apply (`.claude/agents/implementer.md`). Eight to
  twelve named tests per small unit was most of 2026-12-05's test volume: name fewer.
- **Proof**: clippy and the filtered test commands (section 8 says when a unit runs its own
  ritual; never the smoke run). Name every test case to write.
- **Done when**: a short checklist the report must answer, with "saw each new test fail without
  its code: yes/no" per test (a test that passes with its code removed goes).
- **Worktree, target dir, attribution lines** for the commit (the implementer's model
  on the `Co-Authored-By` line and this session's `Claude-Session` URL).
- **Out of scope**: the adjacent BEHAVIOUR that must not change, with the reason, not a list of
  files it may not open: a fenced file made an implementer wrap two shared helpers instead of
  changing them (2026-12-13). The implementer may cross a fence for simpler code and reports it.

## 5. Review and merge

**Every unit gets an independent review before it merges; this is never the step to save time on**
(Bram, 2026-12-05). Spawn a fresh read-only reviewer (`general-purpose`, Opus) that did not write
the commit, give it the commit hash and the questions that matter for this change, not your
opinion of it, and have it read through `git show` only. Small units and deletion-only units
included; reading the diff yourself (step 1 below) comes on top, it is not the review. On
2026-12-05 every review of the day found a real bug or 40 to 85 removable lines. Its findings
become a follow-up unit before the merge; a finding that only guards a rare, visible or temporary
state is dropped at this point, not briefed (`CLAUDE.md`, "Pre-1.0", and the owner's rules on
transient states and unused audio). Ask each reviewer first what can go (file:line, lines saved)
and which new tests cannot fail,
then for correctness; a follow-up that only trims gets a negative line budget. When two reviewers
disagree, settle it from the code; only what the code cannot settle goes to Bram, with both
positions. Units that only make sense together merge in one push.

1. Read the diff with `git -C <worktree> show <hash>`, not the agent's summary. Scan
   any egui change for `ctx.`/`ui.` calls inside `memory_mut`/`memory`/`input`
   closures (a deadlock the tests cannot catch).
2. `pgrep -x slimphonic`: when Bram's app runs, do not merge and do not smoke; tell him and wait.
   `git status --short` on the main checkout: if the user's uncommitted edits overlap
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
   run, so two rituals never play at once. The check counts only when you have read its
   `ritual: OK` line: a wrapper script in the session scratchpad was gone after a reboot, the
   check never ran, and a cherry-pick sat unverified and unpushed (2026-12-19).
5. Check the ritual's "files past 4,000 lines" warning: a file new to the list gets a split
   queued as its own unit (agents never bend code around the limit).
6. `git push origin master`, then `git worktree remove -f -f .claude/worktrees/agent2`
   and `git branch -D <unit>`; the build folder stays for the next unit. Delete the branch on `origin` too if it was ever pushed.
7. Report to the user: what changed, where it lives, what was verified, what was left
   out and why. An example or a figure taken from an agent's report is checked against the
   code or a test before it is relayed (a wrong example reached Bram on 2026-12-19). Ask first only for anything risky (a schema change, a plugin-swap lock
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

## 8. The ritual: once per bundle

A unit proves itself with clippy (`--all-targets -D warnings`) and the tests it touches, then
commits. You run `scripts/ritual.sh --auto --base master --no-smoke` ONCE, over the bundle: a
branch on `master` with the reviewed units cherry-picked (2026-12-24: three to seven units a
bundle, six bundles in a day). A unit that merges alone runs its own ritual before its commit,
as before. The smoke run plays out loud: only you run it, on `master`.

The order that saved the time:
- **Review while it tests.** The reviewer reads the unit's working tree as soon as its code is
  written, a delta review follows the commit. A test mutation seen there is named, not counted.
- **One script waits and merges:** ritual OK, last review OK, app closed, `origin/master` an
  ancestor; then fast-forward, `--merge-check`, `--windows-check`, push, release build. Start it
  before the ritual ends (`BUILDQ_FIRST=1` puts both ahead of the agents).
- **What is not ready stays out.** A bundle never waits for its slowest unit, and a unit whose
  review found a way to lose work goes to the next one.

- **After a cherry-pick onto `master`:** `scripts/ritual.sh --merge-check` before the push.
  When the merged tree differs from the tested tip (a conflict, another commit under it), run
  `scripts/ritual.sh --auto --base origin/master` on it instead.
- **When the ritual fails,** the failing test names the module; `git log --oneline
  master..HEAD -- <file>` names the unit. Small breakage is fixed by that unit's implementer;
  anything else goes back as its own fix unit.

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
