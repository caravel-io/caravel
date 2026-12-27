# How Caravel is put together

For people changing Caravel itself. What it does for users is in the book, `docs/src`.

## Where things are

| Path | What it does |
|---|---|
| `src/cli/` | The commands, and what they print |
| `src/project.rs` | Finds the manifest, `Caravel.toml`, and what `require` may load |
| `src/engine/` | Runs a manifest. `mod.rs` starts the run, `run.rs` holds its state; see below for the rest |
| `src/resource/` | One file per resource. `mod.rs` has the `Resource` trait, `common.rs` what they share |
| `src/module/` | Reads modules and the Luau types that describe their resources. `git.rs` downloads them and has the lock file |
| `src/luau.rs` | Splits Luau code into tokens, for modules and secrets |
| `src/template.rs`, `src/secrets.rs` | Templates; encrypted values and files |
| `src/command.rs` | The only way to run a program. The exception is the user's editor, in `src/cli/scratch.rs` |
| `src/place.rs` | The only way to reach a path that a manifest names, safe from other users' symlinks |
| `src/output.rs` | The only way to print, and to write files that are not a resource's |
| `src/report.rs` | The run report |
| `src/config.rs` | The settings of the machine, in `/etc/caravel/config.toml` |
| `src/state.rs` | What is remembered between runs, and the lock that keeps two runs apart |
| `src/agent.rs` | The agent. It only keeps time, and starts `caravel agent once` for each run |
| `src/docs.rs` | Generates the reference, the AI skill and the editor types |

## What `caravel apply` does

```
cli                       reads the options
engine/mod.rs    apply    opens the project and collects facts
                 execute  prepares Lua (lua_env.rs) and runs the manifest
  for each caravel.core.X{...}:
  engine/declare.rs
    params.rs             takes out on_change, renders a template, turns on sensitive
    validate              rejects bad parameters, then anything declared twice
    run.rs       step     does and records the work:
      check               finds what differs
      apply               changes it, unless --check
      state               reads the properties for Lua
  engine/handle.rs        returns them with the methods, such as reload; calling one is a step too
engine/queue.rs           runs the on_change callbacks
engine/output.rs          the line printed for each resource; masks secrets in the report
```

The engine knows a resource only as a `Kind` (its name, methods and the schemas of its parameters
and handle) and an `Instance` (one declaration). `Kind::of` makes the first from a Rust type, and
every `Resource` is an `Instance`. Documentation and editor types are made from the `Kind`.

A module's resource is a Lua function, run by `engine/module.rs`: it checks the parameters against
the module's `Params` type, then calls the function, which declares other resources in the normal
way. `Run::within` records what they are part of, and `Bases` decides whether a relative path starts
at the project or at a module, from the file that the call is in.

`Modules` in `project.rs` has what `Caravel.toml` lists. Nothing is read or downloaded until a module
is opened. One from git is a folder in the cache, named after its commit, and messages call its files
`motd@v1.0.0/Banner.cvl`.

Resources are applied straight away, in the order of the manifest. The first failure stops
the run. `Run` in `engine/run.rs` is the one place for this: `begin` refuses to start another step
after a failure, `step` carries one out and adds it to the report, and `stop` ends the run.

## Adding a resource

1. Write `src/resource/<name>.rs`. `file_line.rs` is a small one to start from. Doc comments
   on the struct and its fields are the user documentation.
2. Add it to `pub mod` and `each_resource!` in `src/resource/mod.rs`.
3. Run `cargo run --example gendocs`, add the new page to `docs/src/SUMMARY.md`, and add the
   resource to `docs/src/guide/resources.md`.
4. Add tests, as below.

What to keep to:

- `check` changes nothing. `apply` makes the changes `check` found. Running twice changes
  nothing the second time.
- Something missing in check mode may be what an earlier resource would create. Pass what you
  look for through `ctx.need(...)`, which fails only if it could not be, or ask
  `ctx.may_be_supplied()`.
- Look in `common.rs` before writing a helper: it finds users and groups, checks names, paths and
  modes, and `tool` starts a program with a fixed `PATH` and language.
- A resource that can show or record what it holds has a `sensitive` field. The engine turns
  it on when a declaration holds a secret, but hiding things is up to the resource.
- One that creates files builds a `File` and calls its `check` and `apply`, and accepts
  `owner`, `group` and `mode`. `validate` is not run on that `File`, so check what comes from
  the user first, with `check_path` and `check_permissions`. With several files, `check_as_item`
  marks the changes of each with its path.
- What cannot work on a system fails with a message that says what it needs.

## Tests

| Where | For |
|---|---|
| In the module | Parsing and other logic that needs no system |
| `tests/apply.rs`, `tests/directory.rs` | Manifests run through the library, in a temporary directory |
| `tests/cli.rs`, `tests/secrets.rs` | The commands |
| `tests/e2e_*.rs` | Whole projects run with the real binary |
| `tests/docs.rs` | Generated files are current, and the examples in the docs are valid |
| `tests/distro/*.sh` | Anything that needs root, packages or systemd, on every supported Linux. A new script needs a line in `run.sh` |
