---
description: "Repository scope, exclusions, and verification gates for Helms-AI/ferro."
mode: always
priority: 70
---

# Repo Scope: `Helms-AI/ferro` (Core Language & Self-Hosted Compiler)

- **Owns:** Pure-Ferro self-hosted compiler (`ferro/compiler/drive/`), stdlib, multi-target LLVM backend (`macos-arm64`, `linux-x86_64`, `linux-aarch64`, `windows-x86_64`, `wasm32`), `ferro/pkg/http`, `--plugger` binding hook, and parity/ratchet tests.
- **Excludes:** Zero application, UI, plugger-framework, desktop, capture, ACP, or harness-detection domain logic; `blood/` is strictly read-only (`HEAD:blood == upstream-blood^{tree}`).
- **Verification:** 3-stage 0-byte fixed point (`cmp -s stage2.ll stage3.ll`), `ferro ratchet --metric == 0`, `ferro real-app-ratchet --metric == 0`, and `node .rules/sync.mjs --check`.
