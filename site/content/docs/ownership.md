# Ownership

Ferro has no garbage collector. Each value has one owner. The compiler refuses code that uses a value after its owner gave it away.

Ferro frees a list or a `str` at the end of its block only when nothing else can use it. Other lists keep their memory until the program ends. See [Limits](limits).

Nothing pauses your program to look for unused memory.

## Give a value away

`move` says that a function takes the value for good.

```ferro
namespace melt;

struct Ingot { grams: u64 }

fn melt(move bar: Ingot) -> u64 { bar.grams }

test "melt one ingot" {
    let bar: Ingot = Ingot { grams: 900u64 }
    assert melt(move bar) == 900u64
}
```

## Use it again

```ferro-error
namespace melt_twice;

struct Ingot { grams: u64 }

fn melt(move bar: Ingot) -> u64 { bar.grams }

pub fn main() -> u8 {
    let bar: Ingot = Ingot { grams: 900u64 }
    let first: u64 = melt(move bar)
    let second: u64 = melt(move bar)
    0u8
}
```

```text
error: use of moved local
```

The check follows branches too. If one arm of an `if` gives the value away, you cannot use it after the `if`.

## Copy small values

Numbers copy by themselves. Ask for it on a small struct:

```ferro
namespace point;

@derive(Copy)
struct Point { x: f64, y: f64 }

fn length_squared(p: Point) -> f64 { p.x * p.x + p.y * p.y }

test "a copy leaves the first one alone" {
    let p: Point = Point { x: 3.0, y: 4.0 }
    assert length_squared(p) == 25.0
    assert p.x == 3.0
}
```
