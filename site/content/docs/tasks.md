# Tasks

Run work side by side, inside a block that waits for all of it.

`fork` starts a task. `scope` does not end until every task in it has ended, so nothing keeps running behind your back.

```ferro
namespace side_by_side;

test "a task sends a value" {
    provide { std.tasks.PoolTasks } {
        let ch = std.sync.Channel.unbounded<u64>()
        let total: u64 = scope {
            let t = fork {
                ch.send(42u64)
                100u64
            }
            let got = ch.recv() catch { _ => 0u64 }
            got + t.join_ok()
        }
        assert total == 142u64
    }
}
```

- `join_ok()` waits for a task and gives its result.
- A `Channel` carries values between tasks.
- `provide { std.tasks.PoolTasks }` runs tasks on a pool of threads.
