# Repository Trajectory — `helms-ai/ferro`

> **Human-owned North Star document.** Swarms may propose edits via [Idea Bank & Debates](Roadmap-Ideas) or GitHub Discussions.

## Ultimate Vision

Make **Ferro** the fastest, smallest, 100% pure-Ferro, zero-GC, AI-native self-hosted systems language and multi-target compiler — delivering sub-second incremental feedback, deterministic machine-readable diagnostics, zero-vtable generics, and audited production readiness across macOS, Linux, Windows, and WebAssembly.

## North Star Objectives (Prime Directives)

- **NS-1 — Self-Hosting Soundness & Zero-Regression Core:** Maintain an exact 0-byte 3-stage self-hosting fixed point (`stage2.ll == stage3.ll`), `ferro ratchet --metric == 0`, `0` `.blood` files, and `24/24` real-app parity while closing static ownership, borrow, and soundness gaps.
- **NS-2 — Production Multi-Target Toolchain & Package Ecosystem:** Ship first-class native compilation, linking, testing, and pure-Ferro `ferro-pkg` capability-gated dependency management across `macos-arm64`, `linux-x86_64`, `linux-aarch64`, `windows-x86_64`, and `wasm32` without cross-OS symbol bleed.
- **NS-3 — Performance, Size & AI-Native DX Budgets:** Preserve strict Mach-O/ELF binary-size (`compiler_kb`), compile-time, and RSS budgets alongside deterministic `schema_version: 1` `--json` diagnostics (`file:line:col`), LSP/editor tooling, and zero-vtable monomorphization.
- **NS-4 — Clean Ecosystem Boundaries (`@ferro/*@1`):** Keep `Helms-AI/ferro` strictly focused on core language, compiler, stdlib, runtime, and generic `--plugger` contracts so frameworks and apps (`ferro-plugger`, `ferro-ui`, `ferro-desktop`, etc.) compose cleanly from segregated repositories.

## Non-Goals & Guardrails (Explicitly Out of Scope)

- No application, UI, desktop, capture, ACP, or harness-detection domain code inside `Helms-AI/ferro`.
- No embedded `blood/` oracle tree or `.blood` source files in `main`.
- No C/Rust/Python/Shell runtime or compiler-pass sources outside explicitly isolated OS host wrappers under `templates/`.
- No dynamic vtables or untyped bags in public language/stdlib contracts.

## Target Horizons

- **Now (0–4 weeks):** Close static soundness/ownership gaps, harden `ferro-pkg` and cross-target native linking, and maintain 0-byte 3-stage fixed point and `24/24` real-app parity.
- **Next (1–3 months):** Expand multi-target production readiness (Windows, Linux, WASM), IDE/LSP diagnostics, and audited core libraries.
- **Later (3–12 months):** Unlock ecosystem-scale package tooling, advanced optimization budgets, and long-term language stability.

## Decision Triggers (When to Pivot or Resurface Deferred Bets)

- When foundational `horizon:now` milestones ship -> unlock `horizon:next` tooling and ecosystem bets.
- When user feedback repeats a deferred `maybe-later` theme twice -> promote it to `very-important`.

## Steering Notes for the Swarm

- **Brainstorming appetite:** `balanced` (`conservative` | `balanced` | `ambitious`)
- **Areas where bold brainstorming is welcome:** compiler performance, static verification, multi-target ergonomics, diagnostics, package tooling
- **Areas currently frozen:** breaking strict repository segregation (no app/UI/plugger domain code in `Helms-AI/ferro`)
