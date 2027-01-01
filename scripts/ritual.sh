#!/usr/bin/env bash
# The before-commit ritual (CLAUDE.md, "Established conventions") as one
# command, plus the safe rebuild of a committed .clap.
#
#   scripts/ritual.sh                      the app: build, test, clippy on stable
#                                          with warnings denied,
#                                          fmt --check, then the release smoke runs (cpal, then jack)
#   scripts/ritual.sh --no-smoke           the same without the smoke run
#   scripts/ritual.sh --smoke-only         only the release build and smoke run
#                                          (master after a merge whose tree the
#                                          worktree's --no-smoke ritual checked)
#   scripts/ritual.sh --crate crates/fft   a crate as its own project: test,
#   scripts/ritual.sh --plugin reverb      clippy, fmt --check;
#                                          repeatable; add --app to run the app too
#   scripts/ritual.sh --windows-check      cargo check --all-targets for x86_64-pc-windows-gnu
#                                          (no build, no run); fails on a file with errors
#                                          that scripts/windows-check-known.txt does not list
#                                          (the list is empty) and on any warning;
#                                          on demand and in CI, not in the full ritual
#   scripts/ritual.sh rebuild-clap reverb  release-build a plugin and replace its
#                                          committed .clap through X.clap.tmp + mv; the build
#                                          remaps the checkout, CARGO_HOME and RUSTUP_HOME, and a
#                                          result still containing $HOME is refused
#   scripts/ritual.sh rebuild-clap --all   the same for every plugin, the test probe included
#   scripts/ritual.sh deps <unit>          the dependency baseline (needs the network): available
#                                          updates, release binary size, tree lines, duplicates,
#                                          OSV advisories over every Cargo.lock, licences; written
#                                          to target/live/deps-<unit>.txt and diffed with the
#                                          previous deps-*.txt there
#   scripts/ritual.sh licenses             regenerate THIRD-PARTY-LICENSES.txt for the app and
#                                          each plugin with cargo-about (needs the network); the
#                                          default ritual only checks them (skipped without
#                                          cargo-about)
#   scripts/ritual.sh licenses-check       only that check (CI runs it)
#   scripts/ritual.sh --auto               pick the cheapest safe tier from the changed files
#                                          and say which tier, which file decided it and which
#                                          steps run. It judges the uncommitted changes, new
#                                          files included (run it BEFORE committing; a clean tree
#                                          or an empty change list is refused):
#                                            docs    only *.md, docs/, .claude/, website/, LICENSE*:
#                                                    the audits that read source and doc text
#                                            plugin  only files of crates/<x> or plugins/<x> that the
#                                                    app does not compile (the root package's own
#                                                    `cargo tree`, dev and target-specific
#                                                    dependencies included; a plugin never is one),
#                                                    next to docs: each changed project's own run
#                                                    (test, clippy, fmt), for a changed crate also
#                                                    every bundled plugin that compiles it, the app
#                                                    tests that load the committed .clap files
#                                                    (PLUGIN_APP_TESTS), the docs audits when docs
#                                                    changed too, licences; no app build beyond
#                                                    that, no app clippy, no smoke. A crate the app
#                                                    links, or a tree cargo cannot compute: full.
#                                            tests   only app test files (src/*tests.rs, src/*tests/*.rs):
#                                                    the app's test, clippy and fmt (no build, no
#                                                    licences, no smoke); a changed crate or plugin
#                                                    next to it adds its own run
#                                            normal  only src/ui/, src/fonts.rs, src/theme.rs,
#                                                    assets/ (not assets/presets/), config/palette.json:
#                                                    build, the whole test suite, clippy on stable,
#                                                    fmt, licences; no smoke run; a changed
#                                                    crate or plugin next to it adds its own run
#                                            full    anything else, and any doubt (a git
#                                                    error, a merge or rebase under way): the default
#                                                    ritual, plus --crate/--plugin for each changed
#                                                    crates/<x> or plugins/<x>. The lower tiers
#                                                    are allow-lists: an unknown path is full.
#                                          order docs < plugin < tests < normal < full; the highest wins
#                                          --base <ref> judges against <ref>; --dry-run only
#                                          prints the decision; --no-smoke applies as always
#   scripts/ritual.sh --merge-check        the managing session's step on master after a
#                                          cherry-pick: the tier over origin/master..HEAD; the
#                                          build and both smoke runs when it is full or plugin
#                                          (the committed .clap is what the song plays), built with
#                                          the fast profile (Cargo.toml [profile.fast]), not
#                                          release; else a note and success (--dry-run applies)
#   (every run but --merge-check and --smoke-only first fails on an untracked *.rs under a source
#   folder: stage new files with `git add <file>` before the ritual)
#   scripts/ritual.sh --self-test          decide_tier over fixed lists of changed paths,
#                                          nothing built (CI runs it); run it after editing tier_of_path
#
# A plugin is named by its directory (slimphonic_reverb) or without the
# prefix (reverb). Every step runs even after one fails and prints its seconds; the last
# lines are the seconds per step and the summary; the exit status is non-zero on a failure.
#
# Disk-light defaults, each overridable from the environment: no
# incremental cache and no debug info in dev/test builds. A CARGO_TARGET_DIR
# the caller set is honoured (else each project uses its own target/).
#
# Clippy denies warnings with `-- -D warnings` rather than RUSTFLAGS: the
# same lints fail on this project's own code (dependencies are capped
# either way), but the build cache the earlier steps made stays valid, so
# clippy does not rebuild every dependency.
set -uo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
SMOKE_SECS_TIMEOUT=30
SMOKE_LOCK=/tmp/slimphonic-smoke.lock
# The profile of the smoke runs' build: the full ritual keeps release; --merge-check switches to
# fast (Cargo.toml [profile.fast]: no LTO, about 275 s faster per merge).
SMOKE_PROFILE_ARGS=(--release)

export CARGO_INCREMENTAL="${CARGO_INCREMENTAL:-0}"
export CARGO_PROFILE_DEV_DEBUG="${CARGO_PROFILE_DEV_DEBUG:-0}"
export CARGO_PROFILE_TEST_DEBUG="${CARGO_PROFILE_TEST_DEBUG:-0}"

usage() {
    awk 'NR > 1 { if (!/^#/) exit; print }' "${BASH_SOURCE[0]}" | sed 's/^# \{0,1\}//'
}

die() {
    echo "ritual: $*" >&2
    exit 2
}

plugin_dir() {
    local name="$1"
    name="${name#plugins/}"
    name="${name%/}"
    [[ "$name" == slimphonic_* ]] || name="slimphonic_$name"
    [[ -f "$REPO/plugins/$name/Cargo.toml" ]] || die "no plugin plugins/$name"
    echo "$REPO/plugins/$name"
}

crate_dir() {
    local path="${1%/}"
    [[ "$path" == crates/* ]] || path="crates/$path"
    [[ -f "$REPO/$path/Cargo.toml" ]] || die "no crate $path"
    echo "$REPO/$path"
}

package_name() {
    sed -n 's/^name = "\(.*\)"/\1/p' "$1/Cargo.toml" | head -n 1
}

rebuild_clap() {
    local dir crate clap target so started triple out
    dir="$(plugin_dir "$1")"
    crate="$(package_name "$dir")"
    # The committed binary sits in a per-target folder (Os::target_folder); the host triple
    # is the folder this machine's build belongs in.
    triple="$(rustc -vV | sed -n 's/^host: //p')"
    [[ -n "$triple" ]] || die "rustc -vV names no host triple"
    out="$dir/$triple"
    mkdir -p "$out"
    mapfile -t claps < <(cd "$out" && ls ./*.clap 2>/dev/null)
    [[ ${#claps[@]} -eq 1 ]] || die "expected exactly one committed .clap in $out"
    clap="${claps[0]#./}"
    target="${CARGO_TARGET_DIR:-$dir/target}"
    so="$target/release/lib$crate.so"
    started=$SECONDS
    echo "== rebuild-clap: $crate -> ${out#"$REPO"/}/$clap"
    # The binary must not carry this machine's home folder (panic locations, debug paths):
    # the checkout, CARGO_HOME and RUSTUP_HOME are remapped. rustc lets the LAST matching
    # prefix win, so the longest path goes last. The target's own RUSTFLAGS variable, never
    # RUSTFLAGS: that would drop the target-cpu flag of .cargo/config.toml.
    local cargo_home="${CARGO_HOME:-$HOME/.cargo}" rustup_home="${RUSTUP_HOME:-$HOME/.rustup}"
    [[ "$REPO$cargo_home$rustup_home" != *" "* ]] || die "a path with a space cannot be remapped"
    local flags flags_var
    flags="$(printf '%s=/build/checkout\n%s=/build/cargo\n%s=/build/rustup\n' \
        "$REPO" "$cargo_home" "$rustup_home" |
        awk -F= '{print length($1), $0}' | sort -n | cut -d' ' -f2- |
        sed 's/^/--remap-path-prefix=/' | tr '\n' ' ')"
    flags_var="CARGO_TARGET_$(tr 'a-z-' 'A-Z_' <<<"$triple")_RUSTFLAGS"
    # Never incremental, whatever the caller's shell says: that compiles slower render loops.
    (cd "$dir" && env CARGO_INCREMENTAL=0 "$flags_var=${!flags_var:+${!flags_var} }$flags" \
        cargo build --release --quiet) || {
        echo "ritual: rebuild-clap $crate FAILED (build)"
        exit 1
    }
    [[ -f "$so" ]] || die "built, but $so is missing"
    # Only grep's exit 1 ("not found") is clean: 0 found it, 2 could not look.
    local home found
    for home in "$HOME" "$(readlink -f "$HOME")"; do
        found=0
        grep -qaF -- "$home" "$so" || found=$?
        [[ $found -eq 1 ]] || die "$crate contains $home or could not be checked: nothing replaced"
    done
    # Never cp onto the .clap itself: a running host has it mmap'd and
    # dies with SIGBUS. Write beside it and rename over it.
    cp "$so" "$out/$clap.tmp" && mv "$out/$clap.tmp" "$out/$clap" || {
        echo "ritual: rebuild-clap $crate FAILED (replace)"
        exit 1
    }
    echo "ritual: rebuild-clap $crate OK ($clap replaced, $((SECONDS - started)) s); commit it with its source"
    exit 0
}

if [[ "${1:-}" == "rebuild-clap" ]]; then
    [[ $# -eq 2 ]] || die "usage: scripts/ritual.sh rebuild-clap <plugin>|--all"
    if [[ "$2" == --all ]]; then
        for dir in "$REPO"/plugins/slimphonic_*/; do
            "$0" rebuild-clap "$(basename "$dir")" || exit 1
        done
        exit 0
    fi
    rebuild_clap "$2"
fi

# The dependency baseline of one unit of the dependency refresh. Not in the default ritual: it
# needs the network. "Unmaintained" advisories are informational; a vulnerability is a gate.
deps_report() {
    local unit="${1:-}" live="$REPO/target/live" out lockfiles request response bin
    [[ -n "$unit" ]] || die "usage: scripts/ritual.sh deps <unit>"
    mkdir -p "$live"
    out="$live/deps-$unit.txt"
    lockfiles=("$REPO/Cargo.lock" "$REPO"/crates/*/Cargo.lock "$REPO"/plugins/*/Cargo.lock)
    cd "$REPO" || exit 2
    {
        echo "== cargo update --dry-run --verbose (current -> available)"
        cargo update --dry-run --verbose 2>&1 | grep -E 'Adding|Updating|Unchanged|Removing' | sort
        echo "== release binary"
        cargo build --release --quiet || echo "!! release build failed"
        bin="${CARGO_TARGET_DIR:-$REPO/target}/release/slimphonic"
        echo "size_bytes $(stat -c %s "$bin" 2>/dev/null || echo missing)"
        echo "== cargo tree"
        echo "tree_lines $(cargo tree | wc -l)"
        echo "duplicate_lines $(cargo tree -d | wc -l)"
        echo "== cargo tree -d"
        cargo tree -d
        echo "== OSV advisories (every Cargo.lock: app, crates, plugins)"
        request="$(mktemp)"
        response="$(mktemp)"
        # name version of every registry package, once each, as an OSV querybatch body.
        cat "${lockfiles[@]}" | awk '
            /^name = / { gsub(/"/, "", $3); name = $3 }
            /^version = / { gsub(/"/, "", $3); version = $3 }
            /^source = "registry/ { print name " " version }' | sort -u | awk '
            BEGIN { printf "{\"queries\":[" }
            { printf "%s{\"package\":{\"ecosystem\":\"crates.io\",\"name\":\"%s\"},\"version\":\"%s\"}", (NR > 1 ? "," : ""), $1, $2 }
            END { print "]}" }' >"$request"
        cat "${lockfiles[@]}" | awk '
            /^name = / { gsub(/"/, "", $3); name = $3 }
            /^version = / { gsub(/"/, "", $3); version = $3 }
            /^source = "registry/ { print name " " version }' | sort -u >"$request.names"
        if curl -sf --max-time 120 -H 'Content-Type: application/json' -d @"$request" \
            https://api.osv.dev/v1/querybatch -o "$response"; then
            python3 -I - "$request.names" "$response" <<'PY'
import json, sys
names = [line.split() for line in open(sys.argv[1])]
results = json.load(open(sys.argv[2]))["results"]
hits = [(n, v, [x["id"] for x in r.get("vulns", [])]) for (n, v), r in zip(names, results) if r.get("vulns")]
print(f"packages_queried {len(names)}")
print(f"packages_with_advisories {len(hits)}")
for n, v, ids in hits:
    print(f"{n} {v}: {' '.join(ids)}")
PY
        else
            echo "!! the OSV query failed (no network?)"
        fi
        rm -f "$request" "$request.names" "$response"
        echo "== licences (cargo tree -e normal)"
        cargo tree -e normal --prefix none --format '{p} {l}' | sed 's/ (\*)$//' | sort -u
    } >"$out" 2>&1
    echo "ritual: deps -> ${out#"$REPO"/}"
    grep -E '^(size_bytes|tree_lines|duplicate_lines|packages_queried|packages_with_advisories) ' "$out"
    local previous
    previous="$(ls -t "$live"/deps-*.txt | grep -vxF "$out" | head -n 1)"
    if [[ -n "$previous" ]]; then
        echo "== diff against ${previous#"$REPO"/}"
        diff "$previous" "$out" || true
    fi
    exit 0
}

if [[ "${1:-}" == "deps" ]]; then
    deps_report "${2:-}"
fi

# THIRD-PARTY-LICENSES.txt for the app and every plugin, written under <root> in the
# repo's own layout. One config (about.toml) and template (about.hbs) serve all of them.
licenses_generate() {
    local root="$1" dir name out
    for dir in "$REPO" "$REPO"/plugins/slimphonic_*/; do
        dir="${dir%/}"
        name="$(package_name "$dir")"
        out="$root${dir#"$REPO"}/THIRD-PARTY-LICENSES.txt"
        mkdir -p "$(dirname "$out")"
        {
            echo "Third-party licences of $name (generated by scripts/ritual.sh licenses; do not edit)"
            echo
            (cd "$dir" && timeout 300 cargo about generate --config "$REPO/about.toml" "$REPO/about.hbs") \
                || { rm -f "$out.part"; return 1; }
            # cargo-about sees crates, not vendored C++ or the C sources inside the encoder
            # crates: the app's file lists both.
            if [[ "$dir" == "$REPO" ]]; then
                echo
                cat "$REPO/third_party/ableton_link/NOTICE"
                echo
                cat "$REPO/third_party/encoders/NOTICE"
                echo
                cat "$REPO/third_party/encoders/LAME-COPYING"
            fi
        } >"$out.part" || { rm -f "$out.part"; return 1; }
        mv "$out.part" "$out"
    done
}

# The default ritual's step: the committed files must match a fresh generation.
licenses_check() {
    local tmp dir rel bad=0
    tmp="$(mktemp -d "${TMPDIR:-/tmp}/slimphonic-licenses.XXXXXX")"
    if ! licenses_generate "$tmp" 2>"$tmp/stderr"; then
        # Listing the Windows targets' crates needs the network; offline is a skip, not a failure.
        if grep -qiE 'failed to (download|fetch|get)|network|could not resolve|timed out' "$tmp/stderr"; then
            echo "== licences: skipped (cargo about could not reach the network)"
            rm -rf "$tmp"
            return $SKIPPED
        fi
        cat "$tmp/stderr" >&2
        rm -rf "$tmp"
        return 1
    fi
    while read -r rel; do
        cmp -s "$tmp/$rel" "$REPO/$rel" || { echo "!! $rel differs"; bad=1; }
    done < <(cd "$tmp" && find . -name THIRD-PARTY-LICENSES.txt | sed 's|^\./||' | sort)
    rm -rf "$tmp"
    [[ $bad == 0 ]] || echo "licences out of date: run scripts/ritual.sh licenses"
    return $bad
}

if [[ "${1:-}" == "licenses-check" ]]; then
    SKIPPED=77 # no network is a skip inside the check; CI has one
    licenses_check
    exit $?
fi

if [[ "${1:-}" == "licenses" ]]; then
    licenses_generate "$REPO" || die "cargo about failed (a licence outside about.toml's accepted list?)"
    echo "ritual: licences written"
    exit 0
fi

# The ratchet: errors are tolerated only in the files the known list names.
windows_check() {
    local known="$REPO/scripts/windows-check-known.txt" out counts bad=0 file n warnings status=0
    out="$(cd "$REPO" && cargo check --quiet --all-targets --target x86_64-pc-windows-gnu 2>&1)" \
        || status=$?
    counts="$(grep -E '^error' -A3 <<<"$out" | grep -oE 'src/[a-z_/0-9]+\.rs' | sort | uniq -c)"
    echo "== windows-check: errors per file"
    echo "${counts:-   (none)}"
    # Known errors make cargo exit non-zero too; a failure no file is blamed for (a missing
    # target, a broken manifest) is not "no unlisted errors".
    if [[ $status != 0 && -z "$counts" ]]; then
        echo "!! cargo check failed (exit $status) with no error in any src file:"
        echo "$out" | tail -n 15
        bad=1
    fi
    while read -r n file; do
        [[ -n "$file" ]] || continue
        if ! grep -qxF "$file" <(grep -vE '^\s*(#|$)' "$known"); then
            echo "!! $file has $n errors and is not in scripts/windows-check-known.txt"
            bad=1
        fi
    done <<<"$counts"
    while read -r file; do
        grep -qE "^ *[0-9]+ $file\$" <<<"$counts" \
            || echo "   $file: clear, remove it from the list"
    done < <(grep -vE '^\s*(#|$)' "$known")
    # Warnings block too: an import only the Linux arm uses must be gated, not tolerated.
    # Dead code is expected: the Linux-only features have no Windows arm yet, and the Windows
    # session removes each "never used" as it fills a seam. Everything else blocks.
    warnings="$(grep -E '^warning' <<<"$out" | grep -vE 'generated [0-9]+ warning|never (used|constructed|read)' || true)"
    if [[ -n "$warnings" ]]; then
        echo "!! warnings:"
        echo "$warnings"
        bad=1
    fi
    if [[ $bad == 1 ]]; then
        echo "ritual: windows-check FAILED"
        exit 1
    fi
    echo "ritual: windows-check OK (no unlisted errors, no warnings)"
    exit 0
}

# The tier of one changed path, relative to the repo root. Two narrow allow-lists; everything
# else, including every path nobody thought of, is full. Extend a list only on evidence.
tier_of_path() {
    case "$1" in
        assets/presets/*) echo full ;; # plugins load presets
        *.md | docs/* | .claude/* | website/* | LICENSE*) echo docs ;;
        # An app test file: no production code changed, so only the app's tests, clippy and fmt.
        # Before the src/ui arm: a test file under src/ui/ is still only a test change.
        src/*tests.rs | src/*tests/*.rs) echo tests ;;
        src/ui/* | src/fonts.rs | src/theme.rs | assets/* | config/palette.json) echo normal ;;
        # A file inside one crate or plugin project (its .clap binary included): plugin, unless
        # decide_tier finds the crate in the app's dependency tree.
        crates/*/* | plugins/*/*) echo plugin ;;
        *) echo full ;;
    esac
}

# The audits that read source and doc text (docs/guards.md, "Source-text audits"), as cargo test
# filters.
DOCS_AUDITS=(
    docs_map_tests source_audit time_audit button_audit popups::every_
    no_glyph_literal_outside_icons_rs only_tools_rs_spawns_processes
    only_platform_names_os_scheduling_calls process_memory_mb_lives_in_platform
    the_automation_points_and_the_clip_handles_use_one_painter
    the_shortcuts_help_file_has_the_f1_lists_groups_and_functions
)

# The app tests that load the committed .clap binaries (found with `rg -l 'bundled_plugin_path|
# bundled_clap' src`), as cargo test filters: what a plugin-tier run adds to the project runs,
# because only these see the binary the app plays. Left out on purpose: the UI, project-file and
# undo tests that merely load one bundled plugin as a fixture (and ui::native_gui_live, which opens a window) (a plugin change does not move what
# they assert; the contract goldens catch a changed descriptor, port or parameter), the web
# catalogue tests (their .clap is a fixture archive), and the ignored benchmarks.
PLUGIN_APP_TESTS=(
    clap_host::contract_tests clap_host::bundled_plugin_tests clap_host::bundled_sleep_tests
    clap_host::test_probe_tests clap_host::concurrency_tests clap_host::stop_tests
    clap_host::restart:: clap_host::live_host_ext_tests plugin_sandbox:: app_smoke::
    every_bundled_plugin_is_committed_for_this_target
)

# Fills CHANGED from `git diff --name-only` of <base> against <head> (the working tree when
# head is empty). Renames count as a delete plus an add, so both paths are judged. Fails on
# anything unusual: the caller then takes the full tier.
changed_files() {
    local base="$1" head="${2:-}" list git_dir
    CHANGED=()
    [[ -n "$base" ]] || return 1
    git -C "$REPO" rev-parse --verify -q "$base^{commit}" >/dev/null || return 1
    for git_dir in MERGE_HEAD CHERRY_PICK_HEAD REBASE_HEAD rebase-merge rebase-apply; do
        [[ ! -e "$(git -C "$REPO" rev-parse --git-path "$git_dir")" ]] || return 1
    done
    list="$(mktemp "${TMPDIR:-/tmp}/slimphonic-changed.XXXXXX")" || return 1
    if ! git -C "$REPO" diff --name-only --no-renames -z "$base" ${head:+"$head"} -- >"$list"; then
        rm -f "$list"
        return 1
    fi
    # Untracked new files are changes too (implementers stage only at the commit).
    if [[ -z "$head" ]]; then
        git -C "$REPO" ls-files --others --exclude-standard -z >>"$list" || { rm -f "$list"; return 1; }
    fi
    mapfile -d '' -t CHANGED <"$list"
    rm -f "$list"
}

# The crates/<x> and plugins/<x> directories (repo-relative, one per line) that the project in
# <dir> compiles, tests included, taken from cargo's own resolution rather than a hand list.
# Fails (no output) when cargo cannot say.
path_deps_of() {
    local out
    out="$(cd "$1" && cargo tree -e normal,build,dev --target all --prefix none --offline 2>/dev/null)" \
        || return 1
    sed -n 's#.*(.*/\(\(crates\|plugins\)/[^/)]*\)).*#\1#p' <<<"$out" | sort -u
}

# Fills APP_CRATES with every crates/<x> the app compiles (a plugin is a cdylib the app loads
# as a file, never a dependency). Returns 1 when the tree cannot be computed.
app_tree_crates() {
    local deps
    deps="$(path_deps_of "$REPO")" || return 1
    mapfile -t APP_CRATES <<<"$deps"
    [[ ${#APP_CRATES[@]} -gt 0 && -n "${APP_CRATES[0]}" ]]
}

# Sets TIER (docs, plugin, tests, normal or full), DECIDER (the file that set it), FULL_FILES (every
# changed file that needs full), PLUGIN_FILES (every changed file of a crate or plugin the app
# does not compile) and HAS_DOCS. Order: docs < plugin < tests < normal < full; the highest tier
# any file needs wins. A plugin file next to a normal one gives normal: the whole app suite runs,
# which includes every test the plugin tier would add, and the plugin's own project runs are
# still added by add_changed_projects.
decide_tier() {
    local rank=0 f r tree=unknown project
    TIER=docs
    DECIDER="(no file changed)"
    FULL_FILES=()
    PLUGIN_FILES=()
    HAS_DOCS=0
    APP_CRATES=()
    if ! changed_files "$@"; then
        TIER=full
        DECIDER="(git could not name the changed files: failing safe)"
        return
    fi
    for f in "${CHANGED[@]}"; do
        case "$(tier_of_path "$f")" in
            docs) r=1; HAS_DOCS=1 ;;
            plugin)
                project="$(cut -d/ -f1,2 <<<"$f")"
                if [[ $tree == unknown ]]; then
                    if app_tree_crates; then tree=ok; else tree=failed; fi
                fi
                if [[ $tree == failed ]]; then
                    r=5
                    FULL_FILES+=("$f")
                    DECIDER="$f (the app's dependency tree is unavailable: failing safe)"
                elif [[ " ${APP_CRATES[*]} " == *" $project "* ]]; then
                    r=5
                    FULL_FILES+=("$f")
                else
                    r=2
                    PLUGIN_FILES+=("$f")
                fi
                ;;
            tests) r=3 ;;
            normal) r=4 ;;
            *) r=5; FULL_FILES+=("$f") ;;
        esac
        if ((r > rank)); then
            rank=$r
            [[ $r == 5 && $tree == failed ]] || DECIDER="$f"
            case $r in 1) TIER=docs ;; 2) TIER=plugin ;; 3) TIER=tests ;; 4) TIER=normal ;; *) TIER=full ;; esac
        fi
    done
}

# The plugins/<x> (one per line) whose own dependency tree contains the crate <dir>.
plugins_compiling() {
    local plugin
    for plugin in "$REPO"/plugins/slimphonic_*/; do
        plugin="plugins/$(basename "$plugin")"
        if path_deps_of "$REPO/$plugin" | grep -qxF "$1"; then echo "$plugin"; fi
    done
}

# Each changed crates/<x> or plugins/<x> with a Cargo.toml (full- and plugin-tier files) is also
# checked as its own project, as the convention requires. A changed plugin-tier crate adds every
# bundled plugin that compiles it, since those tests are the ones it can break.
add_changed_projects() {
    local f seen=" " dir plugin
    add_project() {
        [[ "$seen" == *" $1 "* || ! -f "$REPO/$1/Cargo.toml" ]] && return
        seen+="$1 "
        case "$1" in
            crates/*) projects+=("$(crate_dir "$1")") ;;
            *) projects+=("$(plugin_dir "$1")") ;;
        esac
    }
    for f in "${FULL_FILES[@]}" "${PLUGIN_FILES[@]}"; do
        case "$f" in
            crates/*/* | plugins/*/*) add_project "$(cut -d/ -f1,2 <<<"$f")" ;;
        esac
    done
    for f in "${PLUGIN_FILES[@]}"; do
        dir="$(cut -d/ -f1,2 <<<"$f")"
        [[ "$dir" == crates/* ]] || continue
        for plugin in $(plugins_compiling "$dir"); do add_project "$plugin"; done
    done
}

# --self-test: decide_tier over fixed lists of changed paths, nothing built (a few `cargo tree`
# runs, offline). Run it after any change to tier_of_path or decide_tier; CI runs it too.
self_test() {
    local bad=0 expected_tier expected_projects got compiling
    expect() {
        expected_tier="$1" expected_projects="$2"
        shift 2
        CASE_FILES=("$@")
        projects=()
        decide_tier base
        add_changed_projects
        got="$(for dir in "${projects[@]}"; do echo "${dir#"$REPO"/}"; done | sort | tr '\n' ' ')"
        got="${got% }"
        if [[ "$TIER" == "$expected_tier" && "$got" == "$expected_projects" ]]; then
            echo "ok   $expected_tier [$got] <- $*"
        else
            echo "FAIL want $expected_tier [$expected_projects], got $TIER [$got] <- $*"
            bad=1
        fi
    }
    changed_files() { CHANGED=("${CASE_FILES[@]}"); }
    expect plugin plugins/slimphonic_chorus plugins/slimphonic_chorus/src/lib.rs
    expect plugin plugins/slimphonic_chorus plugins/slimphonic_chorus/src/lib.rs \
        plugins/slimphonic_chorus/x86_64-unknown-linux-gnu/slimphonic_chorus.clap
    expect plugin plugins/slimphonic_chorus plugins/slimphonic_chorus/src/lib.rs docs/x.md
    expect docs "" docs/x.md CLAUDE.md
    expect docs "" website/index.html website/x.png
    expect normal plugins/slimphonic_chorus plugins/slimphonic_chorus/src/lib.rs src/ui/delay_ui.rs
    expect full plugins/slimphonic_chorus plugins/slimphonic_chorus/src/lib.rs src/main.rs
    expect tests "" src/app_clips/join_tests.rs
    expect tests "" src/ui/tracks/central_panel_smoke_tests/take_rows.rs docs/x.md
    expect normal "" src/app_clips/join_tests.rs src/ui/delay_ui.rs
    expect full "" src/app_clips/join_tests.rs src/main.rs
    expect tests plugins/slimphonic_chorus src/texts/tests.rs plugins/slimphonic_chorus/src/lib.rs
    expect full "" assets/presets/x
    expect full "" Cargo.lock
    expect full "" scripts/ritual.sh
    expect full crates/biquad crates/biquad/src/lib.rs
    expect full crates/clap_abi crates/clap_abi/src/lib.rs
    # crates/chorus is compiled by no app tree: its own run plus every plugin that compiles it.
    expect plugin "crates/chorus plugins/slimphonic_chorus plugins/slimphonic_piano plugins/slimphonic_winds" \
        crates/chorus/src/sweep.rs
    # Nearly every plugin compiles clap_plugin_support: all of them run, and nothing else does.
    compiling="$(plugins_compiling crates/clap_plugin_support | tr '\n' ' ')"
    expect plugin "crates/clap_plugin_support ${compiling% }" crates/clap_plugin_support/src/params.rs
    # An unavailable tree sends every crate or plugin file to full.
    app_tree_crates() { return 1; }
    expect full plugins/slimphonic_chorus plugins/slimphonic_chorus/src/lib.rs
    [[ $bad == 0 ]] || { echo "ritual: self-test FAILED"; exit 1; }
    echo "ritual: self-test OK"
    exit 0
}

projects=()
run_app=0
smoke=1
smoke_only=0
auto=0
merge_check=0
dry_run=0
base_ref=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --crate)
            [[ $# -ge 2 ]] || die "--crate needs a path"
            dir="$(crate_dir "$2")" || exit 2
            projects+=("$dir")
            shift 2
            ;;
        --plugin)
            [[ $# -ge 2 ]] || die "--plugin needs a name"
            dir="$(plugin_dir "$2")" || exit 2
            projects+=("$dir")
            shift 2
            ;;
        --app) run_app=1; shift ;;
        --windows-check) windows_check ;;
        --self-test) self_test ;;
        --no-smoke) smoke=0; shift ;;
        --smoke-only) smoke_only=1; shift ;;
        --auto) auto=1; shift ;;
        --merge-check) merge_check=1; shift ;;
        --dry-run) dry_run=1; shift ;;
        --base)
            [[ $# -ge 2 ]] || die "--base needs a ref"
            base_ref="$2"
            shift 2
            ;;
        -h|--help) usage; exit 0 ;;
        *) die "unknown argument '$1' (see --help)" ;;
    esac
done
[[ $auto == 0 || $merge_check == 0 ]] || die "--auto and --merge-check exclude each other"
[[ $dry_run == 0 || $auto == 1 || $merge_check == 1 ]] || die "--dry-run needs --auto or --merge-check"
[[ -z "$base_ref" || $auto == 1 ]] || die "--base needs --auto"

# An untracked Rust file in a source folder is never right at ritual time: tracked code may
# declare it (`mod x;`) and the commit would break for everyone else while the ritual passes on
# the file left on disk. Stage new files (`git add <file>`) before the ritual.
check_no_untracked_sources() {
    local found
    found="$(git -C "$REPO" ls-files --others --exclude-standard -- \
        'src/*.rs' 'build.rs' 'benches/*.rs' 'tests/*.rs' \
        'crates/*/src/*.rs' 'crates/*/build.rs' 'crates/*/benches/*.rs' 'crates/*/tests/*.rs' \
        'plugins/*/src/*.rs' 'plugins/*/build.rs' 'plugins/*/benches/*.rs' 'plugins/*/tests/*.rs' \
        'tools/*/src/*.rs' 'tools/*/build.rs' 'tools/*/benches/*.rs' 'tools/*/tests/*.rs')" \
        || die "git ls-files failed while looking for untracked source files"
    [[ -z "$found" ]] || die "untracked source files (git add them, or delete them): $(tr '\n' ' ' <<<"$found")"
}
[[ $merge_check == 1 || $smoke_only == 1 ]] || check_no_untracked_sources

# The decision, printed before anything runs so a wrong choice shows at once.
announce() {
    echo "ritual: tier $TIER, decided by ${DECIDER}"
    echo "ritual: steps: $1"
}

if [[ $merge_check == 1 ]]; then
    decide_tier origin/master HEAD
    # A plugin-tier range keeps the smoke runs: the committed .clap is what the song plays.
    # Any changed plugin file keeps them too, whatever tier the rest of the range raised it to.
    if [[ $TIER == full || $TIER == plugin || ${#PLUGIN_FILES[@]} -gt 0 ]]; then
        SMOKE_PROFILE_ARGS=(--profile fast)
        # Not incremental (the default 0 above stands): a whole rebuild of the app crate takes
        # about 65 s whatever changed; with the incremental cache it measured 45 s to 320 s.
        announce "app fast build, smoke (cpal), smoke (jack)"
        [[ $dry_run == 1 ]] && exit 0
        smoke_only=1
    else
        announce "none"
        echo "ritual: tier $TIER: no smoke needed (worktree ritual covered it)"
        exit 0
    fi
elif [[ $auto == 1 ]]; then
    [[ -n "$base_ref" || -n "$(git -C "$REPO" status --porcelain)" ]] \
        || die "--auto on a clean tree has nothing to judge: pass --base <ref> to check committed work"
    decide_tier "${base_ref:-HEAD}"
    [[ ${#CHANGED[@]} -gt 0 || $TIER == full ]] \
        || die "--auto found no changed file against ${base_ref:-HEAD}: nothing to judge"
    add_changed_projects
    case "$TIER" in
        docs) steps="docs audits (cargo test ${DOCS_AUDITS[*]})" ;;
        tests)
            steps="app test, clippy, fmt"
            [[ ${#PLUGIN_FILES[@]} -gt 0 ]] && steps+=", licences"
            smoke=0
            ;;
        plugin)
            steps="app tests that load the .clap files (cargo test ${PLUGIN_APP_TESTS[*]})"
            [[ $HAS_DOCS == 1 ]] && steps+=", docs audits"
            steps+=", licences"
            ;;
        normal)
            steps="app build, test, clippy, fmt, licences"
            smoke=0
            ;;
        full)
            steps="app build, test, clippy, fmt"
            [[ $smoke == 1 ]] && steps+=", release build, smoke (cpal), smoke (jack)"
            steps+=", licences"
            ;;
    esac
    for dir in "${projects[@]}"; do steps+="; ${dir#"$REPO"/}: test, clippy, fmt"; done
    announce "$steps"
    [[ $dry_run == 1 ]] && exit 0
fi
if [[ $auto == 1 ]]; then
    # Docs and plugin run no whole-app build; at normal and full a changed crate or plugin adds
    # its own run to the app's.
    [[ $TIER == docs || $TIER == plugin ]] || run_app=1
else
    [[ ${#projects[@]} -eq 0 ]] && run_app=1
fi

passed=()
skipped=()
# A step's exit status for "did not run, did not fail": reported as skipped, never as passed.
SKIPPED=77
failed=() timed=()
started=$SECONDS

# step <label> <dir> <command...>: run one step, record its result.
step() {
    local label="$1" dir="$2"
    shift 2
    echo "== $label: $*"
    local status=0 t0=$SECONDS
    (cd "$dir" && "$@") || status=$?
    echo "== $label: $((SECONDS - t0)) s"
    timed+=("$((SECONDS - t0)) $label")
    if [[ $status == 0 ]]; then
        passed+=("$label")
    elif [[ $status == "$SKIPPED" ]]; then
        skipped+=("$label")
    else
        failed+=("$label")
        echo "!! $label failed"
    fi
}

check_project() {
    local dir="$1" name="$2" with_build="$3"
    # The tests tier's app run skips the build: its cargo test compiles the same code.
    [[ "$with_build" == 1 && "${TIER:-}" != tests ]] && step "$name build" "$dir" cargo build --quiet
    step "$name test" "$dir" cargo test --quiet
    step "$name clippy" "$dir" cargo clippy --quiet --all-targets -- -D warnings
    step "$name fmt" "$dir" cargo fmt --check
}

# One smoke run on `backend` (cpal or jack). Both must be clean: once JACK
# is the automatic choice the cpal fallback is never exercised by daily
# use, and an unused fallback rots. A jack run on a machine with no JACK
# server (CI, no pipewire-jack) is reported as skipped, never as a silent
# pass; SLIMPHONIC_SMOKE_JACK=1 makes that a failure instead.
smoke_backend() {
    local backend=$1 log t0
    log="$(mktemp "${TMPDIR:-/tmp}/slimphonic-smoke-$backend.XXXXXX.log")"
    echo "== app smoke ($backend): SLIMPHONIC_SMOKE=1 SLIMPHONIC_BACKEND=$backend timeout $SMOKE_SECS_TIMEOUT cargo run ${SMOKE_PROFILE_ARGS[*]} (log: $log)"
    # One smoke run at a time on the whole machine: each plays the song out
    # loud on the real device, and two rituals (two worktrees, or a worktree
    # and master) reaching this step together played two songs at once. The
    # lock is a fixed path, not under TMPDIR, so every checkout shares it.
    exec {smoke_lock}>"$SMOKE_LOCK"
    if ! flock -n "$smoke_lock"; then
        echo "   (waiting for another smoke run to finish)"
        flock "$smoke_lock"
    fi
    t0=$SECONDS
    # Redirected to a file, never piped: piping alongside `timeout` has
    # dropped buffered stdout.
    (cd "$REPO" && SLIMPHONIC_SMOKE=1 SLIMPHONIC_BACKEND="$backend" timeout "$SMOKE_SECS_TIMEOUT" \
        cargo run "${SMOKE_PROFILE_ARGS[@]}" --quiet >"$log" 2>&1)
    local status=$?
    flock -u "$smoke_lock"
    exec {smoke_lock}>&-
    timed+=("$((SECONDS - t0)) app smoke ($backend)")
    grep -F '[smoke]' "$log"
    if [[ $status -eq 0 ]] && grep -qF '[smoke] shutdown done' "$log" \
        && grep -F '[smoke]' "$log" | grep -qF "backend=$backend"; then
        passed+=("app smoke ($backend)")
        # Kept only when the run failed.
        rm -f "$log"
    elif [[ $backend == jack && ${SLIMPHONIC_SMOKE_JACK:-0} != 1 ]] \
        && grep -qF 'SLIMPHONIC_BACKEND=jack:' "$log"; then
        echo "   (jack smoke skipped: $(grep -F 'SLIMPHONIC_BACKEND=jack:' "$log" | head -n 1))"
        rm -f "$log"
    else
        failed+=("app smoke ($backend)")
        echo "!! app smoke ($backend) failed (exit $status); the log's tail:"
        tail -n 20 "$log"
    fi
}

smoke_run() {
    # Built first, so the 30 s go to playing, the plugin scan and shutdown.
    local label="app release build"
    [[ "${SMOKE_PROFILE_ARGS[*]}" == "--profile fast" ]] && label="app fast build"
    step "$label" "$REPO" cargo build "${SMOKE_PROFILE_ARGS[@]}" --quiet
    smoke_backend cpal
    smoke_backend jack
}

if [[ $auto == 1 && $TIER == docs ]]; then
    step "docs audits" "$REPO" cargo test --quiet -- "${DOCS_AUDITS[@]}"
elif [[ $auto == 1 && $TIER == plugin ]]; then
    step "app tests that load the .clap files" "$REPO" cargo test --quiet -- "${PLUGIN_APP_TESTS[@]}"
    [[ $HAS_DOCS == 1 ]] && step "docs audits" "$REPO" cargo test --quiet -- "${DOCS_AUDITS[@]}"
elif [[ $smoke_only == 1 ]]; then
    smoke_run
elif [[ $run_app == 1 ]]; then
    check_project "$REPO" app 1
    [[ $smoke == 1 ]] && smoke_run
fi
if [[ ( $run_app == 1 && "${TIER:-}" != tests ) \
    || ( $auto == 1 && ( $TIER == plugin || ${#PLUGIN_FILES[@]} -gt 0 ) ) ]]; then
    if command -v cargo-about >/dev/null 2>&1; then
        step "licences" "$REPO" licenses_check
    else
        echo "== licences: skipped (cargo-about not installed)"
        skipped+=("licences")
    fi
fi
# Each project's own ritual is the whole one, whatever the app's tier skips.
for dir in "${projects[@]}"; do
    check_project "$dir" "${dir#"$REPO"/}" 0
done

# Not a step and never a failure: the hard stop is the source_audit test (7,000 lines).
# The app, every crate and every plugin, whichever of them this run checked.
big="$(cd "$REPO" && find src crates plugins tools -name target -prune -o -name '*.rs' -print0 \
    | xargs -0 wc -l | awk '$2 != "total" && $1 > 4000 {printf " %s %d", $2, $1}')"
[[ -n "$big" ]] && echo "files past 4,000 lines (a split is the managing session's call):$big"

# Every timed step on one line, longest first.
print_times() {
    [[ ${#timed[@]} -gt 0 ]] && echo "ritual: time: $(printf '%s\n' "${timed[@]}" | sort -rn | sed -E 's/^([0-9]+) (.*)/\2 \1 s/' | paste -sd, | sed 's/,/, /g')"
}
elapsed=$((SECONDS - started))
print_times
if [[ ${#failed[@]} -eq 0 ]]; then
    note=""
    [[ ${#skipped[@]} -eq 0 ]] || note=", skipped: ${skipped[*]}"
    echo "ritual: OK, ${#passed[@]} steps passed in ${elapsed} s$note"
    exit 0
fi
echo "ritual: FAILED: $(IFS=,; echo "${failed[*]}" | sed 's/,/, /g') (${#passed[@]} passed, ${elapsed} s)"
exit 1
