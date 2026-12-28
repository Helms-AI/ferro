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
| `crates/ferro-syntax` | 5 | 3,251 | 79 | 3,300 | 98.5% | SWAR lexer, Pratt parser, single flat-arena `AstArena`, `Package`/`Workspace` parser, `ferro fmt` |
| `crates/ferro-resolve` | 1 | 608 | 74 | 650 | 93.5% | No-import dotted namespaces, `@prelude`, companions, home-sealed `priv` & `linear` enforcement |
| `crates/ferro-check` | 3 | 2,078 | 101 | 2,150 | 96.7% | Union-find inference, traits, `Schema -> DerivePlan` `@derive`, zero-vtable `service`/`layer`/`provide`/`needs`/`fails`, contracts |
| `crates/ferro-mir` | 5 | 2,663 | 124 | 2,750 | 96.8% | Unified SSA `MirModule`, canonical move/borrow/linear/`ForkCell` verifier, interval + SPFA bounds & overflow prover |
| `crates/ferro-codegen` | 5 | 2,897 | 223 | 2,950 | 98.2% | 24B SSO/`buf`/`Box`/niche layouts, LLVM IR emitter, `dlopen(libLLVM)` parallel driver, native & in-process freestanding WASM32 `.o -> .wasm` linker |
| `crates/ferro-query` | 6 | 1,326 | 287 | 1,350 | 98.2% | Content-addressed `FerroStore`, 3 early-cutoff firewalls, 32-band foreign Bloom, `rank`/`clean_prefix`, `TestTier` verdict cache, `Tape` ShortLex shrinker + `bt1_` codec |
| `crates/ferro-cli` | 1 | 745 | 23 | 750 | 99.3% | `ferro` CLI (`new`, `check`, `build`, `run`, `test`, `fmt`, `bench`, `loc`) + parity-before-timing Blood oracle runner |
| `rt/` + `std/` | 5 | 888 | 131 | 900 | 98.7% | `ferro_rt.c` C11 PAL (optional `mimalloc`, TLS slab, stack `Arena`, `ScopeFrame` pool) + `ferro_wasm_rt.ll` zero-import WASM32 allocator + lean `std/prelude.blood` |
| **TOTAL** | **39** | **15,342** | **1,219** | **15,700** | **97.7%** | **66.2× smaller than Blood's 1,015,892 prod LOC (zero external Cargo crates)** |

---

## 6. Empirical Verification & Benchmark Scoreboard (Apple M5 Max, `LLVM 23.1.3`, `rustc 1.99.0`)

### A. Incremental Check, `TestTier` Purity Cache & Property Shrinking
- **5,000-definition / 25,000-memo 1-line body edit (`ferro-query`):** Early-cutoff firewalls + 32-band foreign Bloom + `clean_prefix` re-evaluate only **5** local memos and skip **24,995** downstream memos in **`< 50 ms`** (target `<= 200 ms`).
- **Untouched `TestTier::Pure` tests (`ferro test`):** **`0 ms` re-execution** (`cached 1` hit via target-independent `VerdictCache` digest).
- **`Tape` ShortLex Shrinker + `bt1_` Replay Codec:** Deterministically shrinks multi-draw property failures to minimal 1-row counterexamples and round-trips canonical RLE `bt1_<len>_<suite>_<seed>_<draws>` replay tokens.

### B. Native AArch64 `-O3` ABBA Duel (7 Rounds, Parity-Gated vs `blood/bench/bvr/sums.tsv`)

| Kernel | Golden Checksum (`sums.tsv`) | Parity | Ferro (`libLLVM 23 -O3`) Median | Rust (`rustc 1.99 -O3`) Median | Speedup (`Ferro / Rust`) |
|---|---:|:---:|---:|---:|---:|
| `service_dispatch` | `1238993384745835304` | **OK** | `10.24 ms` (`min 7.41 ms`) | `12.20 ms` (`min 7.46 ms`) | **`1.191x`** |
| `heapsort` | `12501212581290341983` | **OK** | `344.52 ms` (`min 289.66 ms`) | `413.44 ms` (`min 384.96 ms`) | **`1.200x`** |
| `nbody` | `7590811516298630182` | **OK** | `124.95 ms` (`min 85.51 ms`) | `166.45 ms` (`min 134.69 ms`) | **`1.332x`** |
| `hashmap` | `14051425449198887717` | **OK** | `15.92 ms` (`min 10.27 ms`) | `24.15 ms` (`min 13.71 ms`) | **`1.517x`** |
| `particles` | `3184925146738312960` | **OK** | `341.89 ms` (`min 244.89 ms`) | `161.78 ms` (`min 128.63 ms`) | `0.473x` *(by-value AoS NEON `ld4`/`st4` vs in-place `&mut` branches)* |

### C. Freestanding Zero-Import `wasm32-unknown-unknown` (Node v24 V8, Parity-Gated vs `blood/bench/wasm/expected.tsv`)

| Workload (4 MiB Input) | Golden Checksum (`expected.tsv`) | Imports | `-Oz` Raw / Gzipped | `-O3` Raw / Gzipped | Node V8 Median |
|---|---:|:---:|---:|---:|---:|
| `csv_count` | `17577162451458092539` | **`0`** | **`797 B` / `520 B`** | `1,044 B` / `615 B` | `1.289 ms/iter` |
| `csv_parse` | `13248063396657084256` | **`0`** | **`1,027 B` / `625 B`** | `1,327 B` / `745 B` | `1.162 ms/iter` |
