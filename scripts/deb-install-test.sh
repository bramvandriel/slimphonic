#!/usr/bin/env bash
# Installs a built .deb on clean systems (Podman, nothing kept) and runs the app's self-test there.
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
        apt-get purge -y -qq slimphonic >/dev/null 2>&1
        if test -e /usr/lib/slimphonic || test -e /usr/share/slimphonic; then exit 1; fi' \
        && echo "OK $image" || { echo "FAILED $image"; failed=1; }
done
exit "$failed"
