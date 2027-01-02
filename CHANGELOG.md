# Changelog

All notable changes to **Ferro** (`Helms-AI/ferro`) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

---

## [Unreleased]

### Added

- `wipe()` on `Bytes`, `Vec<T>` and fixed arrays writes zeros over all the memory. The compiler never removes it. `Bytes.wiped_on_free(n)` and `Vec.wiped_on_free<T>(n)` make a list that is wiped before its memory is freed.

### Changed

- `Vec.with_capacity` and `clone()` no longer divide, so programs that handle secrets can forbid divisions.
- A list, `str` or `Bytes` that never leaves the function that made it is now freed at the end of its block. Before, its memory stayed until the program ended. A value that is returned, stored, sent, captured or passed as `mut` still stays. The old memory of such a list is also freed when the list grows.

### Fixed

- `v[i] = x` lost the new value if `x` made the list grow, and could write into freed memory if `x` emptied the list. Ferro now finds the item after `x` has run. The index still runs first and keeps its number. This also fixes `v[i].field = x`, `v[i] += x`, `v[i].push(x)`, `std.mem.replace(mut v[i], x)` and a `mut v[i]` argument before an argument that changes the list.

## [0.6.0] - 2027-01-02

### Added

- Ferro now has a license: MIT. `THIRD_PARTY_NOTICES.md` credits Blood, the language that Ferro began from. Both files are in the release downloads.
- A package can name the system libraries and macOS frameworks it links, per target, with `ffi: Ffi { macos: Link { … } }` in `package.ferro`. `ferro build` passes them to the linker. A dependency that links native code needs `allow_ffi: true` (#34).
- `std.crypto.hmac_sha256(key, message)`: standard HMAC-SHA256. `pkg/jwt`, `pkg/crypto` and `pkg/s3` now share it.
- `std.hash.blake3_keyed(key, data)` and `std.hash.blake3_derive_key(context, material)`: the two other standard BLAKE3 modes.

### Changed

- **Breaking:** `std.hash.blake3` now returns real BLAKE3, so every digest from it changes. Recompute any digest that you saved. The package hashes in `package.lock` were always real BLAKE3 and stay the same.
- **Breaking:** `std.crypto.sha256_into` now returns real SHA-256, so its output changes too. The output must be a `[u8; 32]`.
- **Breaking:** `derive_key` in `pkg/crypto` is now the standard BLAKE3 derive-key mode, so the keys it returns change.
- **Breaking:** a fetched package can no longer load a path outside its own folder, or a bundled package that `package.lock` does not list.
- **Breaking:** an unknown type name is now an error. Before, the compiler read it as `u64`, so a misspelled type could give wrong values without an error.
- **Breaking:** the elements of a container must have the declared type. A `Vec<u64>` given where a `Vec<Point>` is expected, or a value of another type in `push` or `send`, is now an error. Before, the program read memory with the wrong size.
- **Breaking:** `Vec.with_capacity(n)` is an error when nothing says what the elements are. Write `Vec.with_capacity<T>(n)`.
- **Breaking:** the compiler does not know the inner type of `rows[0]` when `rows` is a `Vec<Vec<T>>`, so `rows[0].clone()`, `rows[0].push(x)` and `rows[0][1]` are now errors. Before, they could read or write outside the row. Write `let row: Vec<T> = rows[0]` first.
- **Breaking:** a `catch` that has no arm for an error is a compile error when nothing else can take that error. Add the arm, or a last arm `_`. In a `try` block, or in a function whose `fails` list names the error, the error now goes on. Before, the program went on with the value zero.
- **Breaking:** a call that can fail must be handled with `?`, `catch`, `??` or `try`. This includes built-in calls such as `std.sys.Fs.read_text`. Before, a plain call gave zero and lost the error. Write `let _ = try f()` to ignore an error on purpose. `pop` and `find` still work without this.
- **Breaking:** a built-in method is an error on a type it does not fit, with an argument of the wrong type, or with the wrong number of arguments. `b.push("hello")` on `Bytes` is one example: use `push_str`. Before, these built a broken program or stopped in `clang`.
- **Breaking:** the value of a constant must have the declared type, and a constant can be declared only once in a namespace.
- **Breaking:** a task in `fork` or `for_n_unordered` must handle its own errors. Before, `join_ok()` gave zero for a task that failed.
- **Breaking:** an error can only leave a function whose `fails` list names it.
- **Breaking:** unsupported fields in `Ffi` are now errors. Earlier versions ignored them. `libs`, `link`, `headers` and `flags` directly in `Ffi` are errors too: put libraries in a `Link` for their target (#34).
- Builds, tests and releases use the shared Ferro pipeline. Download names stay the same.
- The Linux downloads are static programs, so they run on any Linux distribution. `ferro build` still needs `clang` to link programs.
- Pull requests also run the package manager, package link and release parity suites.
- `ferro --version` and `ferro-pkg --version` show the full version of a preview.

### Removed

- **Breaking:** `stream_xor` in `pkg/crypto`. It was not a standard cipher and did not protect data. Encrypt again anything that you encrypted with it, using a standard authenticated cipher.

### Security

- `pkg/http` could read outside its memory when a server sent a very large chunk size, so a server could crash a client or make it return other data from its memory. The client and `parse_reply` now refuse such a reply. They also refuse a `Content-Length` that is not a number of at most 18 digits. Before, they read it as 0, as no length or as a smaller number. This affects every release up to 0.5.2.
- `pkg/jwt` used only the first 64 bytes of a secret, so it accepted a token signed with a different secret that starts the same. It now uses the whole secret, as the standard says. Tokens signed with a secret longer than 64 bytes must be issued again. This affects every release up to 0.5.2.
- `std.hash.blake3` was not BLAKE3. It was a simple mix that could be run backwards, so its digests gave no protection against tampering or guessing. `std.crypto.sha256_into`, and `derive_key` and `stream_xor` in `pkg/crypto`, used the same mix. This affects every release up to 0.5.2.
- Ferro has no TLS yet, and now says so. The `tls_bio_*` functions in `pkg/tls` looked like TLS 1.3, but anyone who recorded the traffic could read it. They now refuse to run.
- `pkg/secp256k1`, `pkg/bls` and `pkg/kzg` now say in their source that they are teaching models and protect nothing. They use numbers of 64 bits or fewer, and have no keys, signatures or commitments. Do not use them for security.
- `pkg/http`, `pkg/crypto`, `pkg/regex`, `pkg/jwt`, `pkg/html`, `pkg/mcp`, `pkg/xz`, `pkg/sql`, `pkg/time`, `pkg/pool`, `pkg/kv` and `pkg/bsqlite` now say at the top what they do not do, and what to do instead. `pkg/README.md` no longer calls packages complete that are not. Only the text changed.
- `pkg/http` sent `https://` requests as plain text. The client, the reactor and the server's proxy now refuse them before they connect.
- `let v: Vec<T> = Vec.with_capacity(n)` reserved 8 bytes for each element, whatever the size of `T`, so a program with larger elements wrote past the end of its memory. It now reserves the size of `T`. `Vec.with_capacity<T>(n)` was always right. This affects every release up to 0.5.2.
- A package nested inside a fetched package, or fetched by a `--plugger` provider, could use native code and `caps` that the app had not approved. It now gets at most what `package.lock` approves. This affects 0.4.0 to 0.5.2.

### Fixed

- An error is no longer lost when deferred code runs on the way out. Before, a deferred call that used or cleared the error state made the function look as if it had succeeded, with a value of zero. This affects every release up to 0.5.2.
- `defer f()` without braces defers only that statement. Before, it also took in the lines after it, up to the next `;` or the end of the block, so they ran late and the function could return zero.
- `break`, `continue`, and `?` inside a `try` block now run the deferred code of the blocks they leave. Before, they skipped it.
- Deferred code now uses the variables that it could see where it was written, not later ones with the same name. Code deferred inside deferred code now runs.
- A program with `defer` now builds for `wasm32`.
- Deferred code that leaves by itself, with `?`, `fail`, `return`, or a `break` or `continue` of a loop around it, is now an error. Before, the compiler stopped with an internal error or the program ignored it.
- An enum now has room for everything its variants hold. Before, a variant with an `Option`, a `Result`, a tuple, an array or a type declared later in the program could get too little room, so the program read wrong values or wrote over other memory. This affects every release up to 0.5.2.
- **Breaking:** an error, a `fork` result or a `race_ok` result of more than 128 bytes is now refused, with its size in the message. Before, the program wrote past the memory it had for it. Put large data in a `Vec`.
- A type that contains itself, and `race_ok` arms that give different types, are now errors. Before, the program used the wrong memory.
- `catch` no longer takes an error of an enum with more than 32 variants for an error of another enum.
- `catch { E.R { .. } => .. }` now finds the variant `R` of `E` when a struct is also called `R`.
- The rules for moved values, `Box` and views of a local array now hold for every local of a function. Before, the compiler did not check a function's locals after the first 64, so a large function could use freed memory.
- In a struct with more than 64 fields, a field after the 64th keeps the value it is given. Before, its default replaced that value.
- A constant can have any type, such as `const NAME: str = "abc"`, a list or a struct. Before, only numbers and `bool` worked.
- The documentation no longer says that values are freed when their owner ends, or that `provide { Arena }` frees memory. Limits explains what happens today.
- Two owners of one list, `str` or `Bytes` can now both add to it. Before, `let b = a` followed by `a.push(1)` and `b.push(2)` could give both of them the 2.
- A list, `str` or `Bytes` that grows no longer frees memory that another name, a struct, a list or a view still uses. Before, those read freed memory and could give wrong data. Growing now copies to a new block, so a list that grows to a very large size can use up to about twice as much memory. Use `Vec.with_capacity<T>(n)` when you know the size.
- `clear()` and `shrink_to_fit()` no longer free memory that a function kept. Before, a function could take a list, `str` or `Bytes` as `mut` and store or return it, and a later `clear()` or `shrink_to_fit()` in the caller could free it or change its first item.
- `match (try f())` without a declared type now gives the error with its own type, when all errors of the call have one type. Before, `e` was a bare number, and keeping it in an `Option` gave another error than the one that happened.
- A negative number in text now has its minus sign. Before, `"${x}"` with `x` = -5 gave 18446744073709551611. `push_u64` with a signed number is correct too.
- `std.num.parse_u64` now fails for a number above 18446744073709551615. Before, 18446744073709551616 gave 0. `parse_i64` and `parse_f64_simple` in `std/parse.ferro` now fail outside their range too.
- In a function with a `fails` list, `race_ok` or `with_timeout` without `?` now hands its error to the caller. Before, the function went on with zero.
- In a `try` block, an error from `race_ok` or `with_timeout` now goes to the `catch` or `??` directly after it. Before, it went to the `catch` of the block.
- `std.hash.sha256` on macOS is now correct for input of 4 GiB and more. It counted the length in 32 bits, so it hashed only part of the input. Recompute any saved digest of such input.
- When a program used two `Result` or tuple types that differ only in the elements of a container, such as `Result<Vec<u8>, E>` and `Result<Vec<Point>, E>`, it read the second with the element type of the first. Each now keeps its own.
- `let v: Vec<u8> = [1, 2, 3]` now makes bytes. Before, it made 64-bit numbers and read them as bytes.
- `std.sync.Channel.into_vec(ch)` and `std.slice.new(n, x)` now use the element type of the channel and of the declared slice.
- `view_of()` on a fixed array now gives a view of that array, and `len()` and `is_empty()` work on it. Before, they read the elements as an address and a length, so a program crashed or read other memory. `push`, `pop`, `clear` and `byte` on a fixed array are now errors. This affects every release up to 0.5.2.
- A function cannot return a view of its own fixed array, because the array ends with the function. Give an array a name before you take a view of it.
- Reading or writing an element no longer claims an alignment of 8 bytes for smaller types. On x86-64 the program could read up to 3 bytes past the end of a buffer. This affects every release up to 0.5.2.
- `provide` now runs the layer that it names. When a service had two or more layers, every call ran the last one declared, so a test could run the real layer instead of its mock. This affects every release up to 0.5.2.
- A layer can need its own service, and gets the layer provided outside it. Callers no longer have to declare what a layer needs.
- These are now errors: a layer name that two namespaces share and the code does not tell apart, a layer for a service name that is declared twice, and an operation that the provided layer does not define. Before, the program could run the wrong code.
- A program that declares more than 16 layer values is now refused. Before, it could write outside the table that holds them.
- A program can now declare its own type with the name of a library type, such as `Token`, `Channel` or `Task`. Before, the compiler could use the built-in type instead and return wrong values without an error. Write `std.` and the full name for the library type.
- Declaring a type with the name of a language type, such as `u64`, `Vec` or `Option`, is now an error.
- An unprefixed `Ordering`, `Atomic`, `Shared`, `Channel`, `Task`, `CancelToken` or `Box` is now an error when only another namespace declares that name. Write the namespace, or `std.` for the library type.
- `Option.Some(x)`, `Option.None`, `Result.Ok(x)` and `Result.Err(e)` now work as values, and an unknown variant is an error. Before, they crashed the compiler.
- `caps` and `allow_ffi` on a direct `Dep` now also cover the same package, from the same source, when another dependency needs it. `ferro pkg lock` no longer suggests a `Grant` that it then refuses (#33).
- `ferro build --target android-arm64 --emit staticlib` on macOS now puts the object file in the library. It reported success but wrote an empty library.

---

## [0.5.2] — 2026-12-31

### Fixed

- **Cold cache fetch under `--frozen` (`#28`):**
  - Restored `offline: offline` and `read_only: dry_run || (offline && frozen)` in `compiler/pkg/main.ferro` so `ferro pkg fetch --frozen` downloads locked Git revisions into cold CI caches while `--offline --frozen` continues to fail closed (`Helms-AI/ferro-ui`, `Helms-AI/ferro-designer`).
- **Legacy `workspace.ferro` compatibility (`#28`):**
  - Updated `compiler/drive/selfhost_lex.ferro` to accept `members = [...]` alongside `members: [...]`, strip `//` comments when scanning bare quoted member lists (e.g. `Helms-AI/ferro-plugger`), and load explicit non-glob member directories without requiring `package.ferro` (`ferro-charts`, `ferro-tui`, `ferro-js`, `ferro-plugger`, `ferro-memories`).
  - Added regression test `c22_08_frozen_cold_fetch_and_legacy_workspaces` in `tests/real_app_parity/c22_pkg_system.ferro`.
  - Bumped version strings across `VERSION`, compiler/`ferro-pkg` banners, `ferro_version()`, `pkg/otel`, plugin manifests, `README.md`, and parity tests (`c20`, `c22`) to `0.5.2`.

---

## [0.5.1] — 2026-12-31

### Fixed

- **Workspace `seen_dirs` relative/absolute deduplication (`#25`):**
  - Canonicalized all 4 `seen_dirs` sites in `compiler/drive/selfhost_lex.ferro` with `norm_path_simple(abs_path_from_cwd(...))` so running `ferro test .` or `ferro check .` at a multi-member `workspace.ferro` root no longer double-loads sibling dependencies (fixing duplicate `ferro_user_main` definitions on `Helms-AI/ferro-web`).
  - Added regression test `c22_07_workspace_relative_dot_dedups_seen_dirs` in `tests/real_app_parity/c22_pkg_system.ferro`.
  - Bumped version strings across `VERSION`, compiler/`ferro-pkg` banners, `ferro_version()`, `pkg/otel`, plugin manifests, `README.md`, and parity tests (`c20`, `c22`) to `0.5.1`.

---

## [0.5.0] — 2026-12-31

### Added

- **100.0% Blood Upstream Functional Parity (Waves 0–5, `38/38` items verified):**
  - **Ownership, safety & archive integrity (Wave 1):** Ownership helpers, `fork`/`std.Unsafe` guards, and fail-closed `Ffi.archives` SHA-256 verification under offline/frozen/read-only package modes.
  - **Standard library & IEEE-754 correctness (Wave 2):** `std` math, bits, SIMD, test, and compression parity plus IEEE-754 compiler fixes.
  - **Codegen & cross-target backend (Wave 3):** LLVM bulk initialization, `-Oz` size helpers, scoped `--pkg` test filtering, WebAssembly trap retirement, and `android-arm64` target support.
  - **Hardened data & protocol codecs (Wave 4):** `bsqlite` (with cell-count underflow hardening), `parquet` (with `LIST<BOOL>` allocation bounds), `grpc` (with bounded inflate and `gzip` alias), `regex`, and `xz`.
  - **Crypto, cloud, observability & formats (Wave 5):** TLS/crypto guards, RFC 9106 Argon2id (`idx & 127` fix), X25519/Ed25519, OTel (`ferro-otel/0.5.0`), MCP, SigV4 (bounded headers), font checksum hardening, BibTeX, and EPUB.

### Changed

- **Automated GitFlow back-merge (`ferro-workflows@v1.4.0`):** Updated `.github/workflows/ferro.yml` reusable workflow refs to `@v1.4.0` and added the `backmerge` job (`ferro-backmerge-develop.yml@v1.4.0`) to automatically merge `main` back into `develop` after successful release builds.
- Bumped version strings across `VERSION`, compiler/`ferro-pkg` banners, `ferro_version()`, `pkg/otel`, plugin manifests, `README.md`, and parity tests (`c20`, `c22`) to `0.5.0`.

---

## [0.4.2] — 2026-12-31

### Added

- **Workspace-only monorepo root support (`workspace.ferro` without root `package.ferro`):**
  - Added `synthesize_workspace_root_pkg` in `compiler/pkg/resolve.ferro` to read all workspace member manifests, skip internal workspace member names, merge external dependencies (promoting `test_deps` to `deps` when needed and failing closed on conflicting sources), union member `caps`, and union `workspace.ferro` and member `grants` while keeping `load_root_grants` semantics unchanged for root-package repositories.
  - Enabled `ferro pkg lock`, `ferro pkg fetch` (including `--offline` and `--frozen`), `ferro pkg update`, and `ferro pkg why` from workspace-only roots against the single canonical `<ws_root>/package.lock`; kept `ferro pkg add` and `ferro pkg remove` failing closed when no root `package.ferro` exists.
  - Updated `compiler/drive/selfhost_lex.ferro` to expand `members: [...]` globs (`*`/`**`) with a shared `seen_dirs` set when loading workspace-only roots, propagate `pkg_err`, and resolve relative member paths (e.g. `ferro build pkg/app`) against `cwd` so locked external dependencies load cleanly during `check`, `test`, and `build`.
  - Added `pkg_workspace_root_synthesis` in `compiler/pkg/pkg_tests.ferro` and `c22_06_workspace_only_root_lock_fetch_and_check` in `tests/real_app_parity/c22_pkg_system.ferro`.
  - Bumped version strings across `VERSION`, compiler/`ferro-pkg` banners, `ferro_version()`, plugin manifests, `README.md`, and parity tests (`c20`, `c22`) to `0.4.2`.

---

## [0.4.1] — 2026-12-31

### Changed

- **Bundled `ferro-pkg` in release archives (`ferro-workflows@v1.3.1`):**
  - Bumped `.github/workflows/ferro.yml` reusable workflow refs (`uses:` and `workflows-ref:`) from `v1.1.0` to `v1.3.1`, building and bundling the `ferro-pkg` helper binary alongside `ferro` in every platform release archive (`macos-arm64`, `linux-x86_64`, `linux-aarch64`).
  - Updated version strings across `VERSION`, compiler/helper banners, `ferro_version()`, plugin manifests, `README.md`, and parity tests (`c20`, `c22`) to `0.4.1`.

---

## [0.4.0] — 2026-12-31

### Added

- **Zero-Registry GitHub Package System & Compile-Time Capabilities (`#9`):**
  - Added dedicated pure-Ferro `ferro-pkg` helper binary (`compiler/pkg/`, `4,807 LOC`, `202 KB`) dispatched by `ferro pkg`, with CLI verbs `add`, `remove`, `update`, `lock`, `fetch`, `why`, and `info` (`--offline`, `--frozen`, `--dry-run`).
  - Added `package.ferro`, `workspace.ferro`, and `package.lock` (`schema_version: 1`) parsers/renderers supporting dotted package names (`web.connectors.oauth`), `.Git { url, tag | branch | rev, path? }`, `.Path { path }`, `.Ferro`, `*`/`**` globs, SemVer 2.0, reserved-name and Windows device-name checks, and `manifest_upsert_dep` / `manifest_remove_dep` / `grants_prune_for_dep`.
  - Added spec-compliant pure-Ferro BLAKE3 (`compiler/pkg/blake3.ferro`, `ferro.pkg.tree.v1`) and shell-free POSIX Git transport (`compiler/pkg/sys_git.ferro`) using direct `flock`/`lstat`/`fstat`/`mkdtemp`/`fork`/`execve`/`waitpid`, HTTPS-only enforcement (unless `FERRO_PKG_ALLOW_LOCAL=1`), zero hooks (`core.hooksPath=/dev/null`), zero submodules (`160000`), zero symlinks, bare blobless mirrors under `~/.cache/ferro/v1/pkgs` (`FERRO_PKG_CACHE`), read-only cache support, and immutable `.git-*` / `.ws-*` / `.ws-none-*` receipts.
  - Added BFS + MVS dependency resolver with monorepo sibling resolution (`compiler/pkg/resolve.ferro`), closed 10-capability bitmask (`Fs`, `Net`, `Process`, `Env`, `Stdio`, `Tty`, `Clock`, `Random`, `Db`, `Scheduler`), `allow_ffi`, and root `Grant { via, source, caps }` gating (exit 3 with copy-pasteable hints; fetched `grants` ignored and external `test_deps` skipped).
  - Integrated offline lockfile and capability verification in `compiler/drive/` (`selfhost_caps.ferro`, `--offline`/`--frozen` on `check` and `build`, `check_call_cap`, `check_extern_caps`, multi-segment dotted namespace dispatch), verified by `compiler/pkg/pkg_tests.ferro` and `tests/real_app_parity/c22_pkg_system.ferro`.
- **Full Zero-Vtable Monomorphized Generics (`#8`):**
  - Expanded type-ID stride to `65,536` (`TY_STRUCT_BASE=65536` .. `TY_FN_BASE=458752`), added `where` clauses and bounds on `fn`, `struct`, `enum`, `trait`, and `impl`, and introduced unified `MonoEntry` table (`MK_FN`, `MK_STRUCT`, `MK_ENUM`, `MK_IMPL`, 4,096 cap) with recursion depth guard.
  - Added lazy monomorphization for generic structs, enums, traits, `impl` blocks, and generic methods (including turbofish and inferred struct literals, `let Either.Left(lv) = ... else`, default method substitution, and extended `unify_type_pattern`), verified by `tests/real_app_parity/c21_full_generics.ferro`.

### Changed & Optimized

- **O(1) Compiler Overhaul (`#8`):**
  - Added intrusive FNV-1a lookup buckets (`struct_buckets`, `enum_buckets`, `fn_buckets`, `method_buckets`, `const_buckets`, `mono_buckets`), zero-alloc CoW LLVM type helpers with lazy caches, `check_only` IR/string-intern skip, pre-sized `Vec<LexTok>`, zero-copy `c.defs_ir` path when no generic structs are present, fast-path `@sh_str_push_u64`, and `@noinline` IR emission helpers (`-1,432 B` `__text`).
  - Reduced `check_drive` wall time by `72.3%`, instructions by `92.7%`, and peak RSS by `53.9%`; reduced `self_build` wall time by `33.3%`, instructions by `92.1%`, and peak RSS by `39.3%` (with 0-byte binary output diff on `llm-gateway`, `easyracer`, and `helios`).
- **Compiler binary size:** `414 KB` (`424,280 B`) macOS ARM64 `ferro` (+33 KB for package/caps support); `202 KB` (`206,504 B`) dedicated `ferro-pkg` helper.
- **Note on release archives:** Automated 3-arch release tarballs currently ship `ferro`; build `ferro-pkg` from source via `ferro build compiler/pkg -o target/release/ferro-pkg` until `Helms-AI/ferro-workflows` bundles it.

---

## [0.3.0] — 2026-12-30

Dedicated to the **Blood team (`anomalyco/blood`)** for creating the original Blood programming language and compiler design that inspired Ferro.

### Added

- **100% `.ferro` Root Layout & Monotonic `.blood`-Free Ratchet:**
  - Promoted all pure-Ferro directories (`compiler/`, `std/`, `pkg/`, `tests/`, `bench/`, `apps/`, `tools/`, `examples/`, `docs/`) directly to the repository root and migrated all 307 `.blood` files to `.ferro` (**0 `.blood` files** anywhere in `Helms-AI/ferro`).
  - Removed the embedded `blood/` directory from `main` (preserved in sibling `Helms-AI/blood` via `../blood` / `FERRO_BLOOD_REPO` and on `origin/upstream-blood`).
  - Enforced `count_blood_ext_in_dir` inside `ferro ratchet` (`total_debt` fails if any `.blood` file enters the repo), updated `ferro new` to scaffold `package.ferro` + `src/main.ferro`, and added `tests/real_app_parity/c20_dot_ferro_ratchet_and_v030.ferro`.
- **Native Linux Host-Target Auto-Detection & Self-Hosting (`#3`):**
  - Added zero-syscall `detect_host_target()` (`macos-arm64`, `linux-x86_64`, `linux-aarch64`) across `check`, `build`, `run`, `test`, and `fmt`.
  - Enabled native Linux executable linking (`-lpthread -lm`, zero `-mcpu=native` warning) and cross-compile `.o` emission with explicit `aarch64-apple-darwin` fallback triple, achieving a **0-byte 3-stage self-hosting fixed point** natively on Linux `x86_64` (`c16_linux_native_host_target.ferro`).
- **Blood `v0.0.26` Parity (`#4`):**
  - `pkg/tls`: added `Overflow`, `Malformed`, `Tls`, and RFC 5280 `issuer_has_ca_constraint(has_basic_constraints, is_ca, depth, max_path_len)`.
  - `std/math`: eliminated near-zero cancellation in `sinh`/`tanh` (`|x| < 1e-5` Taylor path) and added pure-Ferro (zero-libm) `asinh`, `acosh`, and `atanh`; added `std.f64.from_bits` (`bitcast i64 to double`) compiler intrinsic (`c17_blood_v026_parity.ferro`).
- **Blood `v0.0.27` Parity (`#5`):**
  - `pkg/tls`: added `Disabled` provider struct unblocking unmodified `v0.0.27` `llm-gateway` and `easyracer`.
  - `pkg/http`: added `is_safe_static_path(path, allow_dotfiles)` refusing dot-prefixed segments by default plus `..`, `\`, and NUL, and `is_sensitive_auth_header` / `should_strip_auth_on_redirect` for cross-origin redirect header stripping (`c18_blood_v027_parity.ferro`).
- **Blood `v0.0.28` Parity (`#6`):**
  - `std/mime`: added `.glb` (`model/gltf-binary`), `.gltf` (`model/gltf+json`, compressible), and `.ferro` (`text/plain; charset=utf-8`) with leading-dot and ASCII case folding.
  - `std/cli`: added `stdout_error_exit_code(had_err, is_broken_pipe)` returning `1` on non-BrokenPipe stdout errors and declared `NotFound` so `ferro test std/cli.ferro` executes natively.
  - `std/core`: added overflow-safe signed range bounds helpers `i64_in_range` and `i64_ranges_disjoint` (`c19_blood_v028_parity.ferro`).

---

## [0.2.0] — 2026-12-28

First public self-hosted pure-Ferro release (`379 KB` macOS ARM64 compiler binary, **121× smaller** than Blood `0.0.25`'s `46 MB` binary, with `1,440 ms` cold self-build and **0-byte 3-stage self-hosting fixed point**).

### Added

- **100% Pure-Ferro Self-Hosted Compiler & Toolchain (`ferro/compiler/drive/`):**
  - Eliminated all Stage-0 Rust/C/Python/Shell compiler sources (`ferro ratchet --metric == 0`; `24,175` total pure-Ferro LOC across `ferro/`, `12,506` compiler LOC vs Blood's `2,580,240` LOC).
  - Exact 0-byte 3-stage self-hosting fixed point (`stage1 -> stage2 -> stage3`, `cmp -s stage2.ll stage3.ll`).
  - First-class `.ferro` source extension support across lexer, loader, CLI, tests, and examples while preserving 100% `.blood` read/compile compatibility for upstream oracle tests and benchmarks (`f1160c55d`).
- **Generics, Zero-Vtable Traits & AI-Native Diagnostics (`90b1393ac`, `1edff3e9c`):**
  - Monomorphized generic user functions (`fn foo<T, U>`) with explicit turbofish, progressive argument inference before inline/trailing closures, `mono_cache` (with `TY_VEC`/`TY_SLICE` distinction), recursive generic cap (256), and trait bound enforcement.
  - Zero-vtable `trait` / `impl` static dispatch supporting required and default methods across structs, enums, `Vec<T>`, and primitives, plus `.cmp()` and exhaustive `std.Ordering.{Less,Equal,Greater}` pattern matching.
  - Lazy `file:line:col` source-mapped diagnostics (`SourceFile` / `format_source_loc`, 0 ns happy-path cost).
  - Machine-readable RFC 8259 `--json` diagnostics (`schema_version: 1`) on `ferro check`, `ferro build`, and `ferro test`.
  - Lazy `std.sys.Stdio.read_line() -> Option<str>` and `std.sys.Stdio.read_all() -> str` for native stdio JSON-RPC / MCP servers.
- **Zero-C Multi-Target Cross-Compilation (`b6bd77d7c`, `6041f0885`):**
  - `--target macos-arm64` (`aarch64-apple-darwin` — Mach-O, `kqueue`, `CommonCrypto` SHA-256, pthreads).
  - `--target linux-x86_64` & `--target linux-aarch64` (`x86_64`/`aarch64-unknown-linux-gnu` — ELF64, `epoll_create1`/`epoll_ctl`/`epoll_wait` with arch-exact `%EpollEv`, `@__errno_location`, pure-LLVM IR FIPS 180-4 SHA-256, 0 macOS symbols).
  - `--target windows-x86_64` (`x86_64-pc-windows-msvc` — Intel amd64 COFF, zero-POSIX Win32/UCRT runtime with `CreateThread`, `SRWLOCK`, `CONDITION_VARIABLE`, overflow-safe `QueryPerformanceCounter`, pure-IR SHA-256).
  - `--target wasm32` (`wasm32-unknown-unknown` — freestanding WebAssembly v1 with 4B pointers, static bump allocator, top-level `pub fn` exports, library mode, verified via Node V8 `WebAssembly.validate() == true`).
- **Zero-C FFI & Compile-Time `--plugger` Provider Binder (`6041f0885`, `45850b025`):**
  - `extern fn`, multi-overload `@link_name("sym")` (with exact non-variadic typed ARM64 call sites for `objc_msgSend`), `Ptr` (`Ptr.null`, `Ptr.from_u64`, `Ptr.to_str`, `Ptr.of_fn`, `is_null`, `to_u64`), and `s.as_cstr()`.
  - Compile-time `--plugger <plugger.lock>` binder (`selfhost_plugger.blood`, `schema_version: 1`) loading only the active target's provider sources with a strict `[A-Za-z0-9_.,/+:-]+` shell-safe `link_flags` allowlist (fail-closed on missing target or unsafe flag; 0-byte IR diff when omitted).
- **Inline Single-Pass Static Soundness & Real `ferro check` (`d0ff4b5b2`, `9bb461350`):**
  - Type compatibility (`types_compat`), exact call arity, unknown struct field & field-type checks, void/non-void return checks.
  - `PatCover` exhaustiveness verification across enums, `Option`, `Result`, `Option<Result>`, `bool`, `Ordering`, `TcpConnectStart`, 2-tuple Cartesian products, and refutable sub-patterns.
  - Zero-alloc `u64` branch-sensitive `moved_mask` use-after-move verification across `if`/`match`/`try..catch`/`defer`/closures/tasks.
  - Unhandled `fail`/`?` and user-service `needs`/`provide` capability enforcement (`ferro check`, `ferro build`, and `ferro test` all fail closed).
- **Contextual Enum Patterns, Compound Constants & Crypto (`b02ca1823`, `94eff91ef`):**
  - Contextual `.Variant` unit/tuple/struct patterns & constructors in `match`/`is`/`let..else`, compound `const` initializers, RFC 3629 `@sh_validate_utf8`, and FIPS 180-4 SHA-256 (`@sh_sha256`), unlocking `ferro/examples/helios_showcase.ferro`.
- **Real-App Parity (`0 / 24` Debt) & Structured Concurrency (`f446b1ba2`..`a35d0f30a`):**
  - Zero-C POSIX pthread `scope`/`fork`/`race_ok`/`all`/`with_timeout`, `Channel`, `Atomic`, `CancelNode`, non-blocking TCP sockets, and `kqueue`/`epoll` event loop.
  - Pure-Ferro `ferro/pkg/http` client & streaming SSE server (`BoundServer`, `WorkerPool`, shared-poller `PipeLane` splice).
  - Full `24 / 24` parity (`ferro real-app-ratchet --metric == 0`) on unmodified `blood/examples/llm-gateway` (64 & 1,024 concurrent streams + `--serve`) and unmodified 17-file `blood/examples/easyracer` (loopback + live Docker).
- **Showcase Examples (`ferro/examples/`):**
  - 12-core NEE/caustics photorealistic raytracer (`helios_raytracer.ferro`), terminal visualizer (`helios_visualizer.ferro`), and `helios_showcase.ferro`.

### Performance

Verified median-of-3 across the evolution ledger ([ferro/bench/swarm_perf_ledger.tsv](ferro/bench/swarm_perf_ledger.tsv)):

| Metric | Blood `0.0.25` | Ferro `v0.2.0` | Improvement |
|---|---:|---:|---|
| Compiler binary size | `46 MB` | **`379 KB`** | **121× smaller** |
| Cold self-build time | — | **`1,440 ms`** | `-68.9%` vs Ferro baseline (`4,625 ms`) |
| `llm-gateway` cold build / size | `21,861 ms` / `2.2 MB` | **`430–526 ms` / `102 KB`** | **~42–50× faster, 21× smaller** |
| `llm-gateway` 1,024-stream loopback | `8,090 ms` | **`8,049–8,061 ms`** | Faster (`PASS peak=1024`) |
| `easyracer` cold build / size | `22,072 ms` / `1.6 MB` | **`539–632 ms` / `118 KB`** | **~35–41× faster, 13.5× smaller** |
| 12-core `helios_raytracer.ferro` | — | **Up to `163.1 M rays/s`** | Zero-alloc CoW strings + `ptr readonly` array ABI |

### Changed & Optimized

- **Zero-Alloc CoW String IR & Anti-Inline Runtime (`94648a302`, `5c4cb5994`):** O(1) FNV-1a `@.sN` string literal interning, zero-alloc `cap == 0` rodata `%Buf` literals, direct `str.push("lit")` -> `@sh_str_push_bytes`, 3-way `PlaceRef.addr_kind` deleting 8,684 noop GEPs, `@noinline` on cold/heavy helpers, `nounwind` + `-mcpu=native`, and `ptr readonly` ABI for immutable `[T; N]` parameters.

### Fixed

- Fixed POSIX signal-exit decoding (`128 + sig`) in `sh_exec_sh` so `SIGABRT` assertion traps properly fail `ferro test` (`94648a302`).
- Fixed nested `"..."` inside `${...}` string interpolation lexing (`d0ff4b5b2`).
- Hoisted `%tmp = alloca i8` to `entry:` in `@sh_str_push_byte` (`d0ff4b5b2`).
- Added 3 missing `needs` capability annotations in `ferro/pkg/http/server.blood` (`d0ff4b5b2`).
- Fixed `TY_SLICE` element distinction in `instantiate_generic_fn`'s `mono_cache` (`6041f0885`).
