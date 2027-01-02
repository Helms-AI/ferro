# Library

The modules that come with the compiler, by what you want to do.

Use one by its full name, such as `std.hash.sha256(data)`. There is nothing to import.

## Text and numbers

| Module | What it is for |
| --- | --- |
| `std.text` | Search, split and join text |
| `std.unicode` | Read and write single characters |
| `std.utf16` | Convert to and from UTF-16 |
| `std.parse` | Turn text into numbers |
| `std.num` | Number limits, and arithmetic that checks or stops at the limit |
| `std.math` | Sine, logarithm, powers and the rest, for `f64` |
| `std.bigint` | Whole numbers of any size |
| `std.bits` | Count, swap and rotate bits |
| `std.bit` | Sets of bits and flags |
| `std.rand` | Repeatable random numbers |

## Lists and maps

| Module | What it is for |
| --- | --- |
| `std.vec` | Lists that grow |
| `std.slice` | Copy, search and rotate parts of a list |
| `std.sort` | Sort and find positions |
| `std.map` | Look up a value by key |
| `std.btree` | Look up by key, in order |
| `std.heap` | Take the largest item first |
| `std.slot_map` | Keys that stay valid when items move |
| `std.soa` | Columns instead of rows |
| `std.arena` | Typed numbers for graph nodes and edges, and checked conversions |
| `std.option` | A value that may be missing |
| `std.result` | A value or a failure |
| `std.tuple` | Compare and hash small groups |

## Files and the system

| Module | What it is for |
| --- | --- |
| `std.sys` | Files, processes, environment and standard output |
| `std.fs_ops` | Safe paths and file names |
| `std.path` | Join and split paths |
| `std.os` | System error codes |
| `std.io` | Read and write binary data |
| `std.cli` | Command-line options, with spelling help |
| `std.log` | Log messages by level |
| `std.time` | Durations and calendar dates |

## Formats

| Module | What it is for |
| --- | --- |
| `std.json` | Check and read JSON |
| `std.enc` | Hex, Base64 and percent encoding |
| `std.url` | Read and write URLs |
| `std.mime` | File types |
| `std.uuid` | Version 4 and 7 identifiers |
| `std.bind` | Compact binary records |
| `std.compress` | Zstandard, LZ77 and checksums |

## Safety

| Module | What it is for |
| --- | --- |
| `std.hash` | BLAKE3, with its keyed and derive-key modes, SHA-256 and SipHash |
| `std.hash_fast` | Quick hashes for tables, not for security |
| `std.crypto` | HMAC, ChaCha20 and comparisons that take constant time |

## At the same time

| Module | What it is for |
| --- | --- |
| `std.tasks` | Start tasks and wait for them |
| `std.sync` | Channels, locks and atomic numbers |
| `std.simd` | Work on several numbers at once |

## Tests and speed

| Module | What it is for |
| --- | --- |
| `std.test` | The test runner |
| `std.asserts` | Clear messages when a check fails |
| `std.gen` | Random values for tests |
| `std.tape` | Shrink a failing test |
| `std.sim` | Simulate time and faults |
| `std.perf` | Time and compare code |

## Pictures

| Module | What it is for |
| --- | --- |
| `std.draw` | Draw lines, boxes and circles into a picture |

## More in the repository

The [`pkg` folder](https://github.com/Helms-AI/ferro/tree/main/pkg) has 95 larger packages, among them SQL, HTTP, PDF, regular expressions, YAML and terminal screens.

The [`std` folder](https://github.com/Helms-AI/ferro/tree/main/std) is the source of every module here. Each file also holds its tests.
