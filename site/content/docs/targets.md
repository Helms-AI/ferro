# Build for other systems

Build a program for your own system, or an object file for five others.

## Your own system

```sh
ferro build hello -o hello-app
```

## Another system

```sh
ferro build --target linux-aarch64 hello -o hello.o
```

The result is an object file. Finish it with a linker for that system.

| Target | What you get |
| --- | --- |
| `macos-arm64` | A program, when you build on a Mac |
| `linux-x86_64` | An ELF object file |
| `linux-aarch64` | An ELF object file |
| `windows-x86_64` | A COFF object file |
| `android-arm64` | An ELF object file |
| `wasm32` | A [WebAssembly](webassembly) object file |

This table is from a Mac. On Linux, the target for your own system makes a program.

## Choose the kind of file

`--emit` takes `exe`, `obj` or `staticlib`.

```sh
ferro build --emit staticlib hello -o libhello.a
```

## Read the compiler's output

Ferro writes LLVM's text format, and `clang` turns that into machine code. Keep a copy:

```sh
ferro build hello -o hello-app --emit-llvm hello.ll
```
