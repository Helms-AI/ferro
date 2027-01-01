# Generics and traits

Write code once for many types, with no cost when it runs.

The compiler makes a separate copy for each type you use. No call goes through a table at run time.

## A type with a gap

```ferro
namespace crate_box;

struct Crate<T> {
    item: T,
}

impl<T> Crate<T> {
    fn pack(v: T) -> Crate<T> { Crate<T> { item: v } }
    fn open(self) -> T { self.item }
}

test "a crate holds any type" {
    let n: Crate<u64> = Crate<u64>.pack(7u64)
    let s: Crate<str> = Crate<str>.pack("bolt")
    assert n.open() == 7u64
    assert s.open() == "bolt"
}
```

## A trait

A trait lists what a type can do.

```ferro
namespace weigh;

trait Weigh {
    fn grams(self) -> u64
}

struct Bolt { size: u64 }

impl Weigh for Bolt {
    fn grams(self) -> u64 { self.size * 3u64 }
}

fn pair<T: Weigh>(a: T, b: T) -> u64 {
    a.grams() + b.grams()
}

test "any type that can be weighed" {
    assert pair(Bolt { size: 2u64 }, Bolt { size: 4u64 }) == 18u64
}
```
