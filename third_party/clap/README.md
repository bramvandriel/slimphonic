# CLAP headers (vendored)

The header-only CLAP SDK, `include/clap/`, copied unmodified from
https://github.com/free-audio/clap at version 1.2.10 (commit
`a47f6ba`), MIT licensed (see `LICENSE`).

Only `plugins/slimphonic_triadic_synth` (the one C-authored bundled
plugin) compiles against these; the Rust host and plugins use the
hand-transcribed `crates/clap_abi` instead. Vendored so that the synth
can be rebuilt from a fresh clone without a system-wide SDK install:

    tools/install_clap_plugins.sh

or by hand, from the plugin's own directory:

    gcc -shared -fPIC -O2 -I../../third_party/clap/include \
        -o triadic_synth.clap triadic_synth_clap.c -lm

To upgrade: replace `include/` with the new tag's `include/`, update
the version above, and rebuild the synth.
