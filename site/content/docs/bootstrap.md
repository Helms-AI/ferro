# How Ferro builds itself

The compiler is a Ferro program. Build it three times, and the result stops changing.

## Try it

Use a copy of the source, and the compiler you [installed](install).

```sh
git clone --depth 1 --branch v0.5.2 https://github.com/Helms-AI/ferro.git && cd ferro
```

The first build uses the released compiler. Each later one uses the compiler that was just built.

```sh
ferro build compiler/drive -o /tmp/stage1
/tmp/stage1 build compiler/drive --emit-llvm /tmp/stage2.ll -o /tmp/stage2
/tmp/stage2 build compiler/drive --emit-llvm /tmp/stage3.ll -o /tmp/stage3
cmp /tmp/stage2.ll /tmp/stage3.ll && echo same
```

```text
same
```

## What we got

On an Apple silicon Mac, with version 0.5.2:

| Stage | Built by | Time | SHA-256 of the LLVM text |
| --- | --- | --- | --- |
| 1 | The release | 2.4 s | `9ddc751bd29f…` |
| 2 | Stage 1 | 1.7 s | `9ddc751bd29f…` |
| 3 | Stage 2 | 1.7 s | `9ddc751bd29f…` |

## What it proves

The compiler gives the same answer whichever copy of itself builds it. A change that breaks the compiler shows up here, because the stages stop matching.

It compares the LLVM text, not the finished programs. Those differ between stages, because `clang` and the system's linker finish them.

It does not prove that the compiler has no bugs. The tests look for those.
