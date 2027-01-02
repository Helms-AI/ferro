#!/bin/sh
# Build the compiler with itself, then build one of its programs.
# Usage: sh ci/compiler.sh ferro|ferro-pkg PLATFORM OUTPUT
# A released Ferro builds stage 1. Stages 2 and 3 must produce the same code.
set -eu
cd "$(dirname "$0")/.."
name=$1 platform=$2 out=$3
case "$name" in
    ferro) source=compiler/drive ;;
    ferro-pkg) source=compiler/pkg ;;
    *) echo "Choose ferro or ferro-pkg" >&2; exit 2 ;;
esac
stages=target/stages
if [ ! -x "$stages/ferro" ] || [ -n "$(find compiler std pkg -newer "$stages/ferro" -name '*.ferro' | head -1)" ]; then
    rm -rf "$stages" && mkdir -p "$stages"
    "${FERRO_BIN:-ferro}" build compiler/drive -o "$stages/1"
    "$stages/1" build compiler/drive --emit-llvm "$stages/2.ll" -o "$stages/2"
    "$stages/2" build compiler/drive --emit-llvm "$stages/3.ll" -o "$stages/3"
    cmp "$stages/2.ll" "$stages/3.ll" || { echo "stages 2 and 3 differ" >&2; exit 1; }
    mv "$stages/3" "$stages/ferro"
    echo "The compiler reproduces itself"
fi
case "$platform" in
    macos-arm64) "$stages/ferro" build "$source" -o "$out" ;;
    linux-x86_64 | linux-aarch64)
        zig=$(command -v "${FERRO_ZIG:-zig}") || { echo "Zig is needed. Install it, or set FERRO_ZIG" >&2; exit 1; }
        "$stages/ferro" build "$source" --target "$platform" -o "$out.o"
        "$zig" cc -target "${platform#linux-}-linux-musl" -static -s "$out.o" -o "$out"
        rm -f "$out.o"
        ;;
    *) echo "There is no Ferro for $platform yet" >&2; exit 2 ;;
esac
