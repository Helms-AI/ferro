# Limits

What version 0.5.2 does not do yet. Read this before you depend on it.

Ferro is young. Each point below was tested with the released compiler for macOS.

## It has no TLS

Ferro cannot open an encrypted connection yet. `pkg/http` refuses `https://` addresses, and the connection functions in `pkg/tls` refuse to run. Version 0.5.2 did not refuse: it sent `https://` requests unencrypted, so do not use it for them.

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
