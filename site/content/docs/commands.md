# Commands

Every command in version 0.5.2, with its options.

A path can be one `.ferro` file or a folder.

| Command | What it does |
| --- | --- |
| `ferro check <path>` | Finds mistakes without building |
| `ferro build <path>` | Compiles |
| `ferro run <path>` | Compiles and starts the program |
| `ferro test <path>` | Runs the `test` blocks |
| `ferro fmt <file>` | Reads or formats one file |
| `ferro new <dir>` | Makes a package |
| `ferro pkg <command>` | Manages [packages](packages) |
| `ferro loc` | Counts lines in the Ferro repository |
| `ferro --version` | Shows the version |

## Options for check

| Option | What it does |
| --- | --- |
| `--json` | Answers in JSON |
| `--target <name>` | Checks for [another system](targets) |
| `--plugger <lock>` | Uses a ferro-plugger lock file |

## Options for build

| Option | What it does |
| --- | --- |
| `-o <file>` | Names the result |
| `--target <name>` | Builds for another system |
| `--emit <kind>` | `exe`, `obj` or `staticlib` |
| `--emit-llvm <file>` | Also writes the LLVM text |
| `--plugger <lock>` | Uses a ferro-plugger lock file |
| `--json` | Answers in JSON |

## Options for test

| Option | What it does |
| --- | --- |
| `-k <text>` | Runs tests with this text in their name |
| `--pkg <name>` | Tests one package |
| `--json` | Answers in JSON |

## Options for new

| Option | What it does |
| --- | --- |
| `--name <name>` | Names the package. Without it, the folder's name is used. |

The `ratchet` and `real-app-ratchet` commands are for work on the compiler itself.
