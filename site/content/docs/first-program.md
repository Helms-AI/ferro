# Your first program

Make a package, run it, test it, and read an error.

[Install Ferro](install) first.

## 1. Make a package

```sh
ferro new hello
```

You get two files. `hello/package.ferro` names the package:

```text
Package {
    name: "hello"
    entry: "hello.main"
}
```

`hello/src/main.ferro` holds the program and its first test:

```ferro
namespace hello;

pub fn main() -> u8 {
    std.sys.Stdio.write_out("hello from hello\n")
    0u8
}

test "smoke" {
    assert 1u64 + 1u64 == 2u64
}
```

The number that `main` returns is the exit code. Zero means success.

## 2. Run it

```sh
ferro run hello
```

```text
hello from hello
```

## 3. Test it

Tests live beside the code they test.

```sh
ferro test hello
```

```text
test result: ok. 1 passed
```

## 4. Build it

```sh
ferro build hello -o hello-app && ./hello-app
```

On an Apple silicon Mac this program is 33 KB, and the build takes about 50 milliseconds.

## 5. Make a mistake

Change `0u8` to `"done"` and check the package:

```sh
ferro check hello
```

```text
error: type mismatch in function return
```

Ferro names the file, the line and the column. Next, read [Values and types](values).
