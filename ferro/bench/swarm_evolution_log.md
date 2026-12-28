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

## Iteration #2 — Zero-Alloc CoW String IR, Anti-Inline Runtime & `ptr readonly` Array ABI (`94648a302`)
- **Track:** Phase 1 — Compile-Speed & LLVM Codegen Flywheel
- **What Was Done:** Added O(1) FNV-1a deterministic `@.sN` string literal interning (`selfhost_sym.blood` + `selfhost_emit.blood`), zero-alloc CoW `cap == 0` rodata `%Buf` literals, direct `str.push("lit")` -> `@sh_str_push_bytes` fast path, 3-way `PlaceRef.addr_kind` deleting 8,684 noop GEPs, `noinline` on heavy runtime helpers + cold-split `sh_vec_grow` + inline fast-path `sh_str_push_byte` + `nounwind` + `-mcpu=native` + `ptr readonly` ABI for immutable `[T; N]` array parameters, plus POSIX signal-exit decoding (`128 + sig`) in `sh_exec_sh`; added `ferro/tests/real_app_parity/c10_cow_str_and_array_abi.ferro` (`+124` compiler LOC, `+125` test LOC).
- **What Was Unlocked:** Every single metric set a new record: compiler binary halved (`747 -> 393 KB`, `-47.4%`, 120× smaller than Blood), self-build cut `-59.8%` (`4,625 -> 1,858 ms`), `llm-gateway` build `441 ms` (`102 KB`, 50× faster than Blood), `easyracer` build `539 ms` (`118 KB`, loopback `711 ms`), `helios_raytracer.ferro` boosted to `163.1 M rays/s` terminal (`165 ms`) and `159.6 M rays/s` HD (`3,353 ms` for 535M rays, `-33.1%` vs baseline) with bit-exact `nbody` (`7590811516298630182`) and Helios film seal (`4ce4f838e84510c1`), plus genuine SIGABRT test-failure propagation.
- **Performance Verdict:** ALL 11 METRICS NEW HIGH-WATER MARKS (0-byte `stage2.ll == stage3.ll`, `ratchet == 0`, `real-app-ratchet == 0`, `HEAD:blood` exact).
