# Ownership

Ferro has no garbage collector. Each value has one owner. The compiler refuses code that uses a value after its owner gave it away.

Ferro frees a list or a `str` at the end of its block only when nothing else can use it. Other lists keep their memory until the program ends. See [Limits](limits).

Nothing pauses your program to look for unused memory.

## Wipe a secret

Freed memory keeps its old content until something else uses it. Mark a list that will hold a key or a password, before you put the secret in:

```ferro
let key: Bytes = Bytes.wiped_on_free(32u64)
let words: Vec<u64> = Vec.wiped_on_free<u64>(8u64)
```

Ferro writes zeros over a marked list before it frees the memory, also after `fail`, `?` and an early `return`. `clear()` does the same. A `clone()` is marked too.

To wipe at once, call `wipe()`. It works on `Bytes`, `Vec<T>` and fixed arrays, with or without the mark. It covers all the memory of the list, and sets its length to 0. An array keeps its size.

**Every name for the same list reads zeros after `wipe()`.**

These places are not wiped:

- The old memory of a marked list that grows, if Ferro is not sure that nothing else uses it. See [Limits](limits). Ask for enough room at the start, and do not add more.
- The old list when you give a marked name a new value. Call `wipe()` first.
- A marked list that Ferro does not free yet. See [Limits](limits). Call `wipe()` when you are done with it.
- A text that you make from the list, or memory that the list used before it was marked.
- Copies in registers and on the stack, which the compiler makes while your code works with the secret.

The items must be numbers or `bool`, or arrays and structs of them. A list such as `Vec<Bytes>` is an error, because the bytes are in other places. Wipe each item itself.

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
