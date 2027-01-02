#!/bin/sh
# Test the finished compiler on real Linux. It calls clang to link programs.
set -eu
cd "$(dirname "$0")/.."
command -v clang >/dev/null || { sudo apt-get update -q && sudo apt-get install -y -q clang; }
case "$(uname -m)" in x86_64) platform=linux-x86_64 ;; *) platform=linux-aarch64 ;; esac
sh ci/test.sh "$FERRO_BUILT/bin/$platform/ferro"
