> Dedicated to the **Blood team ([`anomalyco/blood`](https://github.com/anomalyco/blood))** for creating the original Blood programming language and compiler design that inspired Ferro.

# Helms-AI / ferro

**Ferro** is an AI-native, zero-GC, self-hosted systems programming language and multi-target compiler (`414 KB` binary, `202 KB` `ferro-pkg` helper, `~1.6 s` self-build, 0-byte 3-stage fixed point) written in 100% pure Ferro (`.ferro`).

## Quick Start

### Install from Release (`v0.6.0`)

Download the prebuilt archive (`ferro` + `ferro-pkg`) for your platform from [GitHub Releases](https://github.com/Helms-AI/ferro/releases/latest):

```sh
# macOS (Apple Silicon)
curl -fsSL https://github.com/Helms-AI/ferro/releases/download/v0.6.0/ferro-v0.6.0-macos-arm64.tar.gz | tar -xz
./ferro --version

# Linux (x86_64)
curl -fsSL https://github.com/Helms-AI/ferro/releases/download/v0.6.0/ferro-v0.6.0-linux-x86_64.tar.gz | tar -xz
./ferro --version

# Linux (ARM64)
curl -fsSL https://github.com/Helms-AI/ferro/releases/download/v0.6.0/ferro-v0.6.0-linux-aarch64.tar.gz | tar -xz
./ferro --version
```

### Build & Run a Program

```sh
ferro check --json path/to/app.ferro
ferro test path/to/app.ferro
ferro build path/to/app.ferro -o app && ./app

# Cross-compile (macOS ARM64, Linux x86_64/aarch64, Windows x86_64 COFF, freestanding WASM32)
ferro build --target linux-x86_64 path/to/app.ferro -o app_linux.o
ferro build --target linux-aarch64 path/to/app.ferro -o app_linux_arm64.o
ferro build --target windows-x86_64 path/to/app.ferro -o app_win64.obj
ferro build --target wasm32 path/to/app.ferro -o app.wasm

# Compile-time pluggable OS binding (see Helms-AI/ferro-plugger)
ferro build --plugger plugger.lock --target macos-arm64 examples/hello_shell/main.ferro -o hello_shell
```

### Manage Packages (`package.ferro` + `package.lock`)

```sh
ferro pkg fetch --offline --frozen
ferro check --offline --frozen path/to/app

# `ferro-pkg` is bundled in release tarballs alongside `ferro`; to rebuild it from source:
./target/release/ferro build compiler/pkg -o target/release/ferro-pkg
```

### Self-Host Bootstrap from Source

```sh
./target/release/ferro build compiler/drive -o /tmp/ferro-stage1
/tmp/ferro-stage1 build compiler/drive --emit-llvm /tmp/s2.ll -o /tmp/ferro-stage2
/tmp/ferro-stage2 build compiler/drive --emit-llvm /tmp/s3.ll -o target/release/ferro
cmp -s /tmp/s2.ll /tmp/s3.ll && echo "0-byte self-hosting fixed point"
```

## Highlights (`v0.6.0`)

- **100.0% Blood upstream functional parity (`38/38` across Waves 0–5):** Ownership/safety & `Ffi.archives` SHA-256 verification, `std` math/bits/SIMD/test/compress + IEEE-754 fixes, LLVM bulk init/`-Oz`/`--pkg`/WASM trap retire/`android-arm64`, hardened `bsqlite`/`parquet`/`grpc`/`regex`/`xz`, and crypto/TLS checks (no TLS connections yet)/Argon2id/OTel/MCP/SigV4/font/BibTeX/EPUB.
- **Zero-registry GitHub package system & compile-time capabilities:** Pure-Ferro `ferro-pkg` helper (`compiler/pkg/`, `202 KB`) supporting `package.ferro`, `workspace.ferro`, `package.lock` (`schema_version: 1`), dotted package names, BLAKE3 tree hashes, shell-free HTTPS-only POSIX Git transport, MVS/monorepo sibling resolution, closed 10-capability bitmask + `allow_ffi` + root `Grant` gating, and offline `--offline`/`--frozen` compiler verification.
- **Per-target native libraries:** A package names what it links with `ffi: Ffi { macos: Link { frameworks: ["AppKit"] }, linux: Link { libs: ["gtk-3"] } }`. Targets are `macos`, `linux`, `windows`, `android` and `common`. Every dependent needs `allow_ffi: true` on its `Dep`, or a root `Grant` for a fetched transitive package. Raw linker flags are refused.
- **Full zero-vtable monomorphized generics & O(1) compiler overhaul:** Generic structs, enums, traits, `impl` blocks, and methods with `where` clauses, turbofish, and unified `MonoEntry` table; intrusive FNV-1a lookup buckets, CoW LLVM type helpers, and `check_only` IR skip (`check_drive` `-72.3%` wall / `-92.7%` insns; `self_build` `-33.3%` wall / `-92.1%` insns).

- **100% `.ferro` root layout & monotonic enforcement:** Clean root layout (`compiler/`, `std/`, `pkg/`, `tests/`, `bench/`, `apps/`, `tools/`, `examples/`, `docs/`) with **0 `.blood` files** anywhere in the repository (`ferro ratchet --metric == 0`).
- **414 KB pure-Ferro compiler & native Linux self-hosting:** Auto-detects host target (`macos-arm64`, `linux-x86_64`, `linux-aarch64`), links native executables directly on macOS and Linux, and achieves a **0-byte 3-stage self-hosting fixed point** on both macOS ARM64 (`~1.6 s`) and Linux `x86_64`.
- **4-OS + WebAssembly backend:** `macos-arm64` (`kqueue`), `linux-x86_64`/`linux-aarch64` (`epoll`), `windows-x86_64` (zero-POSIX Win32 COFF), and freestanding `wasm32`.
- **Blood `v0.0.26`–`v0.0.28` chronological parity:** `pkg/tls` `Tls`/`Disabled` + `basicConstraints CA:TRUE` guard, `std/math` cancellation-free `sinh`/`tanh` + pure-Ferro `asinh`/`acosh`/`atanh` + `std.f64.from_bits`, `pkg/http` static dotfile denial + cross-origin redirect auth stripping, `std/mime` `.glb`/`.gltf`/`.ferro`, `std/cli` non-BrokenPipe stdout exit code, and `std/core` overflow-safe signed range helpers.
- **Static soundness, zero-vtable generics/traits & zero-C FFI:** Single-pass type, arity, exhaustiveness (`PatCover`), branch-sensitive use-after-move, `needs`/`fails` checks with `file:line:col` + RFC 8259 `--json` diagnostics (`schema_version: 1`), and compile-time `--plugger <plugger.lock>` provider binding (powering [Helms-AI/ferro-plugger](https://github.com/Helms-AI/ferro-plugger)).
- **Verified real-app parity (`24 / 24`):** Compiles and passes unmodified upstream `llm-gateway` (`1,024` concurrent SSE streams) and `easyracer` against sibling [`Helms-AI/blood`](https://github.com/Helms-AI/blood) (`../blood` or `FERRO_BLOOD_REPO`).

## Repository Layout

| Directory | Role |
|---|---|
| [`compiler/`](compiler/) | Pure-Ferro self-hosted compiler driver, frontend, static verifier & multi-target LLVM IR backend |
| [`std/`](std/) | Pure-Ferro standard library (`math`, `mime`, `cli`, `core`, `bytes`, `text`, `sys`, `sync`, `tasks`, …) |
| [`pkg/`](pkg/) | Pure-Ferro core packages (`http`, `sql`, …) |
| [`tests/`](tests/) | Compiler, runtime, cross-target & real-app parity suites (`tests/real_app_parity/`) |
| [`bench/`](bench/) | Conformance/performance kernels, receipts & evolution ledger |
| [`examples/`](examples/) | Showcase Ferro programs (`helios_raytracer.ferro`, `helios_showcase.ferro`, `helios_visualizer.ferro`) |
| [`docs/`](docs/) | Architecture & LOC budget documentation ([`docs/architecture.md`](docs/architecture.md)) |
| [`apps/`](apps/) & [`tools/`](tools/) | Pure-Ferro CLI utilities & developer tools |

See [CHANGELOG.md](CHANGELOG.md), [bench/swarm_perf_ledger.tsv](bench/swarm_perf_ledger.tsv), and [bench/swarm_evolution_log.md](bench/swarm_evolution_log.md) for the full release history and benchmark ledger.

## License

Ferro is published under the [MIT License](LICENSE). [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) credits the work it builds on.
