#!/usr/bin/env bash
set -euo pipefail

# Builds every bundled Slimphonic CLAP plugin in release mode and
# symlinks the resulting .clap file into ~/.clap — the standard
# per-user CLAP plugin directory (see src/clap_host.rs's own
# default_search_paths doc comment: $CLAP_PATH if set, else ~/.clap
# and /usr/lib/clap, the standard Linux locations from the CLAP spec).
# Any CLAP-compatible host (Bitwig, REAPER, ...) that follows the same
# spec'd search path will discover them there the same way our own
# host already does from plugins/slimphonic_*/ directly.
#
# Symlinked, not copied: rebuilding a plugin after an edit (each
# plugin's own documented "cargo build --release && cp .../libX.so
# X.clap" rebuild command) is picked up by every CLAP host
# automatically from then on, with no need to re-run this script.
#
# This *does* rebuild + overwrite the committed X.clap binary in each
# plugin's own directory (same file `git status` already tracks) —
# so what you're testing in another host is always what's actually on
# disk in this working tree right now, not a possibly-stale committed
# binary. That can show up as a byte-diff in `git status` afterward
# even if nothing meaningful changed (compiler output isn't always
# byte-reproducible) — nothing is committed automatically.
#
# Usage: tools/install_clap_plugins.sh

REPO_ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
CLAP_DIR="${CLAP_INSTALL_DIR:-$HOME/.clap}"
mkdir -p "$CLAP_DIR"

# dir:so_name:clap_name — the crate name doesn't always match the
# shipped .clap name (see each plugin's own top-of-file "Rebuild after
# editing" doc comment for the authoritative mapping). so_name empty
# means "no self-contained rebuild here, just (re)link the already-
# committed .clap as-is" — currently only slimphonic_triadic_synth, the one
# C-authored (not Cargo) bundled plugin, whose own rebuild needs a
# system-installed CLAP SDK header (`clap/clap.h`) this repo doesn't
# vendor, so guessing an -I path here could silently build against the
# wrong SDK version rather than fail loudly.
PLUGINS=(
  "slimphonic_compressor:libslimphonic_compressor.so:compressor.clap"
  "slimphonic_delay:libslimphonic_delay.so:delay.clap"
  "slimphonic_drumkit:libslimphonic_drumkit.so:drumkit.clap"
  "slimphonic_gate:libslimphonic_gate.so:gate.clap"
  "slimphonic_limiter:libslimphonic_limiter.so:limiter.clap"
  "slimphonic_parametric_eq:libslimphonic_parametric_eq.so:parametric_eq.clap"
  "slimphonic_recorder:libslimphonic_recorder.so:recorder.clap"
  "slimphonic_reverb:libslimphonic_reverb.so:reverb.clap"
  "slimphonic_sampler:libslimphonic_sampler.so:sampler.clap"
  "slimphonic_saturation:libslimphonic_saturation.so:saturation.clap"
  "slimphonic_triadic_synth::triadic_synth.clap"
  "slimphonic_wummsgeber:libslimphonic_wummsgeber.so:wummsgeber.clap"
)

echo "Installing bundled Slimphonic CLAP plugins into $CLAP_DIR"
echo

for entry in "${PLUGINS[@]}"; do
  IFS=":" read -r dir so_name clap_name <<<"$entry"
  plugin_dir="$REPO_ROOT/plugins/$dir"
  if [[ ! -d "$plugin_dir" ]]; then
    echo "!! $plugin_dir not found, skipping" >&2
    continue
  fi
  if [[ -z "$so_name" ]]; then
    echo "==> Linking already-built $dir (no self-contained rebuild — see this script's own PLUGINS comment)"
    if [[ ! -f "$plugin_dir/$clap_name" ]]; then
      echo "!! $plugin_dir/$clap_name not found, skipping $dir" >&2
      continue
    fi
    ln -sf "$plugin_dir/$clap_name" "$CLAP_DIR/$clap_name"
    echo "   -> $CLAP_DIR/$clap_name (committed binary, possibly stale if edited locally)"
    continue
  fi
  echo "==> Building $dir"
  (cd "$plugin_dir" && cargo build --release --quiet)
  so_file="$plugin_dir/target/release/$so_name"
  if [[ ! -f "$so_file" ]]; then
    echo "!! Expected $so_file not found, skipping $dir" >&2
    continue
  fi
  cp "$so_file" "$plugin_dir/$clap_name"
  ln -sf "$plugin_dir/$clap_name" "$CLAP_DIR/$clap_name"
  echo "   -> $CLAP_DIR/$clap_name"
done

echo
echo "Done. In Bitwig: Settings -> Locations -> Plug-in Locations should already include ~/.clap;"
echo "if not, add it there, then rescan plugins."
