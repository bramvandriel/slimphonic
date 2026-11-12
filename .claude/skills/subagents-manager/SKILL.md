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
git worktree add -b <unit> .claude/worktrees/agent master
ln -s <main>/plans .claude/worktrees/agent/plans   # gitignored, never committed
```

Give the agent `.claude/worktrees/agent`, `CARGO_TARGET_DIR=~/.cache/slimphonic/agent-target`
and `CARGO_INCREMENTAL=1` (spelled out), and say the target is shared: never clean it.
About 4 GB stays there between units, but its `debug/incremental` grows without bound (15 GB filled the disk on 2026-11-06): before each unit check `df -h /`, and under about 15 GB free delete `~/.cache/slimphonic/agent-target/debug/incremental` and `release/` (ours; the compiled dependencies stay). Never let two worktrees build in it at once: cargo
can call the other one's build fresh and run its code. A second implementer running in
parallel (a catalogue-only unit) gets its own path and target under `$CLAUDE_JOB_DIR/tmp/`.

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
- **Proof**: the filtered test commands, then `scripts/ritual.sh --auto --no-smoke` (never
  the full ritual: the smoke run plays the song out loud, and only the managing
  session runs it, once, on `master` after the merge; Bram, 2026-10-18)
  (`--crate`/`--plugin` for a crate or plugin). Name every test case to write.
- **Done when**: a short checklist the report must answer.
- **Worktree, target dir, attribution lines** for the commit (the implementer's model
  on the `Co-Authored-By` line and this session's `Claude-Session` URL).
- **Out of scope**: the adjacent things it must not touch.

## 5. Review and merge

1. Read the diff with `git -C <worktree> show <hash>`, not the agent's summary. Scan
   any egui change for `ctx.`/`ui.` calls inside `memory_mut`/`memory`/`input`
   closures (a deadlock the tests cannot catch).
2. `git status --short` on the main checkout: if the user's uncommitted edits overlap
   the changed files, stash them aside first; otherwise cherry-pick.
3. `git cherry-pick <hash>` onto `master` in the main checkout. Never checkout or
   switch branches there.
4. Check master on top of what the agent checked. The agent ran `scripts/ritual.sh --auto
   --no-smoke` on its commit. If master did not move since the agent's base, the
   cherry-picked tree is exactly the tree it checked (`git diff <agent-commit> HEAD` is
   empty): run `scripts/ritual.sh --merge-check` on master. It takes the tier over the
   unpushed commits (`origin/master..HEAD`): full gets the release build and both smoke runs
   (audible, the managing session's alone); docs and normal print "no smoke needed" and pass
   (`--dry-run` shows the decision first; `--smoke-only` still forces the smoke runs).
   If master moved, or the diff is not empty, run `scripts/ritual.sh --auto` on master.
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
