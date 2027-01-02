# Failures

A function says how it can fail, and the caller must answer.

There are no exceptions. A failure is a value that the signature names.

```ferro
namespace pour;

struct TooCold { celsius: u64 }

fn pour(celsius: u64) -> u64 fails { TooCold } {
    if celsius < 1500u64 { fail TooCold { celsius: celsius } }
    celsius - 1500u64
}

test "answer a failure" {
    let ok: u64 = pour(1600u64) catch { _ => 0u64 }
    assert ok == 100u64

    let missing: u64 = try {
        pour(900u64)?
    } catch {
        TooCold { celsius } => 1500u64 - celsius,
    }
    assert missing == 600u64
}
```

- `fail` stops the function with a failure.
- `?` passes a failure on to your caller. Your own signature must name it.
- `catch` turns a failure into a value.
- `try` without `catch` gives an `Option` or a `Result`. Write `let _ = try pour(900u64)` to ignore a failure on purpose.

## Name every failure, or pass it on

A `catch` does not have to name every failure. What happens to the others depends on where it stands:

| Where the `catch` is | A failure that no arm names |
|---|---|
| Inside a `try` block | goes to the `catch` of that block |
| In a function whose `fails` list names it | goes to the caller, after the deferred code |
| Anywhere else | is a compile error that lists what is missing |

A last arm `_` takes everything else. You need it when the compiler cannot tell which failures arrive, for example after `std.num.parse_u64`.

A task has no caller, so code in `fork` and `for_n_unordered` must handle its own failures. A failure in `race_ok` goes to the code that started it.

You never have to name `Cancelled`. Only a task that lost a race or ran out of time sees it, and nobody reads the result of that task.

## Every call must be answered

A plain call to a function that can fail does not compile:

```text
error: this call can fail with TooCold; use `?`, `catch` or `try`: `pour`
```

The last value of a function may hand its failure to the caller without `?`. Two built-in methods need no answer: `pop` gives zero for an empty list, and `find` gives the length of the text when it finds nothing.

## Forget to say so

```ferro-error
namespace silent;

struct TooCold { celsius: u64 }

fn pour() -> u64 {
    fail TooCold { celsius: 20u64 }
}

pub fn main() -> u8 {
    let _ = pour()
    0u8
}
```

```text
error: unhandled fail
```
