---
description: "Repository scope, exclusions, and verification gates for Helms-AI/ferro."
mode: always
priority: 70
---

# Repo Scope: `Helms-AI/ferro` (Core Language & Self-Hosted Compiler)

- **Owns:** Clean-room pure-Ferro sources directly at the repository root (`compiler/drive/`, `std/`, `pkg/`, `tests/`, `bench/`, `apps/`, `tools/`, `examples/`, `docs/`) — self-hosted compiler, standard library, multi-target LLVM backend (`macos-arm64`, `linux-x86_64`, `linux-aarch64`, `windows-x86_64`, `wasm32`), `pkg/http`, `pkg/tls`, `--plugger` binding hook, and parity/ratchet tests, with **0 `.blood` files** anywhere in the repository.
- **Excludes:** Zero application, UI, plugger-framework, desktop, capture, ACP, or harness-detection domain logic; the frozen Blood reference oracle lives strictly in sibling repository `Helms-AI/blood` (`../blood` or `FERRO_BLOOD_REPO`) and is never embedded in `Helms-AI/ferro` `main`.
- **Verification:** 3-stage 0-byte fixed point on `compiler/drive` (`cmp -s stage2.ll stage3.ll`), 0 `.blood` files anywhere in the repo, `ferro ratchet --metric == 0`, `ferro real-app-ratchet --metric == 0` (against sibling `../blood` / `FERRO_BLOOD_REPO`), and `node .rules/sync.mjs --check`.
