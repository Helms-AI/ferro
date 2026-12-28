# Helms-AI / ferro

Clean-room repository separating the **Ferro** greenfield compiler & runtime implementation (`ferro/`) from the frozen **Blood** reference snapshot (`blood/`).

## Repository Layout

| Directory | Role | Mutation Policy |
|---|---|---|
| [`ferro/`](ferro/) | **Greenfield Ferro implementation** — compiler, unified MIR/ownership/numeric prover, content-addressed incremental query engine, zero-GC value layouts, in-process LLVM & freestanding WASM32 backend, runtime, minimal core `std/`, CLI (`ferro`), and oracle benchmark harness | Active clean-room development |
| [`blood/`](blood/) | **Read-only reference & conformance/benchmark oracle** — frozen `v0.0.25` snapshot (`6abc157`) moved intact with full Git history (`blood/bench/bvr/sums.tsv`, `blood/bench/wasm/`, `blood/bench/blood-test/`, `blood/bench/1brc/`, `blood/examples/`, `blood/skills/blood/examples/`) | **Read-only — never modified** |

## Invariants

1. **Strict Separation:** Never mix Ferro source files into `blood/`, and never modify files under `blood/`. Upstream Blood history also remains preserved untouched on the `upstream-blood` branch.
2. **Five Optimization Pillars (`ferro/`):**
   - **Ultra-High Performance:** Definition-granular content-addressed incrementality (`<= 200 ms` 1-line edit checks, `0 ms` cached pure tests), in-process `dlopen(libLLVM)` codegen, ThinLTO, 24B SSO `str` / 24B `buf<T>` / 8B `Box<T>` / niche layouts, zero-vtable static effects, stack-pinned concurrency scopes, deterministic zero-SMT bounds/overflow elision, and tiny freestanding WASM32 modules.
   - **Minimum Production LOC:** Single flat-arena AST, single unified SSA MIR + canonical ownership/borrow verifier, single content-addressed store + query engine, single clean backend pipeline, and lean core `std/`.
   - **Strict Static Typing & Soundness:** Maximum compiler strictness (`#![deny(warnings)]`, zero untyped escapes) closing dual-verifier and single-unit fork-drop soundness gaps.
   - **Exact Output & Behavioral Parity:** Verified against `blood/` golden checksums (`blood/bench/bvr/sums.tsv`, `blood/bench/wasm/expected.tsv`, and starter/example programs) before timing.
   - **Ergonomic Developer Tooling:** `ferro new`, `ferro check`, `ferro build`, `ferro run`, `ferro test` (with `TestTier` purity skipping + `Tape` ShortLex shrinking + `bt1_` replay), `ferro fmt`, and `ferro bench`.

See [`ferro/docs/architecture.md`](ferro/docs/architecture.md) for the implementation architecture, LOC budget ledger, and benchmark scoreboard.
