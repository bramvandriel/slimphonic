---
name: consistency-review
description: Slimphonic's whole-codebase hunt for missing abstractions, accumulated exceptions and inconsistent mechanisms, in every layer (engine, threads, backends, plugin hosting, persistence, session model, UI). Produces a ranked list of opportunities with evidence and an effort/impact estimate for Bram; never fixes anything. Load before running such a review or briefing agents for one.
---

# Consistency review: find what the code does in more than one way

A normal review (`AdversarialReviewGuide.md`) checks a range of commits. Its question is whether
the code is right. This review reads the whole code base and asks a different question:
**where does the code answer the same question, run the same back-and-forth, or manage the same
lifecycle in more than one way?** Each answer is a chance to make the code smaller, more
consistent, or easier to understand. Examples: a shared primitive, a new kind, a named state, one
helper in place of several copies.

Why it exists: on 2026-11-09 Bram spotted something no review had found. The MIDI child of a
hardware Bus had piled up about a dozen exceptions, and three Instrument behaviours still leaked
onto it. Each exception looked reasonable in its own commit. The pattern only showed across files
and weeks. This review is built to find that kind of pattern.

## The one rule about outcomes

**Never fix anything.** Each wave ends with a ranked list for Bram, each item with an
effort/impact estimate (format below). Nothing is changed until he picks items, not even an
"obvious" one, a docs line, or a test. Picked items then become units under
`subagents-manager`, one implementer each.
- A correctness or real-time bug found on the way goes in its own section at the top of the
  report. It stays unfixed like everything else.
- The next wave starts only on Bram's word.
- The only file the review writes is the counting table (below).

## The four shapes to look for

1. **The same question, answered in several ways.**
   - Look for a behaviour gated by a role flag or an exception: `&& !x.is_y()`, an
     `.is_none()` guard, a second predicate next to a kind check.
   - Look for the same set of variants listed in several places: `matches!(k, A | B | C)` in
     four files.
   - The fix is usually one question answered once: a method on the enum, or a new variant.
   - Precedents in this code: `TrackKind::is_bus_like`, `supports_sample_clips`,
     `track_hierarchy::midi_destination` ("the one answer every MIDI site asks"), and
     `TrackKind::Midi` (2026-11-09: the Bus MIDI child's role exceptions became kind
     questions).
2. **The same back-and-forth, written several times.** Examples:
   - GUI-to-audio handoffs;
   - `try_lock`, then skip, then count;
   - retry until a deadline;
   - generation counters, dirty flags;
   - suspend and restart handshakes;
   - measurement state machines;
   - request/response over a channel.

   Precedent: the "re-send Focus for 0.5 s" retry exists in four places
   (`effects_ui/effect_window.rs`, `tracks/piano_roll_windows.rs`, `automation_ui.rs`,
   `bus_window.rs`). They share the constant `VIEWPORT_FOCUS_RETRY_SECS`, but each owner keeps
   its own `focus_until` field and its own check-and-send code. That is a small candidate:
   one `FocusRetry` type, not three more copies.
3. **The same lifecycle, managed several times.**
   - Create, then survive a stream rebuild, then re-register, then report errors, then tear
     down. Candidates: JACK input feeds, extra outputs, MIDI senders, pool workers, plugin
     GUIs, capture streams.
   - For persisted things: write safely, clean up after, autosave tier, versions, validate on
     load.
   - Each resource that does these steps differently is a candidate, and so is each one that
     forgets a step.

4. **A concept that has no home.** The first three shapes are found by looking for something
   written more than once. This one is an absence: the code is not duplicated, it reuses what
   exists, and a concept still has no single place that owns it. Reading for duplication
   passes it every time. Look for:
   - **A closed set that exists only in its uses.** Its members appear as literals inside
     conditions (a list of names, numbers, ids or variants written into a predicate), so the
     code can ask "is this one of them?" but nothing can list them, show them to the user or
     hand them to another part. The fix is one type with one table.
   - **A category that exists only as the leftover.** A classification whose answers are a
     few named cases plus "other" (`_ =>`, `else`, `None`, an `Other` variant), while some
     feature elsewhere treats a member of "other" as a thing of its own. That member is a
     missing case, and every caller of the classification is wrong about it without knowing.
   - **Shared knowledge that lives with its first user.** A helper several areas depend on,
     still sitting in the file of the feature that needed it first, so its other callers
     reach across layers and the next caller writes its own because it does not look there.
   - **Two descriptions of one fact that nothing keeps equal.** A list of what is accepted
     beside the code that actually accepts it; a table of names beside the match that
     handles them. They agree today by care alone.
   - **The same kind of comparison done by different rules.** Two checks over one domain
     that differ in a detail nobody chose (case, trimming, rounding, inclusive or exclusive
     bounds): the sign that each was written alone.

   Precedent (2026-11-16): file kinds. Audio and MIDI files each had one predicate with many
   callers, which read as good reuse; kit files had a private, case-sensitive check in the
   Drum Kit; a dropped file was "audio, MIDI or other"; the audio extensions were an inline
   list beside a decoder with its own idea of what it reads. No review flagged it. It
   surfaced when Bram dropped an `.sfz` on a plugin window and the app tried to decode it as
   a sample.

Plus one lens that is not about re-use: **comprehension.** Flag:
- one concept with several names (take and recording, slot and plugin, channel and track);
- a protocol that exists only as booleans and comments, not as a named state enum;
- an invariant enforced only by a comment where a type could enforce it;
- boolean parameters, and same-typed parameters next to each other;
- long functions whose section comments are really separate steps;
- a doc that describes a mechanism differently from the code.

## Tools that find them

### The extension test

For each concept, list every place one would have to touch to add one more instance of it. Count
how many of those the compiler would point out (an exhaustive `match`) and how many must be
remembered. Many remembered places means the concept is scattered. Concepts to test:

- **Session model:** a track kind or role, a clip kind, an editor window, an undo step kind, an
  automation target, a setting.
- **Engine and threads:**
  - a value the GUI hands to the audio thread;
  - a per-track engine buffer;
  - a dropout counter;
  - a thread or worker;
  - a timeout or poll interval.
- **Backends:** an audio backend (the Windows one is real), a device type, a MIDI port type.
- **Plugin hosting:** a plugin format, a host extension, a plugin-restart reason.
- **Persistence:** a file the save writes, a foreign input format (`load_safety`), a catalogue
  field.
- **UI:** a widget kind, a panel, a context-menu entry shared by kinds, a way of telling the user
  something.

### The enumeration test and the home test

Two questions for every concept the area knows, cheap to ask and aimed at the fourth shape:
- **Can the code list it?** Name the set (the kinds of file the app opens, the reasons a
  stream is rebuilt, the gestures a lane takes, the units a knob shows). If the only way to
  learn its members is to read the conditions that test for them, the set has no home.
- **Does it live where its callers would look?** For each helper with callers in more than one
  area, name the file it is in. If that file belongs to one of the callers rather than to the
  concept, it is a candidate; so is a classification whose "everything else" answer is being
  told apart again somewhere downstream.

### Behaviour tables

Fill a table from the code: rows are the variants or resources, columns are the behaviours, and
each cell records the check or mechanism that decides it. Two things count as findings:
- a wrong-looking cell: a leak, such as Freeze offered on a track that makes no sound;
- one column decided by different mechanisms in different rows.

Tables worth building:
- Track kinds and roles × features: freeze, bake, effects, sidechain source, Mixer strip, input
  knobs, piano roll, recording, colour, automation, the "+ Add" offer.
- Values shared across threads × the mechanism: plain atomic, `Published`/`Mailbox`, SPSC or
  MPSC ring, `Mutex` with `try_lock`, `RwLock` with `try_read`. Further columns: who writes,
  who reads, who frees, whether an allocation test covers it, whether
  `src/audio/CLAUDE.md` documents it. Every value outside the sanctioned mechanisms is a
  finding.
- Threads × name, priority, FTZ/DAZ, panic handling, wake mechanism, shutdown.
- Stream-scoped resources × what a rebuild does to them: kept, re-registered, or lost.
- Saved files × write-then-rename, sweep, versions, autosave tier, validation on load.
- Situations × report channel: Status line, `LoadWarnings`, stderr, a counter, a dialog.

### The counting pass (cheap, first)

Run greps before any agent reads code, so agents spend their tokens only on real candidates.
- Use `grep -rnE --include='*.rs' --exclude='*tests*.rs' <pattern> src crates plugins`: test
  modules live in their own files, so this keeps production lines only.
- Count per file.
- Keep the counts in `plans/<date>.ConsistencyCounts.md`. That file is gitignored, is the one
  file the review writes, and is the baseline the next run compares against.

Patterns:

- **Predicates:** `fn (is|has|supports|shows|takes|makes|plays|accepts)_\w+\(&?self\b`, each
  with how many files call it. Flag any called from three or more files next to a kind check.
- **Negated guards:** `&& !\w+(\.\w+)*\.is_\w+\(\)` and `&& \w+(\.\w+)*\.is_none\(\)`, kept
  only where the same line or the line above also tests a kind or role. A bare `.is_none()`
  grep returns hundreds of lines: useless.
- **Repeated variant lists:** `(\w+Kind|\w+Format|\w+Window)::\w+ \| (\w+Kind|\w+Format|\w+Window)::`.
  This catches `matches!` and match arms alike. Flag the same set of variants in more than one
  file.
- **Sets written into conditions** (the fourth shape):
  - literals tested in a predicate: `\[("[^"]+", *){2,}` and `matches!\([^,]+, *"[^"]+" *\|`,
    and `Some\("[^"]+"\) *\|`; keep those inside a function whose name asks a question
    (`is_`, `supports_`, `accepts_`, `kind_of`);
  - classifications with a leftover: enums with an `Other`/`Unknown`/`None`-like variant,
    each with the places that match on it; flag a variant list that some other file
    extends with a check of its own;
  - one domain compared two ways: `eq_ignore_ascii_case` in one file and `==` in another on
    the same kind of value (extensions, names, ids), `trim()` on one side only.
- **Single-kind fields:** fields of `Track` (`main.rs`) or of any other struct that are only
  meaningful for one kind (read under a kind check everywhere they are read).
- **Real-time patterns:**
  - `try_lock` followed by a counter increment:
    `grep -rn -A3 --include='*.rs' --exclude='*tests*.rs' try_lock src | grep fetch_add`;
  - hand-written spin/yield loops (`spin_loop`, `yield_now`);
  - `Arc<Mutex<Option<`;
  - more than one ring or queue type;
  - `catch_unwind` wrappers;
  - thread start-up code (`thread::Builder`, priority, FTZ).
- **Persistence and time:**
  - write-then-rename outside `platform::fs` and `project::write_text`;
  - ms↔frames or seconds↔frames arithmetic outside `time.rs` (`time_audit.rs` covers tempo
    only): `\* *1000(\.0)?\b|/ *1000(\.0)?\b|\* *sample_rate|/ *sample_rate`;
  - the same duration or timeout number in several files.
- **State bits:** field declarations only:
  `^\s*(pub(\(crate\))? )?\w*(generation|dirty|_until|pending)\w*:`.
- **Comment smells:** `//.*\b(except|unless|special case|for now|is not a|only for|workaround)\b`.
- **History:**
  - `git log --format=%s` subjects with "except", "no longer" or "special";
  - functions touched by many fix commits (`git log -L` on the top hits);
  - a feature series followed by several follow-up fixes means its shape is suspect.

Save the counts as a table. Agents get it as input. It also becomes the baseline the next run
compares against.

## How to run it

1. **Baseline.** State the commit (`git rev-parse --short HEAD`). This review builds nothing:
   no agent runs cargo.
2. **The counting pass,** run by the managing session itself (shell only).
3. **Wave 1, the hidden layers.** Five fresh read-only reviewers, one area each:
   1. the engine and its thread handoffs (`audio.rs`, `audio/`, `published.rs`, `lock.rs`,
      `live_events.rs`, `thread_pool.rs`, `plugin_readouts.rs`);
   2. backends and device lifecycles (`audio_backend/`, `audio_input*`, MIDI in and out,
      `midi.rs`, `app_midi*.rs`, clock sync);
   3. plugin hosting (`clap_host*`, `vst3_host*`, `ladspa.rs`, `plugin_*.rs`, `effects.rs`,
      `instrument.rs`, `param_mirror.rs`, restarts);
   4. persistence and foreign input (`project.rs`, `app_project_io.rs`, `settings.rs`,
      autosave, versions, session marker, `load_safety.rs`, the take writer, `web_catalog/`);
   5. threads, timing and reporting (every spawned thread, `rt_priority.rs`, `platform/`,
      timeouts and polls, the Status line, `LoadWarnings`, counters);
   6. crates and bundled plugins (`crates/CLAUDE.md` and `plugins/CLAUDE.md` maps: envelopes,
      smoothing, parameter tables, sleep, transport, state formats repeated across plugins).

   Report wave 1 to Bram, then stop. Wave 2 starts on his word.
4. **Wave 2, the session model and UI:**
   1. track kinds and roles (`main.rs` `Track`/`TrackKind`, `track_hierarchy*`,
      `app_tracks.rs`, `app_bus_hardware.rs`, `ui/tracks/header.rs`, `ui/mixer.rs`);
   2. clips and the library/instance split (`clip_placement.rs`, `app_clips.rs`,
      `midi_clip.rs`, `app_samples*.rs`, `automation.rs`, `ui/tracks/lane_*.rs`);
   3. automation and undo (`app_automation.rs`, `app_undo.rs`, the parameter-undo paths in
      `ui/effects_ui/`);
   4. editor windows and the one-editor policy (`editor_window.rs`, `app_tracks.rs`
      `open_editor`, `ui/effects_ui/*_window.rs`, `ui/bus_window.rs`, `ui/piano_roll.rs`,
      `ui/automation_ui.rs`);
   5. widgets and panels (`ui/widgets/`, the plugin panels in `ui/*_ui.rs`);
   6. MIDI generators and online libraries (`midi_generator/`, `online_libraries/`), Tracks and
      Mixer gestures, time and units (`time.rs`, `ui/timeline.rs`).
5. **Verify** (chapter 0 of the review guide): one more fresh agent per area gets all of that
   area's findings with their evidence and tries to refute each. Is the duplication real at the cited lines? Do
   the copies really mean the same thing? Would one shared version break a case? Only
   survivors go on.
6. **Rank and report** to Bram, in the format below. Then stop.

- **Agent type:** `subagent_type: general-purpose`, read-only by its brief. `explorer` answers
  facts without opinions; `implementer` builds; neither fits.
- **How many at once:** reviewers are read-only, so they may run in parallel
  (`subagents-manager` §1). Run at most six at once, one per area. Run fewer if Bram says so
  or the session's workflow size says less.
- Waves need not run on the same day.

### What a reviewer's brief holds

Use the `Agent` tool with a fresh general-purpose agent: never a fork, and never the author of
the code. The brief holds:
- the area and its files;
- the counting pass's rows for that area;
- the four shapes and the comprehension lens;
- the extension tests and tables that apply to the area;
- the real-time rule below, if the area is on the audio path;
- the evidence format below;
- "read-only: no edits, no cargo, no git checkout";
- "report what is consistent too";
- "under 600 words plus the findings".

Ask "where does the code answer the same question, run the same back-and-forth, or manage the
same lifecycle in more than one way?" and "which concept here has no single place that owns
it?" Do not ask "find duplication": that question yields copy-paste lists, not missing
abstractions, and it passes a concept that is reused but homeless.

## Evidence format (per finding)

- **What:** one sentence naming the shape (question / back-and-forth / lifecycle / no home /
  comprehension).
- **Where:** every site as `file:line`, and the count.
- **Leaks or bugs it explains:** concrete, with a scenario; or "none".
- **Proposal:** the primitive, method, variant or state type. Name it, give its signature or
  shape, and say which existing pattern it extends. Prefer extending one of the
  `CLAUDE.md` data-model patterns over a third way.
- **Proof of equivalence:** the test that shows behaviour is unchanged (an existing digest,
  allocation test or behaviour test, or a new one named as a sentence).
- **Effort:** S (an hour of agent time, one or two files), M (one unit), L (several units or a
  schema change). Add lines removed and lines added, roughly.
- **Impact:** what gets better.
  - High: fixes a leak or bug, removes a class of future exceptions, or touches a hot or
    frequently edited path.
  - Medium: fewer sites to remember, clearer code.
  - Low: tidier only.
- **Risk:** what could break, and for the audio path, the real-time cost.

## Filters (applied before Bram sees anything)

- Drop a finding that removes fewer than three sites and fixes no leak (chapter 9 of the review
  guide).
- Drop a "shared" helper with a single caller (chapter 1's false consolidation).
- Drop anything that bends code around the file-size limit.
- **Real-time path:** an abstraction must cost nothing at run time: no allocation, no blocking
  lock, no new indirection per sample. Generic or `#[inline]` beats `dyn`. The finding names
  its proof: `nothing_is_allocated_on_the_callback_or_the_workers_with_the_log_on`, the graph
  digests (`graph_on_matches_graph_off_bit_for_bit_over_a_hundred_and_twenty_seeds`), and the
  offline benchmark old-vs-new (`CLAUDE.md`, "A change to DSP or the audio path"). A tidier
  shape that adds a per-sample cost is rejected.
- **Portability:** a proposal must not move an OS call out of its seam (chapter 10).

## The report to Bram

Report in the conversation; keep a file only if he asks (`plans/<date>.ConsistencyReview.md`
then).

1. **Baseline:** commit, waves run, agents used.
   Bugs found on the way come first, unfixed, each with a scenario.
2. **What is already consistent:** one line per area, so it is not re-litigated.
3. **Ranked table:**

   | # | Finding | Shape | Sites | Effort | Impact | Risk | Proposal |
   |---|---|---|---|---|---|---|---|

   Ranked by impact over effort: High/S first, Low/L last.
4. **Refuted:** findings that did not survive verification, one line each, so they are not
   raised again.
5. **Questions for Bram,** each with a recommendation.

End there. Bram picks; nothing is built from this report without his word.
