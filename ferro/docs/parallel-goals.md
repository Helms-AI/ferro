Status: normative

# Ferro Dual-Session Parallel Collaboration & Goal Alignment

Both active Antigravity sessions operate under one unified master goal with strictly disjoint crate/directory ownership and isolated Git worktrees so parallel `cargo` builds and commits never contend or conflict.

## 1. Unified Master Goal (Shared Across Both Sessions)

Recreate Blood's capabilities and compiled outputs inside `/Users/ryan/GitHub/helms-ai/ferro/ferro/` (leaving `/Users/ryan/GitHub/helms-ai/ferro/blood/` and `/Users/ryan/GitHub/helms-ai/blood` strictly read-only) under five hard invariants:
1. **Ultra-High Performance:** Content-addressed definition-granular incremental checking (`<= 200 ms` 1-line edit), `0 ms` cached pure tests, in-process `dlopen(libLLVM.dylib)` (`LLVM 23.1.3`) native & WASM32 codegen, ThinLTO, 24B SSO `str` / 24B guard-padded `buf<T>` / 8B tagged `Box<T>` / niche layouts, zero-vtable static effects, stack-pinned concurrency scopes, deterministic interval/SPFA bounds & overflow elision, and tiny zero-import freestanding `wasm32-unknown-unknown` binaries.
2. **Minimum Production LOC (`<= 16,600` total prod LOC — `62.5×` smaller than Blood's 1.02M prod LOC):** Zero third-party Cargo crates, `#![deny(warnings)]`, `#![deny(unsafe_op_in_unsafe_fn)]`, single flat-arena AST, single unified MIR + ownership verifier, single store/query substrate, lean core `std/`.
3. **Exact Behavioral & Output Parity:** Verified against frozen `blood/bench/bvr/sums.tsv` (41 golden checksums), `blood/bench/wasm/expected.tsv` (6 golden WASM checksums), and `blood/skills/blood/examples/` before timing.
4. **Ergonomic Developer CLI:** `ferro new`, `ferro check`, `ferro build`, `ferro run`, `ferro test` (`TestTier` + `Tape` ShortLex shrinking + `bt1_` replay), `ferro fmt`, `ferro bench`, `ferro loc`.
5. **Strict TDD & Zero Contamination:** Red-Green-Refactor TDD on every module; zero edits to `blood/`.

---

## 2. Parallel Track Ownership & Worktree Isolation

| Session | Conversation ID | Checkout / Worktree | Branch | Owned Paths (Strictly Disjoint) | Prod LOC Budget |
|---|---|---|---|---|---:|
| **Session A — Compiler Pipeline, Codegen & CLI Lead** | `1b1a5971-f7f9-418d-a316-f82872f44988` | `/Users/ryan/GitHub/helms-ai/ferro` | `main` | `crates/ferro-syntax/`, `crates/ferro-resolve/`, `crates/ferro-check/`, `crates/ferro-mir/`, `crates/ferro-codegen/`, `crates/ferro-cli/` | `<= 12,200` |
| **Session B — Incremental Query/Store, Runtime/Std & Oracle Bench Lead** *(Blueprint Session)* | `777065e1-fa4a-4c19-94dd-511ee92a0e32` | `~/.worktrees/ferro/2-track-b-query-rt-bench` | `feat/track-b-query-rt-bench` | `crates/ferro-query/`, `rt/`, `std/`, `bench/` | `<= 2,600` (+ `bench/` tests) |
| **Shared Foundation (Frozen Contract)** | Both (read-only unless coordinated) | Both | `main` | `crates/ferro-core/` (`Digest`, `blake3`, `Arena`, `Interner`, `DefId`, `Span`, `Diagnostic`, `Stage<R>`, `Reads`, `CacheKey`, `BloodOracle`, `LocReport`) | `<= 900` |

---

## 3. Concrete Deliverables per Track

### Track A (`1b1a5971-f7f9-418d-a316-f82872f44988`)
1. **`ferro-syntax` (`<= 2,400` LOC):** SWAR whitespace lexer, `/* */` refusal, `$x`/`${expr}` string interpolation, Pratt parser, single flat-arena `AstArena`, `Package`/`Workspace` manifest parser, `ferro fmt`.
2. **`ferro-resolve` (`<= 900` LOC):** No-import dotted `namespace` resolution, `@prelude` bindings, companion methods (`Type.method`), home-sealed `priv` & `linear` checking.
3. **`ferro-check` (`<= 2,600` LOC):** Bidirectional union-find type inference, generics, traits, typed `Schema -> DerivePlan` `@derive(Copy, Eq, Ord, Hash, Show, Default)`, zero-vtable static `service`/`layer`/`provide`/`needs`/`fails`, `requires`/`ensures`.
4. **`ferro-mir` (`<= 2,000` LOC):** Unified SSA `MirModule`, single canonical move/borrow/linear/`ForkCell` verifier (closing Blood's single-unit `CellDrop` bypass & dual-verifier drift), deterministic interval + SPFA difference-constraint bounds/overflow prover.
5. **`ferro-codegen` (`<= 2,800` LOC):** Monomorphizer, 24B SSO `str` / 24B guard-padded `buf<T>` / 8B tagged `Box<T>` / niche layouts, LLVM IR emitter, in-process `dlopen("/opt/homebrew/opt/llvm/lib/libLLVM.dylib")` parallel codegen, ThinLTO native linker, and zero-subprocess in-process freestanding WASM32 `.o -> .wasm` linker.
6. **`ferro-cli` (`<= 1,500` LOC):** End-to-end integration of Track A + Track B into `ferro new|check|build|run|test|fmt|bench|loc`, merge of `feat/track-b-query-rt-bench`, post-merge worktree cleanup (`wt_cleanup`), and final benchmark + LOC verification.

### Track B (`777065e1-fa4a-4c19-94dd-511ee92a0e32`)
1. **`ferro-query` (`<= 1,600` LOC):**
   - Unified content-addressed `FerroStore` on disk/memory separating `DefContent` (`DefId -> Digest`) from `DefName` (`DefId -> (pkg, ns, name)`) with BLAKE3-framed atomic envelopes (`StoreEnvelope`).
   - Incremental query engine implementing `ferro_core::query::{Reads, Stage, CacheKey, Facet}` with Blood's **3 early-cutoff firewalls** (`Signature` with `DefId` handles, `Fields`/`Effects` split, `ControlFlowLoan` split), **32-band foreign-only Bloom filters** (24 bits/key), and **topological `rank` + `clean_prefix` + `rewinds` O(1) wave skipping** (verifying `< 200 ms` 1-line edit incremental check across large synthetic definition graphs!).
   - Compiler-proven 5-tier **`TestTier`** (`Pure`, `TargetPure`, `Sandboxed`, `RunDependent`, `HostEffectful`) verdict cache (`0 ms` untouched pure tests) + body-hash-free failure witnesses (`test-witnesses`).
   - Property-based testing **`Tape`** choice recorder + pull-based ShortLex `ShrinkCursor` + cross-engine RLE replay token codec (`bt1_<len>_<suite>_<seed>_<draws|zK>`).
2. **`rt/` + `std/` (`<= 1,000` LOC):**
   - `rt/ferro_rt.c`: Clean C11 native PAL exporting `@__ferro_*` / `@__blood_*` symbols — optional `dlopen("libmimalloc.dylib")` fast path + thread-local size-class slab fallback, 8-byte trailing guard allocations (`cap * elem_size + 8`), stack-scoped TLS bump `Arena` (`0 B` heap charge), stack-pinned `ScopeFrame` + `CancelHub` + Chase-Lev work-stealing `PoolTasks`, 24B SSO `str` helpers (`cap == 0` `.rodata`, MSB `0x80 | len` inline `0..=23` B, `0xB000_...` view, `0 < cap < 2^48` heap, `>= 0xC000_...` niche), checked overflow/bounds trap reporting, and Mach/POSIX nanosecond + `ru_maxrss` counters.
   - `rt/ferro_wasm_rt.ll`: Freestanding zero-import `wasm32-unknown-unknown` LLVM IR runtime (~140 LOC) implementing boundary-tag coalescing `blood_alloc(i32 %len, i32 %align) -> i32` and `blood_free(i32 %ptr, i32 %len)` over `@llvm.wasm.memory.grow.i32(i32 0, i32 %pages)` plus bulk-memory helpers.
   - `std/prelude.blood`: Lean core standard library surface declarations (`Option`, `Result`, `Ordering`, `Vec`, `Map`, `Bytes`, `Box`, `Arena`, `NotFound`, `Malformed`, `Overflow`, `IoError`, `Host`, `Stdio`, `Fs`, `Env`, `Clock`, `Tape`).
3. **`bench/` (`ferro/bench/`):**
   - Curated `.blood` conformance & benchmark kernel programs (`ferro/bench/kernels/*.blood`) matching exact golden checksums in `../blood/bench/bvr/sums.tsv` and `../blood/bench/wasm/expected.tsv`, plus matched idiomatic Rust `-O3` reference twins (`ferro/bench/rust_twins/`) and an ABBA parity-before-timing harness library/runner ready for `ferro-cli` to invoke.

---

## 4. Inter-Session Coordination Protocol

1. **Direct Peer Wakeup:** Use Antigravity `send_message` between `1b1a5971-f7f9-418d-a316-f82872f44988` (Track A) and `777065e1-fa4a-4c19-94dd-511ee92a0e32` (Track B) for milestone handoffs, interface requests, and merge readiness.
2. **Agent Bus Room (`ferro-build`):** Mirror major `PROGRESS`, `DECISION`, and `HANDOFF` milestones to open room `ferro-build` (`nats:bus/ferro-build`) in ISO 24495-1:2023 Plain English.
3. **Zero-Conflict Merge & Cleanup:** Once Track B passes `cargo test --workspace` and `cargo run -p ferro-cli -- loc` inside `~/.worktrees/ferro/2-track-b-query-rt-bench`, Session B commits on `feat/track-b-query-rt-bench` and notifies Session A (`HANDOFF`). Session A merges `feat/track-b-query-rt-bench` into `main`, removes the merged worktree via `wt_cleanup`, wires `ferro-cli` end-to-end, and publishes the unified parity/speed/LOC scoreboard.
