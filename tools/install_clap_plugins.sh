#!/usr/bin/env bash
set -euo pipefail

# Rebuilds every bundled Slimphonic CLAP plugin (`scripts/ritual.sh rebuild-clap`, so the
# committed binaries carry no home folder) and symlinks it into ~/.clap, the per-user CLAP
# folder of the spec (`scan_roots` in src/clap_host/scan.rs), where Bitwig, REAPER and other
# hosts find it. Symlinked, not copied: a later rebuild reaches them without running this again.
#
# The committed .clap files are replaced, so `git status` may show them as changed even when
# only the bytes differ. Nothing is committed.
#
# Usage: tools/install_clap_plugins.sh

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLAP_DIR="${CLAP_INSTALL_DIR:-$HOME/.clap}"
mkdir -p "$CLAP_DIR"

# The committed binaries sit in a per-target folder (plugin_library::bundled_clap).
TARGET_TRIPLE="$(rustc -vV | sed -n 's/^host: //p')"

for plugin_dir in "$REPO_ROOT"/plugins/slimphonic_*/; do
  name="$(basename "$plugin_dir")"
  [[ "$name" == slimphonic_test_probe ]] && continue # a test fixture, never linked
  "$REPO_ROOT/scripts/ritual.sh" rebuild-clap "$name"
  for clap in "$plugin_dir$TARGET_TRIPLE"/*.clap; do
    ln -sf "$clap" "$CLAP_DIR/$(basename "$clap")"
    echo "   -> $CLAP_DIR/$(basename "$clap")"
  done
done

echo
echo "Done. In Bitwig: Settings -> Locations -> Plug-in Locations should already include ~/.clap;"
echo "if not, add it there, then rescan plugins."
