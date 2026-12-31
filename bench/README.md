# Ferro Benchmark & Oracle Parity Suite

Zero-dependency parity-before-timing benchmark suite comparing Ferro against Blood's frozen golden checksums (`../blood/bench/bvr/sums.tsv` and `../blood/bench/wasm/expected.tsv`) and matched Rust `-O3` reference twins.

## Contents

- `kernels/*.blood`: **22** conformance & benchmark kernels (19 native BVR + 3 freestanding WASM32).
- `rust_twins/src/main.rs`: Zero-crate Rust `-O3` reference twins verified 22/22 bit-identical against Blood's frozen oracle checksums.
- `abba.rs`: Zero-crate interleaved **ABBA** runner enforcing strict checksum parity before reporting median, min, IQR, and speedup ratios.

## Quick Verification

```sh
rustc -O -D warnings bench/rust_twins/src/main.rs -o /tmp/ferro_rust_twins
/tmp/ferro_rust_twins --verify-oracle ../blood

rustc -O -D warnings bench/abba.rs -o /tmp/ferro_abba
/tmp/ferro_abba \
  --a-name rust_a --a-cmd "/tmp/ferro_rust_twins --only service_dispatch --iters 3" \
  --b-name rust_b --b-cmd "/tmp/ferro_rust_twins --only service_dispatch --iters 3" \
  --expected 1238993384745835304 --rounds 2
```
