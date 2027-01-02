# Blood → Ferro Upstream Parity Ratchet Plan (Waves 1–10 Verified — 100.0%)

> **Ratchet Score:** **100.0%** verified baseline floor (**38 / 38** in-scope items `parity_verified` or `ferro_superset`; **0** `partial`; **0** `missing`; **4** `explicitly_excluded`)
> **Machine-Readable Ledger:** [`.ratchet/blood-upstream-ratchet.json`](../../.ratchet/blood-upstream-ratchet.json) (`schemaVersion: "blood-upstream-ratchet@1"`)
> **Target:** **100.0%** monotonic functional parity across **Waves 1–10** without regressing Ferro's pure-Ferro, zero-vtable, binary-size (`440 KB` Linux x86_64 / `379 KB` macOS arm64), 0-byte 3-stage self-hosting, or security invariants.

---

## 1. Ratchet Scoreboard & Fork Cursor Table

All upstream mirrors are public GitHub forks under `Helms-AI/*`. Active Ferro integration targets GitFlow **`develop`** (`main` is releases only).

| Upstream (`anomalyco`) | Mirror (`Helms-AI`) | Branch | `mirror_sha` | `last_analyzed_sha` | `last_integrated_sha` | Target Ferro Repo (`develop`) | Target Path | License / Mode |
| :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- | :--- |
| `anomalyco/blood` | `Helms-AI/blood` | `dev` | `7f31da17b82a` | `7f31da17b82a` | `7f31da17b82a` | `Helms-AI/ferro` | `.` | MIT (1,871 delta commits; Waves 1–5 verified through Batch B) |
| `anomalyco/blood-web` | `Helms-AI/blood-web` | `dev` | `d911f71ef430` | `d911f71ef430` | `d911f71ef430` | `Helms-AI/ferro-web` | `pkg/framework.*` | MIT (Wave 6 PR #3 `0817dae0`, 23/23 tests) |
| `anomalyco/blood-p2p` | `Helms-AI/blood-p2p` | `dev` | `42208d502f35` | `42208d502f35` | `42208d502f35` | `Helms-AI/ferro-net` | `pkg/p2p*` | MIT (Wave 7 PR #1 `bae2a593`, 10/10 tests; hardened crypto) |
| `anomalyco/thorn` | `Helms-AI/thorn` | `dev` | `495057a4337e` | `495057a4337e` | `495057a4337e` | `Helms-AI/rivet` | `pkg/rivet*` | **`NONE` (clean-room spec-only; Wave 8 PR #1 `2b715fe6`, 6/6 tests)** |
| `anomalyco/blood-benchmarks` | `Helms-AI/blood-benchmarks` | `main` | `17d6787d6efe` | `17d6787d6efe` | `17d6787d6efe` | `Helms-AI/ferro-benchmarks` | `pkg/bench*` | MIT (Wave 10 PR #1 `f6138829`, 4/4 tests) |
| `anomalyco/casket` | `Helms-AI/casket` | `dev` | `5c27b97f9804` | `5c27b97f9804` | `5c27b97f9804` | `Helms-AI/ferro-sys` | `pkg/sandbox*` | **`NONE` (clean-room redesign; Wave 9 PR #1 `d0e749b2`, 4/4 tests)** |
| `anomalyco/bpack` | `Helms-AI/bpack` | `main` | `1b916d47e8be` | `1b916d47e8be` | `1b916d47e8be` | `Helms-AI/ferro-sys` | `pkg/oci*` | MIT (Wave 9 PR #1 `d0e749b2`, `caps: []`) |

**Non-tracked `anomalyco` classifications:**
- `ignored_app`: `switchblade`, `bloodshot`, `bleed`, `crypt`, `blood-watch`, `blood-discord-bot`
- `ignored_non_blood`: `opencode`, `rune`, `tear`, `isocast`, `darkline`, `hex`, `psychoscript`, `baku`, `browse`, `nightmail`, `spaceman`, `models.dev`, `wrath`, `radiant`, `thermite`, `witness`, `openmono`, `homebrew-tap`
- `pending_review`: `tree-sitter-blood`, `blood-textmate`, `awslc`, `thorn-packages` (opt-in later if needed)

---

## 2. Coalesced Differential Analysis (`6abc1571..7f31da17b82a`)

1,871 commits landed on `anomalyco/blood` (`dev`) between `Helms-AI/ferro`'s `upstream-blood` snapshot (`6abc15715459`) and `7f31da17b82a` — spanning `v0.0.26`–`v0.0.28` plus **701 post-`v0.0.28` commits**. Prior cherry-picks already shipped in `Helms-AI/ferro` PRs `#4`, `#5`, and `#6` (and PR `#9` / v0.4.2 back-merged via PR `#14`). Coalesced into 5 integration chunks (folding churn, fixups, and reverts):

1. **Chunk 1 — Language, Ownership, Capabilities & Package System (Wave 1):** `std.Box<T: ?Discard>` + `into_inner` (`#10984`), repeat-fill `T: Clone`, default service params (`#11050`), `BirOp.Fork` (`#10374`), sibling `std.Unsafe` (`#12323`), `std.ffi` ptr origin (`#12333`), `Grant.source`, and SHA-256 pinned `Ffi.archives` (`#12066`).
2. **Chunk 2 — `std/` Math, SIMD, Bit Intrinsics & Testing (Wave 2):** FMA-free polynomial `f64.{expm1,sinh,cosh,tanh}` (`#12237`), IEEE-754 binary32 `f32_{pow,erfc}` helpers (`#12298`, `#11757`), single-NaN float ord (`#12130`), scalar SIMD/bit intrinsics (`#13299`, `#13350`, `#13351`, `#13367`, `#13368`, `#13397`), `std.test.wait_until_steps` (`#13312`), RFC 8878 Zstd scratch-buffer API + `xxh64` (`#11634`, verified in Wave 2b).
3. **Chunk 3 — Compiler Perf, LLVM Codegen & Targets (Wave 3):** Bulk `Vec`/struct init (`#12030`, `#13328`), read-only string literal const handles (`#13333`), scalar SIMD shift masks (`#10408`), `-Oz` buffer helpers (`#13385`), scoped package test runs (`#13233`), memoized evidence DAGs (`#13339`), shrunk retained buffers (`#13276`, `#13307`, `#13400`), WASM post-trap retirement, Darwin-only ObjC unwind (`#12347`), `android-arm64` staticlib (`#13301`).
4. **Chunk 4 — Data, Storage, gRPC, Regex & Compression Packages (Wave 4):** `bsqlite` B-tree/OpenBytes/ChaCha20/FTS5 cursor + `sql` parser (`#11390`, `#12474`), `parquet` Thrift/sink streaming writer (`#11424`, `#12232`), `grpc` Huffman deflate/Zstd/gRPC-Web/StatusDetailsAll/HTTP2 helpers (`#4847`–`#4849`, `#11300`), `regex` NFA/PikeVM `max_ops` & `find_end` (`#13236`, `#13342`), `xz` slicing-by-8 + software 2-clmul64 GF(2) Montgomery CRC-64 & Delta/BCJ/LZMA2 (`#13246`, `#13248`).
5. **Chunk 5 — Crypto/TLS Contract, Cloud/MCP & New Packages (Wave 5):** Pure-Ferro AWS-LC policy/Argon2id/HKDF/BLAKE2b/ECDSA/CT barrier primitives (`#12067`, `#13352`). The TLS 1.3 state machine from this wave was not secure and now refuses to run, `otel` `User-Agent` & env sampling (`#12518`, `#13238`), `mcp` session/OAuth metadata (`#12316`, `#12324`), new `pkg/s3/sigv4` (`#13245`), `pkg/text/font` (`#3534`, `#11224`), `pkg/bibtex`, and Deflate-enabled `pkg/epub`.

---

## 3. Ferro Security, Performance, Scalability, Memory & License Gate ("Keep Ferro Ours")

| Gate Verdict | Items / Decisions | Rationale & Guardrail |
| :--- | :--- | :--- |
| **`FERRO_SUPERSET_KEEP`** | `ferro` 379 KB self-hosted fixed-point compiler, zero-vtable generics (`#8`), `ferro-web` `pkg/connectors.*` | Preserve Ferro's 121× smaller binary, zero vtables, O(1) compiler, and `ZeroizingBuffer` broker. |
| **`ADAPT_AND_HARDEN`** | `thorn` → `Helms-AI/rivet` (`license=NONE`) | **Clean-room spec-only:** zero copied upstream source. Require SHA-256 pinning, no symlink/traversal escape, and `@ferro/js-runtime@1` recipe sandboxing. |
| **`ADAPT_AND_HARDEN`** | `casket` → `Helms-AI/ferro-sys` (`license=NONE`) | **Clean-room + security redesign:** upstream warns it is *not* a security boundary for hostile programs. Implement fail-closed OS isolation (Linux namespaces / macOS Seatbelt), sanitized env, null stdin, no-replace rename. |
| **`ADAPT_AND_HARDEN`** | `blood-p2p` → `Helms-AI/ferro-net` | Ban silent `crypto.Unaudited` fallback (including on `wasm32`); require audited crypto, SSRF blocking, 3× TURN anti-amplification, HVR cookies, and 64-bit replay window. |
| **`ADAPT_AND_HARDEN`** | `pkg/crypto` & `pkg/tls` AWS-LC contract (`#12067`, `#13352`) | Keep AWS-LC behind an optional `Ffi.archives` trait adapter so core `ferro` stays `379 KB` with zero forced C link deps; preserve SAN-only, no IP SNI, `CA:TRUE` leaf reject, `32`-record idle & `864 B` `KeyUpdate` caps, PBKDF2 `<= INT_MAX`. |
| **`ADAPT_AND_HARDEN`** | `ferro-pkg` PR `#9` + `Grant.source`/`Ffi.archives` | Reconcile open PR `#9` (`feat/blood-pkg-system`, targeting `main`) into `develop` first; enforce `--frozen`/`--offline` fail-closed checks. |
| **`ADAPT_AND_HARDEN`** | `bsqlite`, `grpc`, `regex`, `bpack`, `text/font`, `epub`, `s3/sigv4`, `otel`/`mcp` | Bound decompression ratios, `64 KiB` gRPC status details, `max_ops` ReDoS budget, tar-slip prevention, constant-time SigV4, and log secret redaction. |
| **`REJECT_UNSAFE_OR_OUT_OF_SCOPE`** | `pkg/crypto/openssl`, `pkg/tls/openssl` | Removed upstream in Blood `v0.0.28`. |
| **`REJECT_UNSAFE_OR_OUT_OF_SCOPE`** | `pkg/ui` iOS/Android chrome, `View.editor` 2D, `pkg/motion` discrete wheel (`#12326`, `#13324`–`#13326`) | Strict repository segregation (`AGENTS.md`): UI belongs in `Helms-AI/ferro-ui`, not `Helms-AI/ferro`. |
| **`REJECT_UNSAFE_OR_OUT_OF_SCOPE`** | `crypto.Unaudited` in production | Fails Ferro security invariants. |
| **`REJECT_UNSAFE_OR_OUT_OF_SCOPE`** | `site/`, localized `README.*.md`, upstream `.github/` | Upstream noise; Ferro owns `ferro-website` and `ferro-workflows`. |

---

## 4. Waves 1–10 Roadmap to 100% Parity

Every wave targets **one** Ferro repository (session-per-repo handoff), runs on `feat/ratchet-wave-<N>-YYYY-MM-DD` branched from `develop`, executes disjoint parallel tracks inside canonical worktrees (`~/.worktrees/<repo>/<track>`), and locks in `parity_verified` only after an independent Verifier sign-off plus full repo gates (`node .rules/sync.mjs --check`, `ferro check --json .`, `ferro test .`, 0 `.blood` files, SemVer lockstep; plus `cmp -s stage2.ll stage3.ll`, `ferro ratchet --metric == 0`, `ferro real-app-ratchet --metric == 0`, and Mach-O `compiler_kb` check on `Helms-AI/ferro`).

| Wave | Target Repo (`develop`) | Focus | Disjoint Worker Tracks |
| :---: | :--- | :--- | :--- |
| **1** | `Helms-AI/ferro` | Core Ownership, Package System & Capabilities *(`parity_verified`)* | `track-a`: `Grant.source` + `Ffi.archives` SHA-256 & `--frozen`/`--offline`; `track-b`: `Box<T: ?Discard>` + `into_inner` + `T: Clone` repeat-fill; `track-c`: default service params + `BirOp.Fork` + `std.ffi` ptr origin |
| **2** | `Helms-AI/ferro` | `std/` Math, SIMD, Bit Intrinsics & Testing *(`parity_verified`)* | `track-a`: `std/math` FMA-free fast paths + single-NaN ord; `track-b`: `std/simd` + `std/bits` + scalar fallbacks; `track-c`: `std/test.wait_until` + RFC 8878 `zstd` scratch API + `xxh64` |
| **3** | `Helms-AI/ferro` | Compiler Perf, LLVM Codegen & Targets *(`parity_verified`)* | `track-a`: bulk init, const handles, scalar SIMD shifts, `-Oz` helpers; `track-b`: scoped `test`, memoized DAGs, ownership-aware buffer shrink; `track-c`: WASM trap retire, ObjC guard, `android-arm64` staticlib |
| **4** | `Helms-AI/ferro` | Data, Storage, gRPC, Regex & Compression *(`parity_verified`, Batch B)* | `track-a`: `bsqlite` B-tree/OpenBytes/FTS5 cursor/ChaCha20 + `sql`; `track-b`: `parquet` Thrift/sink writer; `track-c`: `grpc` Huffman/Zstd/Web/StatusDetailsAll/HTTP2; `track-d`: `regex` NFA `max_ops` + `xz` CLMUL CRC-64/Delta/BCJ/LZMA2 |
| **5** | `Helms-AI/ferro` | AWS-LC Contract, OTel/MCP/S3 & New Pkgs *(`parity_verified`, Batch B)* | `track-a`: `crypto` Argon2id/HKDF/BLAKE2b/CT + `tls` AWS-LC policy (its BIO state machine was not secure and now refuses to run); `track-b`: `otel`/`mcp`/`s3.sigv4`; `track-c`: `text.font` checksum/format-4, `bibtex`, Deflate `epub` |
| **6** | `Helms-AI/ferro-web` | Unified Web Framework (`pkg/framework.*`) *(`parity_verified`, PR #3)* | `track-a`: `framework.sync*`; `track-b`: SSG/SSR/streaming/islands/live/SPA; `track-c`: `auth`/`http`/`dev`/`build` wired to `connectors.oauth` |
| **7** | `Helms-AI/ferro-net` | P2P Transport (`pkg/p2p.*`, hardened) *(`parity_verified`, PR #1)* | `track-a`: `core`/`stun`/`ice`; `track-b`: `dtls`/`sctp` (audited crypto only); `track-c`: `relay`/`conn`/`pair`/`verify` |
| **8** | `Helms-AI/rivet` | Clean-Room Package Manager & Build System *(`parity_verified`, PR #1)* | `track-a`: `model`/`lock`/`store`; `track-b`: `recipe` (`@ferro/js-runtime@1`); `track-c`: `cli` `--json` |
| **9** | `Helms-AI/ferro-sys` | Hardened Build Sandbox & OCI Builder *(`parity_verified`, PR #1)* | `track-a`: `pkg/sandbox` fail-closed clean-room isolation; `track-b`: `pkg/oci` `caps: []` builder |
| **10** | `Helms-AI/ferro-benchmarks` | Benchmarks & 100% Conformance Lock *(`parity_verified`, PR #1)* | `track-a`: `bench.driver` (`bbench.v1`); `track-b`: `bench.suites` (41 zero-unsafe suites); `track-c`: `bench.conformance` |

---

## 5. Ready-to-Paste Boost / Swarm / Goal Briefs

### Wave 1 Launch Brief (`Helms-AI/ferro` → `develop`)

```text
/swarm /boost /goal Execute Wave 1 of .ratchet/blood-upstream-ratchet.json on Helms-AI/ferro (branch feat/ratchet-wave-1-YYYY-MM-DD off develop).
Scope (disjoint canonical worktrees under ~/.worktrees/ferro/):
- track-a (compiler/pkg/, compiler/drive/selfhost_caps.ferro): Reconcile open PR #9 (feat/blood-pkg-system) onto develop, then add Grant.source (.Ferro/.Git) and SHA-256 pinned Ffi.archives (#12066) with strict --frozen/--offline fail-closed enforcement.
- track-b (std/mem.ferro, compiler/own/): Add linear Box<T: ?Discard> + Box.into_inner (#10984) and repeat-fill T: Clone + interior-mutable copy rejection with adversarial must_fail tests.
- track-c (compiler/check/, compiler/drive/): Add default service-op params (#11050), BirOp.Fork lowering (#10374), stateful/cleanup fork-layer rejection, sibling std.Unsafe (#12323), and std.ffi raw-pointer origin enforcement (#12333).
Hard invariants: 0 .blood files, zero vtables, node .rules/sync.mjs --check, ferro check --json ., ferro test ., 3-stage 0-byte fixed point (cmp -s stage2.ll stage3.ll), ferro ratchet --metric == 0, ferro real-app-ratchet --metric == 0, Mach-O compiler_kb budget preserved, independent Verifier sign-off.
Update .ratchet/blood-upstream-ratchet.json & docs/parity/BLOOD_RATCHET_PLAN.md ONLY after all gates pass, and open PR targeting develop (never main).
```

### Compact Launch Briefs (Waves 2–10)
- **Wave 2 (`Helms-AI/ferro`):** `/swarm /boost /goal` Land `std/math` FMA-free fast paths + `std/simd` & `std/bits` intrinsics (with scalar fallbacks) + `std/test.wait_until` & `zstd` scratch API (checksum ON by default); verify 0-byte 3-stage fixed point and perf gains.
- **Wave 3 (`Helms-AI/ferro`):** `/swarm /boost /goal` Land LLVM bulk init/const handles/`-Oz` helpers, scoped `test` + memoized DAGs + RSS shrink, WASM post-trap retire, Darwin-only ObjC unwind, `android-arm64` staticlib; verify Mach-O size & 0 cross-OS symbol bleed.
- **Wave 4 (`Helms-AI/ferro`):** `/swarm /boost /goal` Land `bsqlite` OpenBytes/FTS5/ChaCha20, `parquet` writer, `grpc` deflate/zstd/Web/64 KiB status cap, `regex` `max_ops`/`find_end`, `xz` CLMUL/Delta/BCJ with bounds & fallback tests.
- **Wave 5 (`Helms-AI/ferro`):** `/swarm /boost /goal` Land optional AWS-LC/Argon2/ECDSA trait adapter (preserving `379 KB` core compiler), `otel`/`mcp`/`s3.sigv4`, `text.font`/`bibtex`/`epub` with strict adversarial input caps.
- **Wave 6 (`Helms-AI/ferro-web`):** `/swarm /boost /goal` Implement `pkg/framework.*` (sync, SSG/SSR/streaming/islands/live/SPA, auth/http/dev/build) wired to existing `pkg/connectors.oauth` `ZeroizingBuffer`; verify `ferro check/test` + `swift test`.
- **Wave 7 (`Helms-AI/ferro-net`):** `/swarm /boost /goal` Implement `pkg/p2p.*` (core/stun/ice/dtls/sctp/relay/conn/pair/verify) with SSRF/anti-amplification/HVR guards and **zero** silent `crypto.Unaudited` fallback.
- **Wave 8 (`Helms-AI/rivet`):** `/swarm /boost /goal` Clean-room spec-only `pkg/rivet.*` (model/lock/store/recipe via `@ferro/js-runtime@1`/cli `--json`), SHA-256 pinning, zero copied `thorn` code.
- **Wave 9 (`Helms-AI/ferro-sys`):** `/swarm /boost /goal` Clean-room fail-closed `pkg/sandbox/` (OS namespace/Seatbelt isolation) + MIT `pkg/oci/` (`caps: []`, digest-pinned, tar-slip safe).
- **Wave 10 (`Helms-AI/ferro-benchmarks`):** `/swarm /boost /goal` Implement `bbench.v1` driver, 41 zero-unsafe suites (Ferro vs Blood/Rust/C/C++/Go/Zig), and lock ecosystem parity at **100.0%**.
