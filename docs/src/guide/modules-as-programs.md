# Modules that can't take Caravel down

Somebody writes a [module in Rust](tutorial-rust-module.md) that manages the users of a database. On your server, in the middle of a run, it reaches a case that its author never thought of, and panics.

What happens to Caravel, which runs as root and is halfway through your manifest?

```text
failed: Login blackbeard at init.cvl:12: the program crashed (exit status: 101): ...
```

It says so, writes the report, and ends the run in an orderly way. It was never in danger, because the module is not a part of it.

## The obvious way, and why not

The usual way to extend a program is a shared library: a `.so` that the program loads, with functions that it calls. It is fast, and it feels natural. For us, it had three problems:

- Rust has no stable binary interface. A struct can be laid out differently by the next version of the compiler. A library and a program that were built with different ones may disagree about where a field is, and nobody notices until
  something reads garbage.
- The library and the program are one process, so a crash in the library ends both.
- Loading a library needs `unsafe`. There is no `unsafe` in Caravel, and a lint keeps it that way.

So a module is a **program**. Caravel starts it, asks one question, gets one answer, and it ends.

## A conversation

The question is a line of JSON on standard input, the answer one on standard output. For each step of a resource, there is one question:

```rust
// devkit/src/protocol.rs
pub enum Task {
    /// Answered with a [`Declared`].
    Declare,
    /// Answered with a list of [`Change`].
    Check,
    Apply,
    /// Answered with the properties.
    State,
```

These are the same steps that [a resource of Caravel itself](life-of-a-resource.md) has. The author of a module does not see any of it. They write a struct with `check` and `apply`, and `main` is one line. All the JSON is in `caravel-devkit`.

Is it slow to start a process each time? On a laptop, 200 questions to the program of the extras took 0.11 seconds, so about half a millisecond each. The `systemctl` or `psql` that a module calls takes longer.

It is also easy to look inside. As it is only text in and text out, you can talk to a module without Caravel:

```sh
echo '"describe"' | ./artifacts/linux-x86_64
```

## The answer is not trusted either

A program of its own gives Caravel something that a library never could: a border. Everything that comes across is checked:

- It gets a clean environment and `/` as its folder, so nothing of your shell leaks into it.
- It has a time limit, and a limit on how much it may answer.
- Exit status 0 with an answer that is no valid JSON counts as a crash. So does a program that simply calls `exit(0)` in the middle.
- If it says which files it writes, so that a `purge` elsewhere leaves them alone, these are checked like paths in a manifest.
- What it prints goes through the same place that hides [secrets](secrets-without-a-server.md).

And it must have been built for the same version of this conversation. There is a number for that, and a module with another one is refused before it is asked anything.

## Is it the right program?

A host has no compiler, so it downloads the binary. It then runs it as root. That deserves more than "it came from the right address".

When you add a module to your project, `Caravel.lock` gets the SHA-256 of its binary for every system. That file is in your repository, next to your code:

```text
  964bd701bb3d832706f26e0c4159fb0d92bf0c52cb5de1df5ee35845fcd314ea  linux-aarch64
  65a9dfb85d00b2beea520ed2c4d25b7fdd46b4c67f20a5da399792accb234a39  linux-x86_64
```

A host compares the hash of what it got with that line, and it does so again before each run. Nothing else in Caravel even learns the path of a binary whose hash was not compared. Whoever takes over the place where the module is published
can put another file there. Your hosts will not run it.

## The same trick at home

The resources in `caravel.extras` are written in the same way, with the same devkit. They are compiled into Caravel, so there is no file to download. Which program does Caravel start for those?

Itself. It starts a second copy of its own binary, with a special argument, and that copy plays the part of the module. So extras are not a special case: they run in the same way as your modules, behind the same border.

## Where to look in the code

| File | What is there |
|---|---|
| `devkit/src/protocol.rs` | All that the two can say to each other |
| `devkit/src/run.rs` | The side of the module: read, do, answer |
| `src/module/program.rs` | The side of Caravel: start, limit, check |
| `src/module/release.rs` | Downloading a binary, and its hash |
