# `ferro/pkg/` Boundary & Lockfile Plane Separation

`pkg/` in `Helms-AI/ferro` contains pure-Ferro core language, networking, crypto, compression, data, and Blood-parity packages. Application domains and full UI frameworks do **not** live in `Helms-AI/ferro`.

## 1. Core Packages vs. Blood-Ratchet Parity Stubs

### Core Language, Networking, Crypto & Data Parity Packages
Written in pure Ferro. Most of these packages cover only a part of their subject, so read the top of `lib.ferro` and the tests before you rely on one:

- **Networking & protocols:** `pkg/http` (no `https`), `pkg/grpc`, `pkg/mcp`, `pkg/otel`, `pkg/s3` (`pkg/s3/sigv4`)
- **TLS:** Ferro has no TLS yet. `pkg/tls` holds checks that a TLS connection needs, such as host name matching. Its connection functions refuse to run.
- **Crypto, compression & text:** `pkg/crypto`, `pkg/regex`, `pkg/xz`, `pkg/text` (`pkg/text/font`)
- **Data & document formats:** `pkg/bsqlite`, `pkg/parquet`, `pkg/epub`, `pkg/bibtex`, `pkg/sql`

### Minimal Blood-Ratchet Parity Stubs (Do Not Expand Here)
The remaining compact `pkg/*` modules (30–96 LOC each) exist solely to maintain differential module parity against the read-only Blood oracle (`ferro ratchet`). In particular:

| Module | Size | Scope Inside `Helms-AI/ferro` | Segregated Framework Owners |
| :--- | :---: | :--- | :--- |
| `pkg/ui` | 50 LOC | Pure box-model `BoxRect`/`Constraints` clamping & z-ordered hit testing | `Helms-AI/ferro-ui`, `Helms-AI/ferro-theme`, `Helms-AI/ferro-charts` |
| `pkg/tui` | 44 LOC | Pure `Rect` layout splitting & viewport insets | `Helms-AI/ferro-tui`, `Helms-AI/ferro-ui` |
| `pkg/terminal` | 52 LOC | Pure 2D `TermGrid` cell-buffer writes & scroll-up | `Helms-AI/ferro-tui`, `Helms-AI/ferro-ui` |
| `pkg/pty` | 34 LOC | Pure `WinSize` geometry clamping & raw/cooked termios flag masks | Dedicated OS/terminal provider repos |

**Boundary rules:**
- Keep `pkg/ui`, `pkg/tui`, `pkg/terminal`, `pkg/pty` (and peer compact parity stubs such as `pkg/motion`, `pkg/svg`, `pkg/jwt`, `pkg/yaml`, `pkg/toml`, `pkg/csv`, `pkg/tar`, `pkg/zip`) as minimal, zero-OS-dependency primitives so the Blood differential ratchet stays intact.
- Never add windowing, widget trees, rendering engines, themes, charting, or application runtime logic into `Helms-AI/ferro`; build those strictly in segregated repositories (`Helms-AI/ferro-ui`, `Helms-AI/ferro-theme`, `Helms-AI/ferro-charts`, etc.).

## 2. Lockfile Plane Separation (`package.lock` vs. `plugger.lock`)

Ferro enforces a strict separation between compile-time source dependency locking and compile-time SPI contract binding:

| Aspect | `package.lock` (Source Dependency Plane) | `plugger.lock` (SPI Binding & Policy Plane) |
| :--- | :--- | :--- |
| **Owner** | `ferro-pkg` (`Helms-AI/ferro`, `compiler/pkg/`) | `ferro-plugger` (`Helms-AI/ferro-plugger`) |
| **Manifests** | `package.ferro`, `workspace.ferro`, `package.lock` | `@ferro/*@1` contracts, provider descriptors, `plugger.lock` |
| **Format** | Blood-parity data expression (`Lock { schema_version: 1, ... }`) | JSON (`schema_version: 1`) |
| **Integrity Hash** | **BLAKE3** (`blake3:<64-hex>`) content tree hashes + Git commit pins | **SHA-256** contract & provider digests + capability policy |
| **Compiler Role** | Resolves dotted Git/path source packages, enforces closed 10-capability bitmask + `allow_ffi` + root `Grant` gate (`--offline`/`--frozen`) | Binds per-target provider sources & validated `link_flags` via `ferro build --plugger plugger.lock` (zero vtables, fail-closed) |
| **Runtime Footprint** | Zero (strictly build/toolchain plane) | Zero dynamic dispatch (monomorphized static target binding) |

Never conflate these two lockfiles: `package.lock` pins immutable source trees for `ferro pkg`, while `plugger.lock` pins audited SPI contract-to-provider bindings and capability policy for `ferro-plugger`.
