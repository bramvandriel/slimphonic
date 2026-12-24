#!/usr/bin/env bash
# One app build at a time, in line, for several agents working at once: scripts/buildq.sh <command...>
# (14 GB of memory holds one). BUILDQ_FIRST=1 (a merge) goes ahead of everyone who has not
# started: the others hand their turn back while its flag file is there.
first=/tmp/slimphonic-buildq.first
exec 9>/tmp/slimphonic-buildq.lock
if [ -n "${BUILDQ_FIRST:-}" ]; then
    touch "$first"
    trap 'rm -f "$first"' EXIT
    flock 9
else
    while :; do
        flock 9
        [ -e "$first" ] || break
        flock -u 9
        sleep 5
    done
fi
while pgrep -f 'rustc --crate-name slimphonic ' >/dev/null; do sleep 3; done
"$@" 9>&-
