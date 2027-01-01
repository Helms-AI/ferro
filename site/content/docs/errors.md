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
