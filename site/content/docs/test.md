# Test your code

Write a test beside the code it tests, and run every test with one command.

```ferro
namespace double;

fn double(x: u64) -> u64 { x * 2u64 }

test "twice a number" {
    assert double(21u64) == 42u64
}
```

```sh
ferro test hello
```

```text
test result: ok. 1 passed
```

## Run some of the tests

`-k` picks tests by a part of their name.

```sh
ferro test -k smoke hello
```

## When a test fails

The command ends with exit code 1, and says that the suite failed. Version 0.6.0 does not say which test it was. Use `-k` to narrow it down.

## Use it in CI

```sh
ferro check --json . && ferro test .
```
