# `clap_abi`

The hand-transcribed CLAP ABI the host and every bundled plugin build
against (`third_party/clap` is the reference; nothing compiles against
it). Before adding or changing a struct, read `src/clap_host/CLAUDE.md`,
section 11: fetch the actual C header, never write one from memory.
