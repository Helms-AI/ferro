# Functions

Write functions, pass functions, and clean up when one ends.

The last expression is the result. `return` leaves early.

```ferro
namespace area;

fn larger(a: u64, b: u64) -> u64 {
    if a > b { a } else { b }
}

test "the last line is the result" {
    assert larger(3u64, 8u64) == 8u64
}
```

`pub` in front of a function lets other packages call it.

## Pass a function

```ferro
namespace apply;

fn twice(x: u64, f: fn(u64) -> u64) -> u64 {
    f(f(x))
}

test "a closure sees the values around it" {
    let factor: u64 = 5u64
    let r: u64 = twice(2u64) { n => n * factor }
    assert r == 50u64
}
```

## Change an argument

`mut` in the signature says that a function changes what you give it. Write `mut` again in the call, so that a reader sees it.

```ferro
namespace change;

fn add_zero(mut xs: Vec<u64>) {
    xs.push(0u64)
}

test "the caller's list grows" {
    let xs: Vec<u64> = [1u64]
    add_zero(mut xs)
    assert xs.len() == 2u64
}
```

## Clean up with defer

`defer` runs when its block ends, whichever way it ends: at the last line, or through `return`, `break`, `continue`, `?` or `fail`. The last one runs first.

An error that is on its way out stays the same. Deferred code must handle its own errors with `catch`, and it cannot use `return`, or `break` out of a loop around it.

```ferro
namespace cleanup;

fn work(mut log: Vec<u64>, early: bool) -> u64 {
    defer { log.push(1u64) }
    defer { log.push(2u64) }
    if early { return 42u64 }
    log.push(20u64)
    99u64
}

test "defer runs in reverse" {
    let log: Vec<u64> = []
    assert work(mut log, true) == 42u64
    assert log[0] == 2u64 && log[1] == 1u64
}
```
