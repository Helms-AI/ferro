---
description: "Repository scope, exclusions, and verification gates for Helms-AI/ferro."
mode: always
priority: 70
---

# Repo Scope: `Helms-AI/ferro` (Core Language & Self-Hosted Compiler)

- **Owns:** Clean-room pure-Ferro sources directly at the repository root (`compiler/drive/`, `compiler/pkg/`, `std/`, `pkg/`, `tests/`, `bench/`, `apps/`, `tools/`, `examples/`, `docs/`) — self-hosted compiler, `ferro-pkg` helper, standard library, multi-target LLVM backend (`macos-arm64`, `linux-x86_64`, `linux-aarch64`, `windows-x86_64`, `android-arm64`, `wasm32`), core language/networking/crypto/data `pkg/*` packages (`pkg/http`, `pkg/grpc`, `pkg/tls`, `pkg/crypto`, `pkg/bsqlite`, `pkg/parquet`, `pkg/regex`, `pkg/xz`, etc.), `--plugger` binding hook, and parity/ratchet tests, with **0 `.blood` files** anywhere in the repository.
- **`ferro/pkg/*` boundary (`pkg/README.md`):** Keep minimal Blood-ratchet parity stubs (`pkg/ui`, `pkg/tui`, `pkg/terminal`, `pkg/pty` — 34–52 LOC pure geometry/cell-buffer/flag stubs) intact for the Blood differential ratchet, and never expand them into UI/TUI/terminal frameworks inside `Helms-AI/ferro` (full frameworks live strictly in segregated repos like `Helms-AI/ferro-ui`, `Helms-AI/ferro-theme`, `Helms-AI/ferro-charts`).
- **Lockfile plane separation:** Keep **`package.lock`** (`ferro-pkg`, BLAKE3 compile-time source dependency lockfile + `package.ferro`/`workspace.ferro` capability/grant plane) strictly separate from **`plugger.lock`** (`ferro-plugger`, SHA-256 `@ferro/*@1` SPI contract binding & capability policy consumed via `ferro build --plugger`).
- **Excludes:** Zero application, UI, plugger-framework, desktop, capture, ACP, or harness-detection domain logic; the frozen Blood reference oracle lives strictly in sibling repository `Helms-AI/blood` (`../blood` or `FERRO_BLOOD_REPO`) and is never embedded in `Helms-AI/ferro` `main`.
- **Verification:** 3-stage 0-byte fixed point on `compiler/drive` (`cmp -s stage2.ll stage3.ll`), 0 `.blood` files anywhere in the repo, `ferro ratchet --metric == 0`, `ferro real-app-ratchet --metric == 0` (against sibling `../blood` / `FERRO_BLOOD_REPO`), and `node .rules/sync.mjs --check`.
