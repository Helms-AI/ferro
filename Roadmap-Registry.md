# Roadmap Registry

> Machine-parseable Single Source of Truth (SSOT) managed by **Northstar**.
> Visual diagrams and step cards in [Roadmap](Roadmap) are generated deterministically from this registry.
> Steps with `human_pin: true` are never downgraded or overwritten by autonomous swarm runs.

```yaml
schema_version: 1
repo: Helms-AI/ferro
last_run_at: "2026-12-31T20:16:00.660Z"
last_analyzed_sha: null
autonomy_mode: full-auto
north_stars:
  - id: NS-1
    title: "Self-Hosting Soundness & Zero-Regression Core"
    outcome: "Maintain an exact 0-byte 3-stage self-hosting fixed point (`stage2.ll == stage3.ll`), `ferro ratchet --metric == 0`, `0` `.blood` files, and `24/24` real-app parity while closing static ownership, borrow, and soundness gaps."
  - id: NS-2
    title: "Production Multi-Target Toolchain & Package Ecosystem"
    outcome: "Ship first-class native compilation, linking, testing, and pure-Ferro `ferro-pkg` capability-gated dependency management across `macos-arm64`, `linux-x86_64`, `linux-aarch64`, `windows-x86_64`, and `wasm32` without cross-OS symbol bleed."
  - id: NS-3
    title: "Performance, Size & AI-Native DX Budgets"
    outcome: "Preserve strict Mach-O/ELF binary-size (`compiler_kb`), compile-time, and RSS budgets alongside deterministic `schema_version: 1` `--json` diagnostics (`file:line:col`), LSP/editor tooling, and zero-vtable monomorphization."
steps: []
```
