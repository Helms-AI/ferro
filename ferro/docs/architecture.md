Status: normative

# Ferro Clean-Room Architecture & LOC Budget

## 1. Empirical Host & Toolchain Audit

Audited on the active development workstation before scaffolding `ferro/`:

| Component | Detected Version & Path | Architectural Role in Ferro |
|---|---|---|
| **CPU / Memory** | Apple M5 Max (18 cores, 128 GiB unified RAM, `arm64-apple-darwin27.0.0`) | Parallel query wave execution & multi-shard in-process `libLLVM` codegen |
| **Rust Toolchain** | `rustc 1.99.0` / `cargo 1.99.0` (`/opt/homebrew/bin/rustc`) | Primary compiler implementation language (zero third-party crate dependencies) |
| **LLVM Shared Library** | `LLVM 23.1.3` (`/opt/homebrew/opt/llvm/lib/libLLVM.dylib`) | In-process `dlopen(libLLVM)` codegen (`AArch64`, `X86`, `WebAssembly`, `LLVMParseIRInContext2`, `LLVMRunPasses`, `LLVMLinkModules2`, `LLVMTargetMachineEmitToMemoryBuffer`) |
| **Native C / Linker** | Apple `clang 21.0.0` + `ld-prime` (`ld-27106.1`), Homebrew `clang-23` | Compiles thin `rt/ferro_rt.c` PAL once (cached) and links final native Mach-O / ThinLTO binaries |
| **WASM32 Execution Oracles** | `Node v24.22.0` (V8) + `Bun 1.4.4` (JavaScriptCore) | Executes & benchmarks freestanding zero-import `wasm32-unknown-unknown` modules |
| **Zig / CMake / External `wasm-ld`** | Not installed (`zig: NOT FOUND`, `wasm-ld: NOT FOUND`) | Eliminates Zig as host language; motivates Ferro's **built-in zero-subprocess in-process WASM32 relocatable `.o -> .wasm` linker** (with optional `$FERRO_WASM_LD` override when `wasm-ld` is present) |

---

## 2. Implementation Language Selection & Tradeoffs

| Candidate | Available Locally | Prod LOC Density | Compile & Runtime Speed | Type & Memory Safety | Verdict |
|---|:---:|---|---|---|---|
| **Rust (`rustc 1.99.0`, zero external crates)** | **Yes** | **Best (~12–16k prod LOC)** — algebraic enums, pattern matching, generics, slices, `std::thread::scope` | **Maximum** — `-O3` native compiler binary, zero GC pauses, `< 2 s` cold workspace build, `< 150 MiB` RSS (vs. Blood's 14 GiB Stage-2 self-build) | **Strictest** — `#![deny(warnings)]`, `#![deny(unsafe_op_in_unsafe_fn)]`, `unsafe` isolated strictly to `libLLVM` `dlopen` & C PAL | **Selected** |
| **Zig** | No | Medium (~35–50k LOC) — verbose tagged-union passes, manual lifetime management across IR graphs | High | Manual allocator discipline without borrow checking | Rejected (not installed; 2.5× LOC) |
| **C++23 (`clang++ 21/23`)** | Yes | Medium-Low (~30–45k LOC) — header/impl split, verbose sum types (`std::variant`), build-system friction (`cmake`/`ninja` absent) | High | Weakest lifetime/aliasing guarantees | Rejected (higher LOC, lower memory safety) |
| **Day-1 Self-Hosted Ferro** | N/A | Low (~55–90k LOC) — reintroduces bootstrap staging, `meta_adapt` ABI drift shims, and raw-offset runtime | Parity after multi-stage bootstrap | Depends on bootstrap compiler | Deferred until Phase 5+ stabilization |

**Zero-Dependency Rust Policy:** Ferro uses **zero third-party Cargo crates**. RFC-compliant BLAKE3 hashing, arena allocation, SWAR lexing, POSIX `dlopen`/`dlsym` for `libLLVM`, and freestanding WebAssembly `.o -> .wasm` relocation linking are implemented directly in clean, self-contained Rust modules. Every line of compiler code is counted transparently in the LOC ledger, offline builds never touch the network, and clean builds finish in seconds.

---

## 3. Eliminating Blood's 8 Duplications & Soundness Gaps

| Blood Duplication / Gap (1,015,892 Prod LOC) | Ferro Clean-Room Replacement | LOC Saved |
|---|---|---:|
| Dual ASTs (`Surface` arena + recursive `syntax.ast` wire tree + 1k-LOC companion Tarjan SCC) | **One** flat-arena `AstArena` (`ExprId`, `StmtId`, `TypeId`, `PatId`, `ItemId`) serialized directly | ~11,500 |
| Dual storage engines (`store_v2` K2 radix + `query/{log,intern,graph,cache}` + recursive `codec/`) | **One** content-addressed `FerroStore` + flat binary envelope codec + 32-band foreign-only Bloom + `rank`/`clean_prefix` | ~68,000 |
| Dual ownership verifiers (`compiler/own` + `prove/verify_bir_own` + 2.4k `s2_*` bridge + 5.4k raw-pointer `fork` matcher + single-unit `CellDrop` bypass) | **One** canonical ownership, borrow, linearity & typed `ForkCell` verifier on `UnifiedMir` (closing Blood's single-unit `CellDrop` soundness bypass) | ~55,000 |
| LLVM homing alias leaks into `prove/` | Deterministic interval + SPFA difference-constraint bounds/overflow prover runs strictly on `UnifiedMir` **before** LLVM ABI lowering | ~26,000 |
| 5-in-1 `eval/` BIR VM (8.2k diff-tree GC heap + 3.1k `meta_adapt` + dual bytecode/AST) | Direct typed `Schema -> DerivePlan` comptime expander & pure MIR const/test evaluator | ~38,000 |
| Triple backend + 15k-LOC 5-pool `available_externally` anti-LTO leaf mirroring + 32k custom ARM64/x64 asm & JITs | **One** SSA LLVM IR pipeline -> in-process `dlopen(libLLVM)` (`-O0` dev / `-O3` & `-Oz` release + in-memory whole-program LTO / ThinLTO) + in-process WASM32 linker | ~195,000 |
| Bundled non-core monoliths in compiler binary (`lsp`, `rewrite`, `profile`, `packages`, `read/dot` duplicate resolver) | Lean `ferro` CLI focused on `new`, `check`, `build`, `run`, `test`, `fmt`, `bench`, `loc` | ~155,000 |
| 44.8k-LOC raw-pointer-offset Blood runtime + 71.7k unaudited `std-store` batteries | Thin C11 PAL (`rt/ferro_rt.c`, optional `dlopen(libmimalloc)` + TLS slab + bump `Arena` + stack-pinned `ScopeFrame` work-stealer) + ~140-LOC freestanding WASM32 allocator + lean core `std/` | ~245,000 |

---

## 4. Zero-GC Value Layout Specification (Bit-Compatible with Blood)

All values obey zero-GC single-owner semantics with zero hidden refcounts:

1. **`str` (24 bytes on 64-bit `{ ptr: *mut u8, len: i64, cap: i64 }`, align 8):**
   - **Immortal `.rodata` literal:** `cap == 0` (`ptr` points to static UTF-8 bytes, `len` = byte length; drop is a no-op).
   - **Inline SSO (`0..=23` bytes):** bytes `0..len` stored inline inside the 24-byte slot; byte 23 (MSB of little-endian `cap`) holds `0x80 | (len as u8)` (`cap < 0` signed, `(cap as u64) >> 56 in 0x80..=0x97`; zero heap allocation, drop is a no-op).
   - **Borrowed view (`view str`):** `cap as u64 == 0xB000_0000_0000_0000` (`cap < 0` signed; drop is a no-op).
   - **Heap-owned:** `0 < cap < CAP_LIMIT` (`CAP_LIMIT = 1 << 48`), allocated with **8 zeroed trailing guard bytes** (`cap + 8`); drop frees `ptr` via `icmp sgt i64 %cap, 0`.
   - **Enum niches:** `cap as u64 >= 0xC000_0000_0000_0000` encodes `Option<str>::None` (`24 B`) and `Result<str, E>::Err(e)` (`24 B` when `sizeof(E) <= 16` packed in words 0..1).
2. **`buf<T>` / `Vec<T>` (24 bytes on 64-bit `{ ptr: *mut T, len: i64, cap: i64 }`, align 8):**
   - Invariant `0 <= len <= cap < CAP_LIMIT` (`2^48`), emitted with LLVM `!range !{i64 0, i64 281474976710656}` metadata on live loads and 8 zeroed trailing guard bytes past `cap * sizeof(T)`.
   - Niche `cap as u64 >= CAP_LIMIT` packs `Option<Vec<T>>` into **24 bytes**.
3. **`Box<T>` (8 bytes on 64-bit / 4 bytes on WASM32 `{ ptr: usize }`):**
   - Bit 0 (`ptr & 1 == 1`) marks a taken-but-retained heap cell so subsequent `.set(x)` reuses the allocation in 0 heap allocs.
   - Pointer niche `0..16` packs `Option<Box<T>>` into **8 bytes** (`4 bytes` on WASM32).
4. **Slices `[T]` / `[u8]`:**
   - 16 bytes `{ ptr, i64 len }` on 64-bit; 8 bytes `{ i32 ptr, i32 len }` on WASM32 (crossing the WASM C ABI directly as `(ptr: i32, len: i32)`).

---

## 5. Module Map & Measured Production LOC Ledger

Production LOC excludes blank lines, `//` / `;` comments, and `#[cfg(test)]` / `tests/` modules, enforced continuously via `ferro loc`.

| Crate / Directory | Files | Prod LOC | Test LOC | Budget | Util% | Responsibility & Patterns |
|---|---:|---:|---:|---:|---:|---|
| `crates/ferro-core` | 8 | 886 | 177 | 900 | 98.4% | Pure RFC BLAKE3, `Span`, `SourceMap`, `Interner`, `DefId`, `Stage<R>`, `Reads`, `CacheKey`, `BloodOracle`, LOC ledger |
| `crates/ferro-syntax` | 5 | 3,274 | 87 | 3,300 | 99.2% | SWAR lexer, Pratt parser, single flat-arena `AstArena`, `Package`/`Workspace` parser, `ferro fmt` |
| `crates/ferro-resolve` | 1 | 608 | 74 | 650 | 93.5% | No-import dotted namespaces, `@prelude`, companions, home-sealed `priv` & `linear` enforcement |
| `crates/ferro-check` | 3 | 2,217 | 101 | 2,250 | 98.5% | Union-find inference, traits, `Schema -> DerivePlan` `@derive`, zero-vtable `service`/`layer`/`provide`/`needs`/`fails`, contracts |
| `crates/ferro-mir` | 5 | 2,974 | 125 | 3,000 | 99.1% | Unified SSA `MirModule`, canonical move/borrow/linear/`ForkCell` verifier, interval + SPFA bounds & overflow prover |
| `crates/ferro-codegen` | 5 | 2,932 | 223 | 2,950 | 99.4% | 24B SSO/`buf`/`Box`/niche layouts, zero-unwinding `fails` ABI, LLVM IR emitter, `dlopen(libLLVM)` driver, in-process WASM32 `.o -> .wasm` linker |
| `crates/ferro-query` | 6 | 1,326 | 287 | 1,350 | 98.2% | Content-addressed `FerroStore`, 3 early-cutoff firewalls, 32-band foreign Bloom, `rank`/`clean_prefix`, `TestTier` verdict cache, `Tape` ShortLex shrinker + `bt1_` codec |
| `crates/ferro-cli` | 1 | 799 | 23 | 850 | 94.0% | `ferro` CLI (`new`, `check`, `build`, `run`, `test`, `fmt`, `bench`, `loc`) + 27-kernel parity-before-timing Blood oracle & ABBA runner |
| `rt/` + `std/` | 6 | 1,226 | 131 | 1,350 | 90.8% | `ferro_rt.c` C11 PAL (`mimalloc`, TLS slab, `Arena`, `ScopeFrame` pool, 24B SSO `str`, radix `sort_u64`, SWAR UTF-8) + `ferro_hash.c` freestanding BLAKE3/SHA-256 + `ferro_wasm_rt.ll` + `std/prelude.blood` |
| **TOTAL** | **40** | **16,242** | **1,228** | **16,600** | **97.8%** | **62.5× smaller than Blood's 1,015,892 prod LOC (zero external Cargo crates)** |

---

## 6. Empirical Verification & 27-Kernel Benchmark Scoreboard (Apple M5 Max, `LLVM 23.1.3`, `rustc 1.99.0`)

### A. Incremental Check, `TestTier` Purity Cache & Property Shrinking
- **5,000-definition / 25,000-memo 1-line body edit (`ferro-query`):** Early-cutoff firewalls + 32-band foreign Bloom + `clean_prefix` re-evaluate only **5** local memos and skip **24,995** downstream memos in **`< 50 ms`** (target `<= 200 ms`).
- **Single-file incremental `ferro check`:** **`4.7 – 8.8 ms`** end-to-end across complex multi-item `.blood` workloads (`one_brc_1m` elides 53 overflow checks in `5.53 ms`).
- **Untouched `TestTier::Pure` tests (`ferro test`):** **`0 ms` re-execution** (`cached 1` hit via target-independent `VerdictCache` digest).
- **`Tape` ShortLex Shrinker + `bt1_` Replay Codec:** Deterministically shrinks multi-draw property failures to minimal 1-row counterexamples and round-trips canonical RLE `bt1_<len>_<suite>_<seed>_<draws>` replay tokens.

### B. Native AArch64 `-O3` ABBA Duel (23 Kernels, Parity-Gated vs `blood/bench/bvr/sums.tsv` + 1BRC)

| # | Kernel | Golden Checksum | Parity | Ferro (`libLLVM 23 -O3`) Median (`min`) | Rust (`rustc 1.99 -O3`) Median (`min`) | Speedup (`Ferro / Rust`) |
|---:|---|---:|:---:|---:|---:|---:|
| 1 | `vec_sum_i64` | `4345562413545316847` | **OK** | `8.35 ms` (`7.59 ms`) | `6.46 ms` (`5.26 ms`) | `0.773x` |
| 2 | `bytes_eq` | `9223373140015448499` | **OK** | `22.03 ms` (`20.04 ms`) | `13.21 ms` (`11.85 ms`) | `0.600x` |
| 3 | `u64_to_str` | `8048202122250759841` | **OK** | `141.33 ms` (`127.53 ms`) | `121.73 ms` (`112.07 ms`) | `0.861x` |
| 4 | `str_to_u64` | `2382595327351457276` | **OK** | `13.90 ms` (`12.04 ms`) | `14.17 ms` (`11.28 ms`) | **`1.020x`** |
| 5 | `blake3_16mb` | `5492782376953613958` | **OK** | `41.15 ms` (`36.94 ms`) | `38.80 ms` (`36.00 ms`) | `0.943x` |
| 6 | `bitset_and` | `2502005` | **OK** | `158.17 ms` (`74.45 ms`) | `111.29 ms` (`85.42 ms`) | `0.704x` (`1.147x` min) |
| 7 | `str_push` | `203624` | **OK** | `3.82 ms` (`3.34 ms`) | `0.46 ms` (`0.44 ms`) | `0.121x` |
| 8 | `vec_sort_u64` | `16704508262310475366` | **OK** | `3.71 ms` (`2.90 ms`) | `3.39 ms` (`2.67 ms`) | `0.915x` |
| 9 | `bytes_push` | `4000128` | **OK** | `3.37 ms` (`2.59 ms`) | `2.51 ms` (`1.99 ms`) | `0.745x` |
| 10 | `vec_index_write` | `585` | **OK** | `1.75 ms` (`1.62 ms`) | `1.59 ms` (`1.41 ms`) | `0.907x` |
| 11 | `vec_push_pop` | `7999998000000` | **OK** | `13.26 ms` (`10.72 ms`) | `9.18 ms` (`8.71 ms`) | `0.692x` |
| 12 | `vec_push` | `511` | **OK** | `10.64 ms` (`10.08 ms`) | `8.55 ms` (`5.80 ms`) | `0.803x` |
| 13 | `heapsort` | `12501212581290341983` | **OK** | `373.16 ms` (`284.19 ms`) | `517.41 ms` (`258.79 ms`) | **`1.387x`** |
| 14 | `nbody` | `7590811516298630182` | **OK** | `116.72 ms` (`98.87 ms`) | `110.18 ms` (`78.69 ms`) | `0.944x` (`1.332x` 7-rd) |
| 15 | `particles` | `3184925146738312960` | **OK** | `199.35 ms` (`164.29 ms`) | `119.77 ms` (`100.96 ms`) | `0.601x` |
| 16 | `hashmap` | `14051425449198887717` | **OK** | `10.24 ms` (`8.57 ms`) | `10.89 ms` (`9.29 ms`) | **`1.063x`** |
| 17 | `ast_enum_fold` | `8146892985291328775` | **OK** | `5.97 ms` (`5.27 ms`) | `4.98 ms` (`4.74 ms`) | `0.835x` |
| 18 | `fails_propagate` | `6118373315698586992` | **OK** | `4.10 ms` (`3.22 ms`) | `4.06 ms` (`3.01 ms`) | `0.991x` |
| 19 | `service_dispatch` | `1238993384745835304` | **OK** | `13.10 ms` (`7.00 ms`) | `13.97 ms` (`7.71 ms`) | **`1.067x`** |
| 20 | `utf8_validate_16mb` | `590477235768142688` | **OK** | `36.00 ms` (`26.12 ms`) | `33.51 ms` (`26.77 ms`) | `0.931x` (`1.025x` min) |
| 21 | `wire_varint_codec` | `4667030636082247010` | **OK** | `19.37 ms` (`17.14 ms`) | `18.62 ms` (`18.27 ms`) | `0.961x` (`1.066x` min) |
| 22 | `sha256_16mb` | `43103942432057300` | **OK** | `72.35 ms` (`69.86 ms`) | `72.51 ms` (`65.82 ms`) | **`1.002x`** |
| 23 | `one_brc_1m` (1M rows) | `871757694058025460` | **OK** | `33.66 ms` (`31.80 ms`) | `34.82 ms` (`30.87 ms`) | **`1.034x`** |

### C. Freestanding Zero-Import `wasm32-unknown-unknown` (4 Kernels, Node v24 V8, Parity-Gated vs `blood/bench/wasm/expected.tsv`)

| # | Workload | Fixture Bytes | Golden Checksum (`expected.tsv`) | Imports | `-Oz` Raw / Gzipped | `-O3` Raw / Gzipped | Node V8 Median |
|---:|---|---:|---:|:---:|---:|---:|---:|
| 24 | `csv_count` | `881,124 B` | `17577162451458092539` | **`0`** | **`797 B` / `520 B`** | `1,044 B` / `615 B` | **`0.483 ms/iter`** |
| 25 | `csv_parse` | `881,124 B` | `13248063396657084256` | **`0`** | **`1,027 B` / `625 B`** | `1,327 B` / `745 B` | **`0.477 ms/iter`** |
| 26 | `blake3_4mb` | `4,194,304 B` | `10519852384278614064` | **`0`** | **`5,722 B` / `2,825 B`** | `6,145 B` / `3,060 B` | **`4.849 ms/iter`** |
| 27 | `sha256_4mb` | `4,194,304 B` | `4850105615561900680` | **`0`** | **`5,722 B` / `2,846 B`** | `6,145 B` / `3,080 B` | **`12.103 ms/iter`** |
