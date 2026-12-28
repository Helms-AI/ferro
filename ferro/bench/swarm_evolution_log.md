# Ferro Continuous Evolution Swarm Log

Persistent record of every `perf-judge`-approved iteration landed on `main`.

## Iteration #0 — Baseline (`f1160c55d`)
- Pure-Ferro self-hosted compiler (`747 KB`, `22,623` total pure-Ferro LOC, 0 non-Ferro files, `0 / 24` real-app parity debt).
- Median-of-3 baseline seeded into `ferro/bench/swarm_perf_ledger.tsv`.

## Iteration #1 — Contextual `.Variant` Patterns, Compound `const`, UTF-8/SHA-256 & `helios_showcase.ferro` Parity (`b02ca1823`)
- **Track:** Phase 2 — Language Completeness & Real-App Parity
- **What Was Done:** Factored `emit_enum_var_pat` in `selfhost_pat.blood` for contextual `.Variant` unit/tuple/struct patterns (shorthand, alias, nested sub-patterns, `..`) in `match`/`is`/`let..else`; propagated expected enum type into contextual `.Variant` constructors in `selfhost_emit.blood`; added compound `const` expressions in `selfhost_sym.blood`/`selfhost_emit.blood`; added RFC 3629 `@sh_validate_utf8` and `CC_SHA256`-backed `@sh_sha256` in `selfhost_rt.blood`; added `ferro/tests/real_app_parity/c09_contextual_enum_pats.ferro` (`+89` compiler LOC, `+134` test LOC).
- **What Was Unlocked:** All 3 `.ferro` Helios examples now compile, test, and run natively—including `ferro/examples/helios_showcase.ferro` (`3/3` tests, `174 ms` build, `122 ms` compute, Golden Master CK `9654191805050509757`)—plus full contextual enum pattern/constructor ergonomics, compound compile-time constants, RFC 3629 UTF-8 validation, and FIPS 180-4 SHA-256 across Ferro.
- **Performance Verdict:** ALL PASS (`self_build` `3,673 ms`, `gw_build` `619 ms`, `gw_1024` `8,053 ms`, `er_build` `643 ms`, `helios_hd` `4,047 ms` / `132.2 M rays/s`, 0-byte `stage2.ll == stage3.ll`, `ratchet == 0`, `real-app-ratchet == 0`, `HEAD:blood` exact).
