# Helms-AI / ferro

**Ferro** is an AI-native, zero-GC, self-hosted systems programming language and multi-target compiler (`379 KB` binary, `1.44 s` self-build, 0-byte 3-stage fixed point) written in 100% pure Ferro.

## Quick Start

### Install from Release (`v0.2.0`)

Download the prebuilt binary for your platform from [GitHub Releases](https://github.com/Helms-AI/ferro/releases/latest):

```sh
# macOS (Apple Silicon)
curl -fsSL https://github.com/Helms-AI/ferro/releases/download/v0.2.0/ferro-v0.2.0-macos-arm64.tar.gz | tar -xz
./ferro --version

# Linux (ARM64)
curl -fsSL https://github.com/Helms-AI/ferro/releases/download/v0.2.0/ferro-v0.2.0-linux-aarch64.tar.gz | tar -xz
./ferro --version
```

### Build & Run a Program

```sh
ferro check --json path/to/app.ferro
ferro test path/to/app.ferro
ferro build path/to/app.ferro -o app && ./app

# Cross-compile (macOS ARM64, Linux x86_64/aarch64, Windows x86_64 COFF, freestanding WASM32)
ferro build --target linux-x86_64 path/to/app.ferro -o app_linux.o
ferro build --target windows-x86_64 path/to/app.ferro -o app_win64.obj
ferro build --target wasm32 path/to/app.ferro -o app.wasm

# Compile-time pluggable OS binding (see Helms-AI/ferro-plugger)
ferro build --plugger plugger.lock --target macos-arm64 examples/hello_shell/main.ferro -o hello_shell
```

### Self-Host Bootstrap from Source

```sh
./ferro/target/release/ferro build ferro/compiler/drive -o /tmp/ferro-stage1
/tmp/ferro-stage1 build ferro/compiler/drive --emit-llvm /tmp/s2.ll -o /tmp/ferro-stage2
/tmp/ferro-stage2 build ferro/compiler/drive --emit-llvm /tmp/s3.ll -o ferro/target/release/ferro
cmp -s /tmp/s2.ll /tmp/s3.ll && echo "0-byte self-hosting fixed point"
```

## Highlights (`v0.2.0`)

- **379 KB pure-Ferro compiler** (`121×` smaller than Blood `0.0.25`'s `46 MB` binary), `1.44 s` cold self-build, exact 0-byte 3-stage fixed point.
- **4-OS + WebAssembly backend:** `macos-arm64` (`kqueue`), `linux-x86_64`/`linux-aarch64` (`epoll`), `windows-x86_64` (zero-POSIX Win32 COFF), and freestanding `wasm32`.
- **Static soundness & AI-native tooling:** Single-pass type, arity, exhaustiveness (`PatCover`), branch-sensitive use-after-move, and `needs`/`fails` capability checks with `file:line:col` + RFC 8259 `--json` diagnostics (`schema_version: 1`).
- **Zero-vtable generics & traits + zero-C FFI:** Monomorphized generic functions, `trait`/`impl` static dispatch, `extern fn`/`@link_name`/`Ptr`, and compile-time `--plugger <plugger.lock>` provider binding (powering [Helms-AI/ferro-plugger](https://github.com/Helms-AI/ferro-plugger)).
- **Verified real-app parity (`24 / 24`):** Compiles and runs unmodified `blood/examples/llm-gateway` (`1,024` concurrent SSE streams, `430–526 ms` build, `102 KB` binary) and `blood/examples/easyracer` (`539–632 ms` build, `118 KB` binary).

## Repository Layout

| Directory | Role | Policy |
|---|---|---|
| [`ferro/`](ferro/) | **Pure-Ferro compiler, runtime, stdlib, `pkg/http`, tests, benchmarks & examples** (`0` `.rs`/`.c`/`.h`/`.ll`/`.sh`/`.py` files; `ferro ratchet --metric == 0`) | Active clean-room development |
| [`blood/`](blood/) | **Frozen reference & benchmark oracle** (`v0.0.25` snapshot `6abc157`, also preserved on `upstream-blood`) | **Read-only — never modified** |

See [CHANGELOG.md](CHANGELOG.md), [ferro/bench/swarm_perf_ledger.tsv](ferro/bench/swarm_perf_ledger.tsv), and [ferro/bench/swarm_evolution_log.md](ferro/bench/swarm_evolution_log.md) for the full release history and benchmark ledger.
