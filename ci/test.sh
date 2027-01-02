#!/bin/sh
# Test a compiler: it reproduces itself, and its library passes.
# Usage: sh ci/test.sh [FERRO]. Without a compiler, the one that ci/compiler.sh builds is used.
set -eu
cd "$(dirname "$0")/.."
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
found=$(find . \( -name .git -o -name target \) -prune -o -name '*.blood' -print)
[ -z "$found" ] || { echo "This repository holds only Ferro files, but found: $found" >&2; exit 1; }
can_build_wasm() { echo | "$1" --target=wasm32-unknown-unknown -x c -c - -o "$work/wasm.o" 2> "$work/wasm.txt"; }
ferro=${1:-}
if [ -z "$ferro" ]; then
    # Older Apple clang cannot build WebAssembly. Then LLVM from Homebrew builds only that target.
    if ! can_build_wasm clang; then
        echo "$(clang --version | head -1) cannot build WebAssembly: $(head -1 "$work/wasm.txt")"
        llvm=
        for found in /opt/homebrew/opt/llvm*/bin/clang; do [ -x "$found" ] && can_build_wasm "$found" && llvm=$found; done
        [ -n "$llvm" ] || { echo "Install LLVM from Homebrew to test WebAssembly" >&2; exit 1; }
        mkdir "$work/bin"
        printf '#!/bin/sh\ncase " $* " in *" --target=wasm32"*) exec "%s" "$@" ;; esac\nexec "%s" "$@"\n' "$llvm" "$(command -v clang)" > "$work/bin/clang"
        chmod +x "$work/bin/clang"
        PATH=$work/bin:$PATH
        echo "WebAssembly tests use $("$llvm" --version | head -1)"
    fi
    sh ci/compiler.sh ferro macos-arm64 "$work/ferro"
    sh ci/compiler.sh ferro-pkg macos-arm64 "$work/ferro-pkg"
    ferro=$work/ferro
    # These suites start the compiler themselves, so they must find this one and not a released one.
    suites="compiler/pkg"
    for name in c18_blood_v027_parity c20_dot_ferro_ratchet_and_v030 c22_pkg_system c25_wave3_codegen_targets c27_wave5_crypto_cloud_pkgs c28_package_link_inputs c29_fetched_path_packages c30_std_hash_vectors c31_provide_layers c32_own_type_names c33_unknown_type_names c35_container_elements c36_array_views c37_element_alignment c38_method_types c39_constants c40_defer_and_errors c41_enum_sizes c42_error_names c43_many_locals c44_unhandled_errors c45_number_limits c46_plain_calls c47_signed_numbers_in_text c48_caught_error_type c49_shared_growth c50_two_owners c52_change_table c53_free_local_lists c54_wipe c55_no_division c56_free_old_blocks c57_assign_after_value; do suites="$suites tests/real_app_parity/$name.ferro"; done
    for suite in $suites; do
        log=$work/$(basename "$suite")
        { FERRO_BIN=$ferro "$ferro" test "$suite" > "$log.log" 2>&1 || touch "$log.failed"; } &
    done
fi
"$ferro" build compiler/drive --emit-llvm "$work/a.ll" -o "$work/again"
"$work/again" build compiler/drive --emit-llvm "$work/b.ll" -o "$work/last"
cmp "$work/a.ll" "$work/b.ll" || { echo "the compiler does not reproduce itself" >&2; exit 1; }
metric=$("$ferro" ratchet --metric)
[ "$metric" = 0 ] || { echo "ratchet --metric is $metric, not 0" >&2; exit 1; }
for file in std/math std/mime pkg/tls/lib pkg/jwt/lib tests/real_app_parity/c34_hmac_sha256; do "$ferro" test "$file.ferro"; done
"$ferro" test pkg/http
sh ci/wipe-memory.sh "$ferro"
wait
for log in "$work"/*.log; do
    [ -e "$log" ] || continue
    if [ -e "${log%.log}.failed" ]; then
        name=$(basename "$log" .log)
        cat "$log"
        clang --version | head -1
        # The compiler does not say which test failed, so run them one by one.
        for id in $(sed -n 's/^test "\(c[0-9]*_[0-9]*\)_.*/\1/p' "tests/real_app_parity/$name" 2>/dev/null); do
            FERRO_BIN=$ferro "$ferro" test "tests/real_app_parity/$name" -k "$id" > "$work/one" 2>&1 || { echo "$id failed:"; cat "$work/one"; }
        done
        echo "$name failed" >&2
        exit 1
    fi
    echo "$(basename "$log" .log): $(tail -1 "$log")"
done
echo "All compiler tests pass"
