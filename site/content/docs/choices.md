# Enums and match

Name every state a value can be in, and let the compiler find the one you forgot.

## Name the states

A case can carry data.

```ferro
namespace step;

enum Step {
    Cold,
    Heating(u64),
    Failed(str),
}

fn describe(s: Step) -> str {
    match s {
        Step.Cold => "cold",
        Step.Heating(c) => "at ${c}",
        Step.Failed(why) => why,
    }
}

test "each case has an answer" {
    assert describe(Step.Heating(900u64)) == "at 900"
    assert describe(Step.Failed("no gas")) == "no gas"
}
```

## Forget one

```ferro-error
namespace state;

enum State { Cold, Warm, Molten }

fn color(s: State) -> str {
    match s {
        State.Cold => "grey",
        State.Warm => "red",
    }
}
```

```text
error: non-exhaustive match
```

Add a case to an enum, and every `match` that needs work shows up in the next check.

## Match several values together

```ferro
namespace pairs;

fn sum(a: Option<u64>, b: Option<u64>) -> u64 {
    match (a, b) {
        (.Some(x), .Some(y)) => x + y,
        (.Some(x), .None) => x,
        (.None, .Some(y)) => y,
        (.None, .None) => 0u64,
    }
}

test "pairs" {
    assert sum(.Some(2u64), .Some(3u64)) == 5u64
    assert sum(.None, .Some(3u64)) == 3u64
}
```
