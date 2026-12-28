#!/usr/bin/env bash
# Installs a built .deb on clean systems (Podman, nothing kept), runs the app's self-test there
# and opens its window under a virtual X server, without a sound device.
# Usage: scripts/deb-install-test.sh dist/slimphonic_<version>_amd64.deb [image...]
set -euo pipefail
deb="$(realpath "${1:?usage: deb-install-test.sh <package.deb> [image...]}")"
shift
[[ $# -gt 0 ]] || set -- docker.io/library/ubuntu:24.04 docker.io/library/debian:13
failed=0
for image in "$@"; do
    echo "== $image"
    # Without the recommended packages first: the app must start on its Depends alone.
    podman run --rm -v "$deb:/tmp/slimphonic.deb:ro" "$image" bash -euc '
        export DEBIAN_FRONTEND=noninteractive
        apt-get update -qq
        apt-get install -y -qq --no-install-recommends /tmp/slimphonic.deb >/tmp/apt.log 2>&1 \
            || { tail -n 20 /tmp/apt.log; exit 1; }
        if ldd /usr/bin/slimphonic | grep "not found"; then exit 1; fi
        slimphonic --version
        slimphonic --self-test
        test -f /usr/share/applications/eu.slimphonic.Slimphonic.desktop
        # The libraries the Depends alone brought.
        ldconfig -p >/tmp/had
        # A virtual X server and a software GL, as every desktop has its own.
        apt-get install -y -qq --no-install-recommends xvfb xauth libgl1-mesa-dri libglx-mesa0 \
            >/tmp/apt.log 2>&1 || { tail -n 20 /tmp/apt.log; exit 1; }
        SLIMPHONIC_SMOKE=1 SLIMPHONIC_SMOKE_SECS=3 timeout 120 xvfb-run -a \
            env LD_DEBUG=files LD_DEBUG_OUTPUT=/tmp/loaded slimphonic >/tmp/window.log 2>&1 \
            || { cat /tmp/window.log; exit 1; }
        grep "^\[smoke\]" /tmp/window.log
        # Frames were drawn (the first builds the song) and the app closed its window itself.
        grep -qF "[smoke] song built" /tmp/window.log
        grep -qxF "[smoke] shutdown done" /tmp/window.log
        if grep -qE "FAILED|without a frame|frames had stopped" /tmp/window.log; then exit 1; fi
        # What the app opened by name must not have come in with the test tools.
        for name in $(sed -n "s/.*file=\([^ ]*\) .*dynamically loaded by slimphonic .*/\1/p" \
            /tmp/loaded.*); do
            if ! grep -qF "$name " /tmp/had && ldconfig -p | grep -qF "$name "; then
                echo "the app loads $name, which only the test tools brought: add it to Depends"
                exit 1
            fi
        done
        # Every desktop has these, a bare image does not: they register the file type and
        # which application claims it.
        apt-get install -y -qq shared-mime-info desktop-file-utils >/tmp/apt.log 2>&1 \
            || { tail -n 20 /tmp/apt.log; exit 1; }
        grep -qF "application/x-slimphonic:*.slimphonic" /usr/share/mime/globs2
        grep -q "^application/x-slimphonic=eu.slimphonic.Slimphonic.desktop;" \
            /usr/share/applications/mimeinfo.cache
        apt-get purge -y -qq slimphonic >/dev/null 2>&1
        if test -e /usr/lib/slimphonic || test -e /usr/share/slimphonic \
            || test -e /usr/share/mime/packages/eu.slimphonic.Slimphonic.xml; then exit 1; fi' \
        && echo "OK $image" || { echo "FAILED $image"; failed=1; }
done
exit "$failed"
