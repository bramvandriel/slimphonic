#!/usr/bin/env bash
# CI only: fmt, test and both clippies for each Cargo project named. Every project runs even
# after a failure, and each failure becomes an annotation, readable without the job's log.
set -uo pipefail
failed=0 names=""
for dir in "$@"; do
    [ -f "$dir/Cargo.toml" ] || continue
    echo "::group::$dir"
    if ! (cd "$dir" && cargo fmt --check && cargo test --quiet && cargo clippy --quiet --all-targets \
        && cargo "+$PINNED_TOOLCHAIN" clippy --quiet --all-targets) 2>&1 | tee "$RUNNER_TEMP/project.log"; then
        message="$(grep -E -A6 '^(error|Diff in)|panicked|FAILED' "$RUNNER_TEMP/project.log" | head -n 30)"
        message="${message//'%'/%25}"
        echo "::error title=$dir::${message//$'\n'/%0A}"
        failed=1
        names+=" $dir"
    fi
    echo "::endgroup::"
done
# GitHub shows only the first annotations of a step: the last one names every failure.
[ "$failed" = 0 ] || echo "::error title=Failed projects::$names"
exit "$failed"
