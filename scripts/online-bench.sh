#!/usr/bin/env bash
# Benchmarks the Online libraries pages (the web child's `bench` mode) under WebKit
# environment variants (none, no DMABUF, optionally a given render node), one table each. Builds nothing: needs target/release/slimphonic.
set -u

usage() {
  cat <<'USAGE'
Usage: scripts/online-bench.sh [--runs N] [--site ID]... [--render-node PATH] [--visible]

Runs target/release/slimphonic in bench mode once per WebKit variant:
  (none)
  WEBKIT_DISABLE_DMABUF_RENDERER=1
  WEBKIT_WEB_RENDER_DEVICE_FILE=<the render node>   (only with --render-node, and only when
                                                     that node exists)
and prints which variant precedes each table (the tables go to stderr, one JSON line per
run to stdout).

  --runs N     runs per site (default 3)
  --site ID    measure only this library; repeatable (default every active library)
  --render-node PATH  a second GPU's node to try, e.g. /dev/dri/renderD129
  --visible    real windows on the desktop instead of off-screen ones (includes compositing)
  --help       this text
USAGE
}

runs=3
visible=false
sites=()
render_node=""
while [ $# -gt 0 ]; do
  case "$1" in
    --help|-h) usage; exit 0 ;;
    --runs) runs="${2:?--runs needs a number}"; shift 2 ;;
    --site) sites+=("${2:?--site needs an id}"); shift 2 ;;
    --render-node) render_node="${2:?--render-node needs a path}"; shift 2 ;;
    --visible) visible=true; shift ;;
    *) echo "unknown option $1" >&2; usage >&2; exit 2 ;;
  esac
done
case "$runs" in ''|*[!0-9]*) echo "--runs must be a number" >&2; exit 2 ;; esac

root="$(cd "$(dirname "$0")/.." && pwd)"
bin="${CARGO_TARGET_DIR:-$root/target}/release/slimphonic"
[ -x "$bin" ] || { echo "no $bin: run cargo build --release first" >&2; exit 2; }

json="{\"mode\":\"bench\",\"runs\":$runs,\"visible\":$visible"
if [ ${#sites[@]} -gt 0 ]; then
  list=$(printf '"%s",' "${sites[@]}")
  json="$json,\"sites\":[${list%,}]"
fi
json="$json}"

status=0
run_variant() {
  local label="$1"; shift
  echo "=== variant: $label"
  env "$@" SLIMPHONIC_WEB="$json" "$bin" >/dev/null || status=1
}
run_variant "(none)" -u WEBKIT_DISABLE_DMABUF_RENDERER
run_variant "WEBKIT_DISABLE_DMABUF_RENDERER=1" WEBKIT_DISABLE_DMABUF_RENDERER=1
if [ -n "$render_node" ]; then
  if [ -e "$render_node" ]; then
    run_variant "WEBKIT_WEB_RENDER_DEVICE_FILE=$render_node" \
      WEBKIT_WEB_RENDER_DEVICE_FILE="$render_node"
  else
    echo "=== variant skipped: no render node $render_node" >&2
  fi
fi
exit $status
