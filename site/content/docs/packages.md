# Packages

Use code straight from a GitHub repository. There is no registry and no account.

## Add one

```sh
ferro pkg add github:Helms-AI/ferro-theme --tag v0.3.1 --name theme
```

`--name` is the name that the package gives itself. Ferro stops if the two do not match.

This changes two files. `package.ferro` says what you asked for, and `package.lock` says exactly what you got: the commit, and a BLAKE3 hash of the files.

## Get the same files again

```sh
ferro pkg fetch --frozen
```

`--frozen` stops if the lock file would change. Add `--offline` to use only what is already on your computer. Use both in CI.

## See why it is there

```sh
ferro pkg why theme
```

## Decide what a package may do

A package lists the abilities it needs, such as `.Fs` for files or `.Process` for other programs. Your package grants them by name:

```text
Dep { name: "ui.docs", caps: [.Fs, .Process], source: .Git { … } }
```

A package that uses an ability you did not grant does not build.

## Link system libraries

A package that calls native code can name the libraries it needs for each target:

```text
Package {
    name: "window"
    src: "src"
    ffi: Ffi {
        macos: Link { frameworks: ["AppKit"], libs: ["objc"] }
        linux: Link { libs: ["gtk-3"] }
        windows: Link { libs: ["user32"] }
    }
}
```

The targets are `macos`, `linux`, `windows` and `android`. Use `common` for libraries that every target needs. Only `macos` takes `frameworks`.

Write plain names, such as `gtk-3`. Paths and linker flags are errors. So is any field that Ferro does not support.

`ferro build` links the libraries for your own computer's target. A build for another target makes an object file or a static library, so you link that yourself.

Your package must allow native code for each package that links a library, even if the library is for another target:

```text
Dep { name: "window", allow_ffi: true, source: .Git { … } }
```

If a package you fetched brings in another one that needs this, `ferro pkg lock` stops and prints the `Grant` to add. If you already list that package as a `Dep`, its `Dep` entry is enough.

## Other commands

| Command | What it does |
| --- | --- |
| `ferro pkg update theme` | Moves to a newer version |
| `ferro pkg remove theme` | Takes it out |
| `ferro pkg lock` | Writes the lock file again |
| `ferro pkg info theme` | Shows the version and source |

`add`, `remove` and `update` accept `--dry-run`, which shows the change and writes nothing.
