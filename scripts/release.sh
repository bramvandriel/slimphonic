#!/usr/bin/env bash
# Builds dist/slimphonic_<version>_amd64.deb and tries it unpacked. Needs no root.
#
#   scripts/release.sh                   release build, then package
#   scripts/release.sh --binary <path>   package an existing binary
#   scripts/release.sh --without-songs   package without the demo song or templates, for tests
#
# The package's version is Cargo.toml's plus `prerelease` below.
# Every file from the repository is one git tracks, so local sample libraries and stray work
# cannot slip in. Needs dpkg-dev (dpkg-shlibdeps) and binutils.
set -euo pipefail
umask 022
export LC_ALL=C

die() { echo "release: $*" >&2; exit 1; }

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
ID=eu.slimphonic.Slimphonic
# The glibc of the oldest supported systems (Ubuntu 24.04, Mint 22; Debian 13 is newer).
MAX_GLIBC=2.39
# What the package's version adds to Cargo.toml's; empty at the final release. `~` sorts
# before the release itself, so apt upgrades from alpha to alpha and on to the release.
prerelease="~alpha1"

binary="" without_songs=""
while [[ $# -gt 0 ]]; do
    case "$1" in
        --binary) binary="$(realpath -e "${2:?--binary needs a path}")"; shift ;;
        --without-songs) without_songs=1 ;;
        *) die "usage: release.sh [--binary <path>] [--without-songs]" ;;
    esac
    shift
done
for tool in dpkg-deb dpkg-shlibdeps nm objdump readelf strip; do
    command -v "$tool" >/dev/null || die "$tool is missing (packages: dpkg-dev, binutils)"
done

version="$(sed -n 's/^version = "\(.*\)"/\1/p' "$REPO/Cargo.toml" | head -n 1)"
[[ -n "$version" ]] || die "no version in Cargo.toml"

# The app offers the `.slimphonic` files directly in these folders (`shipped_songs`).
empty="" suffix="" note=""
for kind in demo templates; do
    git -C "$REPO" -c core.quotePath=false ls-files "assets/songs/$kind" \
        | grep -iE "^assets/songs/$kind/[^/]*\.slimphonic$" >/dev/null \
        || empty="$empty assets/songs/$kind"
done
if [[ -n "$empty" ]]; then
    [[ -n "$without_songs" ]] \
        || die "no .slimphonic song is committed in:$empty (--without-songs packages without, for tests)"
    echo "release: warning: packaging without songs, none committed in:$empty" >&2
    suffix="-without-songs" note=", without songs: for tests only"
fi

# The home folder as named and as it resolves: either may end up in a build.
homes=("$HOME")
resolved_home="$(realpath -m "$HOME")"
[[ "$resolved_home" == "$HOME" ]] || homes+=("$resolved_home")

name="slimphonic_${version}${prerelease}_amd64$suffix.deb"
rm -f "$REPO/dist/$name"
target=""
if [[ -z "$binary" ]]; then
    [[ -z "$(git -C "$REPO" status --porcelain --untracked-files=no)" ]] \
        || die "tracked files are modified: commit them first"
    target="$(realpath -m "${CARGO_TARGET_DIR:-$REPO/target}")"
    # No home folder in what ships: panic locations are remapped here, and
    # SLIMPHONIC_INSTALLED leaves the checkout path out.
    flags=""
    [[ "$REPO/" == "$HOME/"* ]] || flags="--remap-path-prefix=$REPO=/build/checkout"
    for home in "${homes[@]}"; do flags+=" --remap-path-prefix=$home=/build"; done
    var=CARGO_TARGET_X86_64_UNKNOWN_LINUX_GNU_RUSTFLAGS
    (cd "$REPO" && env -u CARGO_BUILD_TARGET -u RUSTFLAGS -u CARGO_ENCODED_RUSTFLAGS "$var=${!var:+${!var} }$flags" SLIMPHONIC_INSTALLED=1 \
        cargo build --release --locked --target-dir "$target")
    binary="$target/release/slimphonic"
fi

tmp="$(mktemp -d "${TMPDIR:-/tmp}/slimphonic-release.XXXXXX")"
trap 'rm -rf "$tmp"' EXIT
root="$tmp/root"
lib="$root/usr/lib/slimphonic"
share="$root/usr/share/slimphonic"
doc="$root/usr/share/doc/slimphonic"
mkdir -p "$root/DEBIAN" "$root/usr/bin" "$lib" "$share" "$doc"

# Copies the tracked files matching the pathspecs to <dest>, keeping their repository paths.
put_tracked() {
    local dest="$1" file
    shift
    git -C "$REPO" ls-files -z -- "$@" | while IFS= read -r -d '' file; do
        install -Dm644 "$REPO/$file" "$dest/$file"
    done
}

strip -o "$root/usr/bin/slimphonic" "$binary"
chmod 755 "$root/usr/bin/slimphonic"

# The bundled plugins are the ones the app's own table names.
plugins="$(awk -F'"' '
    /^pub\(crate\) const BUNDLED:/ { table = 1 }
    table && /^\];/ { exit }
    table && /dir: "/ { dir = $2 }
    table && /file: "/ { print dir, $2 }
' "$REPO/src/plugin_library.rs")"
[[ -n "$plugins" ]] || die "no BUNDLED table in src/plugin_library.rs"
claps=()
while read -r dir file; do
    clap="plugins/$dir/x86_64-unknown-linux-gnu/$file"
    git -C "$REPO" ls-files --error-unmatch "$clap" >/dev/null || die "$clap is not committed"
    put_tracked "$lib" "$clap"
    claps+=("$lib/$clap")
    # The sounds live under share, linked back so that `../sounds` beside the .clap resolves.
    put_tracked "$share" "plugins/$dir/sounds"
    if [[ -d "$share/plugins/$dir/sounds" ]]; then
        ln -s "../../../../share/slimphonic/plugins/$dir/sounds" "$lib/plugins/$dir/sounds"
    fi
    put_tracked "$doc" "plugins/$dir/THIRD-PARTY-LICENSES.txt"
done <<<"$plugins"

for file in "$root/usr/bin/slimphonic" "${claps[@]}"; do
    for home in "${homes[@]}"; do
        status=0
        grep -aqF -- "$home" "$file" || status=$?
        [[ $status != 1 ]] || continue
        [[ $status == 0 ]] || die "grep could not read ${file##*/}"
        [[ -z "$target" ]] || die "${file##*/} contains $home"
        echo "release: warning: ${file##*/} contains $home: for development only" >&2
    done
done
for file in "${claps[@]}"; do
    sections="$(readelf -S --wide "$file")" || die "readelf could not read ${file##*/}"
    [[ "$sections" != *" .debug"* && "$sections" != *" .zdebug"* ]] \
        || die "${file##*/} has a debug section"
done

put_tracked "$share" assets/presets
put_tracked "$share" assets/songs
songs=""
[[ ! -d "$share/assets/songs" ]] || songs="$(du -sh "$share/assets/songs" | cut -f1)"
ln -s ../../share/slimphonic/assets "$lib/assets"

put_tracked "$doc" assets/fonts/DejaVu-LICENSE
for file in THIRD-PARTY-LICENSES.txt LICENSE-MIT LICENSE-APACHE packaging/linux/copyright \
    $(git -C "$REPO" ls-files 'crates/*/LICENSE-*' | grep -vE 'LICENSE-(MIT|APACHE)$'); do
    install -m644 "$REPO/$file" "$doc/${file##*/}"
done

desktop="$root/usr/share/applications/$ID.desktop"
metainfo="$root/usr/share/metainfo/$ID.metainfo.xml"
install -Dm644 "$REPO/packaging/linux/$ID.desktop" "$desktop"
# `.slimphonic` as a file type; dpkg's triggers of shared-mime-info register it.
install -Dm644 "$REPO/packaging/linux/$ID.xml" "$root/usr/share/mime/packages/$ID.xml"
install -Dm644 "$REPO/packaging/linux/$ID.metainfo.xml" "$metainfo"
date="$(git -C "$REPO" log -1 --format=%cs)"
sed -i "s|^</component>|  <releases>\n    <release version=\"$version$prerelease\" date=\"$date\"/>\n  </releases>\n</component>|" "$metainfo"
# Icons, once there are any: packaging/linux/<id>.svg and <id>-{48,64,128,256}.png.
icons="$root/usr/share/icons/hicolor"
while IFS= read -r file; do
    case "$file" in
        *.svg) install -Dm644 "$REPO/$file" "$icons/scalable/apps/$ID.svg" ;;
        *.png)
            size="${file##*-}"
            size="${size%.png}"
            install -Dm644 "$REPO/$file" "$icons/${size}x$size/apps/$ID.png"
            ;;
    esac
done < <(git -C "$REPO" ls-files "packaging/linux/$ID.svg" "packaging/linux/$ID-*.png")
if [[ -d "$icons" ]]; then
    echo "Icon=$ID" >>"$desktop"
fi
if command -v desktop-file-validate >/dev/null; then
    desktop-file-validate "$desktop" || die "the desktop file does not validate"
fi
if command -v appstreamcli >/dev/null; then
    appstreamcli validate --no-net "$metainfo" || die "the metainfo file does not validate"
fi

for file in "$root/usr/bin/slimphonic" "${claps[@]}"; do
    needs="$(objdump -T "$file" | grep -oE 'GLIBC_[0-9.]+' | sed 's/GLIBC_//' | sort -uV | tail -n 1)"
    [[ "$(printf '%s\n' "$needs" "$MAX_GLIBC" | sort -V | tail -n 1)" == "$MAX_GLIBC" ]] \
        || die "${file##*/} needs glibc $needs, newer than $MAX_GLIBC: build on an older system"
done

# The export encoders are inside the binary: none of their names is among its dynamic symbols.
if nm -D "$root/usr/bin/slimphonic" | grep -E ' (vorbis|ogg|lame)_'; then
    die "the binary does not carry its own export encoders"
fi

# dpkg-shlibdeps reads the linked libraries; it wants a debian/control beside it.
mkdir -p "$tmp/shlibs/debian"
printf 'Source: slimphonic\n\nPackage: slimphonic\nArchitecture: amd64\n' >"$tmp/shlibs/debian/control"
linked="$(cd "$tmp/shlibs" && dpkg-shlibdeps -O "$root/usr/bin/slimphonic" "${claps[@]}")"
linked="${linked#shlibs:Depends=}"
[[ -n "$linked" ]] || die "dpkg-shlibdeps found no dependencies"
# What winit and glutin open at run time, which no link record shows.
opened="libx11-6, libx11-xcb1, libxcb1, libxcursor1, libxi6, libxrender1, libxkbcommon0, libxkbcommon-x11-0, libgl1, libegl1"

(cd "$root" && find usr -type f -print0 | sort -z | xargs -0 md5sum >DEBIAN/md5sums)
cat >"$root/DEBIAN/control" <<EOF
Package: slimphonic
Version: $version$prerelease
Architecture: amd64
Maintainer: Bram van Driel <info@slimphonic.eu>
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Depends: $linked, $opened
Recommends: pipewire-jack, rtkit, curl, unzip, xdg-utils, libwebkit2gtk-4.1-0
Suggests: binutils, 7zip | p7zip-full, pkexec
Section: sound
Priority: optional
Homepage: https://slimphonic.eu
Description: A free, open-source digital audio workstation
 Slimphonic is a free and open-source Digital Audio Workstation (DAW) for
 recording, arranging and mixing music.
 .
 Slimphonic DAW is light on the CPU, has a fast one-screen workflow, and plays
 every note exactly in time. It comes with a bundle of samples, instruments,
 effects, and mastering tools. It works with your own CLAP and VST3 plugins,
 and helps you discover great new ones.
EOF

dpkg-deb --root-owner-group --build "$root" "$tmp/$name" >/dev/null

# The package as a user gets it: no checkout data folder, no settings, no display.
mkdir "$tmp/unpacked" "$tmp/home"
dpkg-deb -x "$tmp/$name" "$tmp/unpacked"
broken="$(find "$tmp/unpacked" -xtype l)"
[[ -z "$broken" ]] || die "broken links in the package: $broken"
# The sounds are found through the links under lib.
for set in slimphonic_piano/sounds/grand slimphonic_winds/sounds/trumpet; do
    [[ -f "$tmp/unpacked/usr/lib/slimphonic/plugins/$set/manifest.json" ]] \
        || die "no sound set at $set"
done
unpacked() { env -i HOME="$tmp/home" TMPDIR="$tmp/home" "$tmp/unpacked/usr/bin/slimphonic" "$@"; }
said="$(unpacked --version)" || die "--version failed"
[[ "$said" == "Slimphonic $version" ]] || die "the binary says '$said', Cargo.toml says $version"
unpacked --self-test || die "--self-test failed"

mkdir -p "$REPO/dist"
mv "$tmp/$name" "$REPO/dist/$name"
echo "release: dist/$name, $(du -h "$REPO/dist/$name" | cut -f1)${songs:+ (songs: $songs unpacked)}$note"
