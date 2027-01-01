# Check your code

Find mistakes without building. The answer comes as text for you, or as JSON for a tool.

```sh
ferro check hello
```

A mistake names the file, the line and the column:

```text
main.ferro:2:38: error: type mismatch: `"no"`
```

## Read it as JSON

```sh
ferro check --json hello
```

```json
{
  "schema_version": 1,
  "ok": false,
  "diagnostics": [
    { "file": "state.ferro", "line": 3, "col": 29, "message": "non-exhaustive match: `match`" }
  ]
}
```

With no mistakes, `ok` is `true` and the list is empty. The command ends with exit code 1 when it finds a mistake.

## What it finds

| Mistake | Message |
| --- | --- |
| Too many or too few arguments | `argument count mismatch` |
| Wrong type in a call, a return or a `let` | `type mismatch` |
| A `match` that misses a case | `non-exhaustive match` |
| A value used after you gave it away | `use of moved local` |
| A failure that the signature does not name | `unhandled fail` |
| A service that the signature does not ask for | `missing capability` |
| A name that does not exist | `unresolved identifier` |

It does not find everything. See [Limits](limits).

## Check for another system

```sh
ferro check --target linux-x86_64 hello
```

## Check the layout

```sh
ferro fmt --check hello/src/main.ferro
```

In version 0.5.2 this command reads the file, but it also passes code with uneven spacing. Do not rely on it for layout yet.
