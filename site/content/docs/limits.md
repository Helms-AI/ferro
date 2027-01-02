# Limits

What version 0.6.0 does not do yet. Read this before you depend on it.

Ferro is young. Each point below was tested with the released compiler for macOS.

## It has no TLS

Ferro cannot open an encrypted connection yet. `pkg/http` refuses `https://` addresses, and the connection functions in `pkg/tls` refuse to run. Version 0.5.2 did not refuse: it sent `https://` requests unencrypted, so do not use it for them.

## It frees only some lists and text

Ferro frees a list or a `str` at the end of its block when it is sure that nothing else can use it. In all other cases the memory stays until the program ends. `provide { Arena }` does not change this. A short program does not notice, but a server that runs for days can keep growing.

Ferro frees the value when all of this is true:

- It has a name, as in `let v: Vec<u64> = Vec.with_capacity<u64>(100u64)`, and the value is new.
- You do not return it, store it, send it, or use it in a closure or a task.
- You do not pass it as `mut`, or to a service or a closure. Another function may read it, if that function does not keep it.
- You do not take a part of it, as in `v[0..3]`, `v.view_of()` or `s.trim()`.

A list that grows moves to a larger block. Ferro frees the old block under the same rules, if the `push` is a statement of its own and not in deferred code or a `match` arm. Use `with_capacity` when you know the size.

To keep memory use flat in other cases, make one list before a loop, and empty it with `clear()` instead of making a new one each time. Do this only for a list that you do not keep anywhere else. The next point says why.

## Two names can share one list

`let b = a` does not copy a list or a `str`. Both names use the same items. The same happens when you put a list in a struct, an option or another list, or give it to a function.

- `push` is safe. Each name sees only what it added itself.
- `a[0] = 7u64` also changes `b[0]`.
- `clear()` can change the first item of `b`.
- `wipe()` sets all items of `b` to zero. That is its purpose. See [Ownership](ownership).
- `pop()` or `clear()`, and then `push`, can change more items of `b`.

So this gives the last line three times, not three lines:

```text
line.clear()
line.push_u64(i)
lines.push(line)
```

Write `lines.push(line.clone())`. `clone()` gives a list of its own.

## Two tasks must not add to one shared list

Two tasks that add to one shared list at the same time can damage its items. Reading a damaged `str` can go past the end of its memory.

Give each task its own list with `clone()`:

```ferro
namespace own_lists;

test "each task adds to its own list" {
    let base: Vec<u64> = [1u64]
    scope {
        let first: Task<u64> = fork {
            let mine: Vec<u64> = base.clone()
            mine.push(2u64)
            mine[1]
        }
        let second: Task<u64> = fork {
            let mine: Vec<u64> = base.clone()
            mine.push(3u64)
            mine[1]
        }
        let a: u64 = first.join_ok()
        let b: u64 = second.join_ok()
        assert a == 2u64 && b == 3u64
    }
}
```

## It does not check an index

Reading past the end of a list does not stop the program. It returns whatever is there. Compare the index with `len()` yourself.

## An error or a task result has room for 128 bytes

The data of an error, and the value that a `fork` or a `race_ok` arm gives back, may have at most 128 bytes. The compiler refuses a larger one and tells you its size. Put large data in a `Vec`: a list, a `str` and a `Bytes` count as 24 bytes each, whatever they hold.

## Whole numbers wrap

`100u8 + 200u8` gives `44`, with no error. Use `std.num` for checked and saturating arithmetic.

## Lists of f32 go wrong in functions

A function that takes `[f32]` reads the numbers as 64-bit whole numbers, and gives wrong results without an error. Use `[f64]`. Lists of `f64`, `u64` and `i32` gave correct results in the same test.

## The check misses some type errors

Adding a number and `true` in one expression passes `ferro check`. Wrong arguments, wrong return types and missing cases are caught. [Check your code](check) lists what is covered.

## Other targets stop at an object file

For your own system, Ferro makes a program. For [another target](targets), it makes an object file, and you need that system's linker.

## Report a problem

Open an issue on [GitHub](https://github.com/Helms-AI/ferro/issues) with the smallest program that shows it, and the output of `ferro --version`.
