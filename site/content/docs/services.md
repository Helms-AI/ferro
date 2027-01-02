# Services

Say what a function needs from the outside, and swap it in a test.

A `service` is a list of operations. A `layer` does them. `needs` puts the service in the function's signature, and `provide` picks the layer.

```ferro
namespace clock;

service Clock {
    fn now() -> u64
}

layer Fixed(at: u64): Clock {
    fn now() -> u64 { at }
}

fn is_late(due: u64) -> bool needs { Clock } {
    Clock.now() > due
}

test "a clock that stands still" {
    provide { Fixed(500u64) } {
        assert is_late(400u64)
        assert !is_late(600u64)
    }
}
```

The compiler connects the layer when it builds, so a call costs the same as a plain function.

A service can have many layers. Each `provide` block uses the layer that it names, and an inner block wins over an outer one.

## Forget to say so

```ferro-error
namespace no_clock;

service Clock {
    fn now() -> u64
}

layer Fixed: Clock {
    fn now() -> u64 { 500u64 }
}

fn is_late(due: u64) -> bool {
    Clock.now() > due
}

pub fn main() -> u8 {
    let _ = is_late(1u64)
    0u8
}
```

```text
error: missing capability
```
