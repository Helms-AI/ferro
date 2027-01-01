# Values and types

Numbers, text, lists, structs and optional values.

## Numbers

Write the type after the number. `u` is for whole numbers from zero, `i` allows negative ones, and `f` is for fractions.

```ferro
namespace numbers;

test "numbers carry their type" {
    let grams: u64 = 900u64
    let change: i32 = 0i32 - 40i32
    let heat: f64 = 0.25
    assert grams / 2u64 == 450u64
    assert change < 0i32
    assert heat * 4.0 == 1.0
}
```

A `let` value can change later: `grams = 800u64`. `const` names a value that never changes.

## Text

`str` holds UTF-8 text. Put a value inside text with `${…}`.

```ferro
namespace words;

test "text" {
    let name: str = "billet"
    let line: str = "${name} weighs ${900u64} g"
    assert line == "billet weighs 900 g"
    assert name.len() == 6u64
}
```

## Lists

A `Vec` grows. Its items sit next to each other in memory.

```ferro
namespace lists;

fn total(weights: [u64]) -> u64 {
    let sum: u64 = 0u64
    let i: u64 = 0u64
    while i < weights.len() {
        sum += weights[i]
        i += 1u64
    }
    sum
}

test "a list" {
    let weights: Vec<u64> = [10u64, 20u64]
    weights.push(30u64)
    assert weights.len() == 3u64
    assert total(weights) == 60u64
}
```

`[u64]` in a function is a view of a list. Nothing is copied.

## Structs

A struct groups values under names. Fields can have defaults.

```ferro
namespace furnace;

struct Furnace {
    celsius: u64 = 1500u64,
    name: str,
}

test "defaults fill the rest" {
    let f: Furnace = Furnace { name: "north" }
    assert f.celsius == 1500u64
}
```

## Values that may be missing

There is no null. `Option` holds `.Some(value)` or `.None`, and `??` gives a fallback.

```ferro
namespace maybe;

test "a missing value" {
    let found: Option<u64> = .Some(7u64)
    let lost: Option<u64> = .None
    assert (found ?? 0u64) == 7u64
    assert (lost ?? 0u64) == 0u64
}
```
