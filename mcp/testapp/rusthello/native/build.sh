#!/usr/bin/env bash
# Compiles this crate to a 68040 object file, rusthello.o, in the folder given (default: here).
# Needs a nightly with the m68k-unknown-none-elf target and its rust-src, first in PATH.
#
# An object, not a static library: the library carries compiler_builtins, whose memcpy and
# __divsi3 would be taken in place of libc's and libgcc's, and with them the rest of
# compiler_builtins, which Retro68's linker can't place (pointers from data to code).
# The large code model, because Retro68's linker script puts .rodata out of reach of the 16 bit
# PC-relative references of the default one.
set -euo pipefail
here=$(cd "$(dirname "$0")" && pwd)
out=${1:-$here}
target=$(mktemp -d)
trap 'rm -r "$target"' EXIT
cd "$here"
RUSTFLAGS="-C target-cpu=M68040 -C code-model=large" cargo rustc --release \
    --target m68k-unknown-none-elf -Zbuild-std=core --target-dir "$target" -- --emit=obj
cp "$target"/m68k-unknown-none-elf/release/build/rusthello/*/out/rusthello-*.o "$out/rusthello.o"
