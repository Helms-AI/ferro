# Work with coding agents

Give an agent the language's rules, and let it read the compiler's answers as data.

## Add the skill to Claude Code

```sh
claude plugin marketplace add Helms-AI/ferro-marketplace && claude plugin install ferro@ferro
```

The skill covers the syntax, the commands and the targets.

## Let it check its own work

`ferro check --json` gives the file, the line, the column and the message, in a format with a version number. An agent can fix what it names and check again.

```sh
ferro check --json . && ferro test .
```

A good instruction for your project's agent file:

```text
After each change to a .ferro file, run `ferro check --json .`.
Fix each diagnostic, then run `ferro test .`.
Write the type after each number, such as 1u64.
Compare an index with len() before you use it.
```

## Why the language suits them

- Types, failures and needed services are in each function's signature, so an agent can read one function without the rest.
- A missing case is an error, so a new state cannot be forgotten.
- Tests sit in the same file as the code.
