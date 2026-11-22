#!/usr/bin/env bash
# Regenerates gen/ (hello.c, hello.h) and eurydice/ (the headers the C needs) from hello.rs, with
# Eurydice (https://github.com/AeneasVerif/eurydice), already built, with its charon and karamel.
#
#   EURYDICE_HOME=<eurydice checkout> ./build-rust.sh
#
# charon needs the nightly pinned in charon/charon/rust-toolchain on PATH first (rustup's proxy
# cargo does that; a Homebrew rustc does not), and opam's environment for eurydice itself.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
home=${EURYDICE_HOME:?set EURYDICE_HOME to a built eurydice checkout}
work=$(mktemp -d)
trap 'rm -r "$work"' EXIT

"$home/charon/bin/charon" rustc --preset=eurydice --dest-file "$work/hello.llbc" \
    -- -Aunused --crate-type=lib "$here/hello.rs"
mkdir "$work/out"
"$home/eurydice" --output "$work/out" "$work/hello.llbc"

mkdir -p "$here/gen" "$here/eurydice/krml/internal"
# The invocation line names the temporary folder; the version line changes with every commit
sed -e '/KaRaMeL invocation:/d' -e '/KaRaMeL version:/d' "$work/out/hello.c" > "$here/gen/hello.c"
sed -e '/KaRaMeL invocation:/d' -e '/KaRaMeL version:/d' "$work/out/hello.h" > "$here/gen/hello.h"
cp "$home/include/eurydice_glue.h" "$here/eurydice/"
cp "$home/karamel/include/krml/internal/target.h" "$here/eurydice/krml/internal/"
cp "$home/karamel/include/krml/lowstar_endianness.h" "$here/eurydice/krml/"
