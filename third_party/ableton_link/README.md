# Ableton Link and asio (vendored)

Source copies for the app's Ableton Link support (GPL-3.0-or-later app; Link is taken under
GPL-2.0-or-later "or later", asio is BSL-1.0). Nothing under `crates/` or `plugins/` may
reference this directory: those are `MIT OR Apache-2.0`. Every file is unmodified; the licences
are `LICENSE.md`, `GNU-GPL-v2.0.md` (Link), `asio/LICENSE_1_0.txt` (asio) and `NOTICE`, which
`scripts/ritual.sh licenses` appends to the app's `THIRD-PARTY-LICENSES.txt`.

## Versions

- Link: tag `Link-4.1.1`, commit `5ba907ae027a8c2ec8824463e37296dcefc5e9be`
- asio: commit `8806a6803cde7054c3049d3666d3ec36786568c5` (the commit the tag's
  `modules/asio-standalone` submodule points at)

## Layout

- `include/ableton/`: Link's headers (`Link.hpp`, `Link.ipp`, `LinkAudio.*`, `discovery/`,
  `link/`, `link_audio/`, `platforms/`, `util/`).
- `asio/include/`: asio's `include/` (`asio.hpp`, `asio/`).

## Update recipe

Do this in a new empty directory outside the repository, and run no script from the clone.

```sh
TAG=Link-4.1.1
git clone --depth 1 --branch "$TAG" https://github.com/Ableton/link link
cd link
git ls-tree HEAD modules/asio-standalone      # the asio commit to use
git submodule update --init --depth 1 modules/asio-standalone
D=<repo>/third_party/ableton_link
rm -r "$D/include" "$D/asio"
mkdir -p "$D/include" "$D/asio"
cp -r include/ableton "$D/include/ableton"
find "$D/include" -type d -name test -prune -exec rm -r {} +
cp LICENSE.md GNU-GPL-v2.0.md "$D/"
cp -r modules/asio-standalone/include "$D/asio/include"
cp modules/asio-standalone/LICENSE_1_0.txt "$D/asio/"
```

Then update the versions above and `NOTICE` (copyright years), run `scripts/ritual.sh licenses`
and redo the audit below.

## Left out

- Link: everything but `include/ableton/` and the two licence files (`src/`, `examples/`,
  `extensions/`, `third_party/` with Catch, `cmake_include/`, `ci/`, `assets/`, the guidelines
  PDF, `include/CMakeLists.txt`), and the `test/` directories under `include/ableton/`.
- asio: everything but `include/` and `LICENSE_1_0.txt` (`src/`, the autotools and
  packaging files, `README`, `COPYING`).

## Audio-thread call audit

To be filled by U9.
