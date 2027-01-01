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

## Other commands

| Command | What it does |
| --- | --- |
| `ferro pkg update theme` | Moves to a newer version |
| `ferro pkg remove theme` | Takes it out |
| `ferro pkg lock` | Writes the lock file again |
| `ferro pkg info theme` | Shows the version and source |

`add`, `remove` and `update` accept `--dry-run`, which shows the change and writes nothing.
