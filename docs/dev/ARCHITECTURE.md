# How Caravel is put together

For people changing Caravel itself. What it does for users is in the book, `docs/src`.

## Where things are

| Path | What it does |
|---|---|
| `src/cli/` | The commands, and what they print |
| `src/project.rs` | Finds the manifest, `Caravel.toml`, and what `require` may load |
| `src/engine/` | Runs a manifest. `mod.rs` starts the run, `run.rs` holds its state; see below for the rest |
| `src/resource/` | One file per resource. `mod.rs` has the `Resource` trait, `common.rs` what they share. `purge.rs` compares what is declared with what a purge would delete. `file/` has the parts of `File` that copy a folder and download |
| `src/module/` | Reads modules and the Luau types that describe their resources. `git.rs` downloads them, `lock.rs` has the lock file, and `cache.rs` the folders with all downloads. `build.rs` compiles those in Rust, and `program.rs` runs them |
| `devkit/` | The crate `caravel-devkit`, for writing modules in Rust. Caravel uses it too, so what both need is there |
| `src/format.rs` | The style of `caravel fmt`: StyLua, and what it has no setting for |
| `src/luau.rs` | Splits Luau code into tokens, for modules and secrets |
| `src/template.rs`, `src/secrets.rs` | Templates; encrypted values and files |
| `src/secrets/access.rs` | The key of each data file, in its `caravel.unlock`, and encrypting it for others when `secrets.toml` changes |
| `src/secrets/names.rs` | The names and keys that `secrets.toml` can have, for the commands and for what is written by hand |
| `src/cli/secrets/readers.rs`, `settings.rs`, `keys.rs` | Who can read the secrets: each command changes `secrets.toml` and the files in one step |
| `devkit/src/command.rs` | The only way to run a program. The exception is the user's editor, in `src/cli/scratch.rs` |
| `devkit/src/place.rs` | The only way to reach a path that a manifest names, safe from other users' symlinks |
| `src/schema.rs` | Reads the JSON schemas of parameters, handles and settings |
| `src/report.rs` | The run report, and `Certain`, the error that no unknown value can explain |
| `src/config.rs` | The settings of the machine, in `/etc/caravel/config.toml` |
| `src/state.rs` | What is remembered between runs, and the lock that keeps two runs apart |
| `src/reports.rs` | The reports of earlier runs, for `caravel reports`. `apply` and the agent hand them over |
| `src/history.rs` | The old versions of files, for `caravel history`. `file.rs` hands them over just before it replaces or deletes something |
| `src/agent.rs` | The agent: when to run, which it does by starting `caravel agent once`. `agent/once.rs` is what such a run does, and `agent/memory.rs` what is remembered of it |
| `protocol/` | The crate `caravel-protocol`, with what Caravel and the server share. The server does not depend on Caravel itself, so what both need is there. Under Apache-2.0, and not on crates.io |
| `protocol/src/messages.rs` | What a host and the server say to each other, and the pre-shared key |
| `protocol/src/keys.rs` | What a private key, an access token and a pre-shared key look like. Modules, commands and `caravel secrets` all ask it |
| `protocol/src/report.rs` | The parts of a run report that the server reads too |
| `protocol/src/module.rs`, `package.rs`, `release.rs` | The names and the form of modules on a server, their code as one file, and the binaries in a release |
| `protocol/src/output.rs` | The only way to print, and to write files that are not a resource's |
| `protocol/src/download.rs` | Downloads, with what each system has |
| `protocol/src/address.rs`, `time.rs` | What is said about addresses, such as one with a password in it; dates and lengths of time, for people |
| `devkit/src/units.rs` | Reads sizes and lengths of time |
| `src/uplink/` | The connection to the server: joining, the identity of this host, sending reports |
| `server/` | `caravel-server`, a crate of its own; see below |
| `src/docs.rs` | The page of a resource, also for modules. `docs/luau.rs` has the editor types and what hovering shows, `docs/book.rs` generates the reference and the AI skills, and `docs/check.rs` is for tests of the docs |

## What `caravel apply` does

```
cli                       reads the options
engine/mod.rs    apply    opens the project, collects facts and prints the first line (`announce` in output.rs)
                 precheck runs the manifest once without checking or changing anything, see below
                 execute  prepares Lua (lua_env.rs, data.rs, attempt.rs) and runs the manifest
  for each caravel.core.X{...}:
  engine/declare.rs
    params.rs             takes out on_change, renders a template, turns on sensitive
    validate              rejects bad parameters
    resource/purge.rs     rejects what a purge would delete; exact lists are compared in declare.rs
    run.rs       step     does and records the work:
      check               finds what differs
      apply               changes it, unless --check
  engine/handle.rs        returns the handle: its methods, such as reload, where calling one is a step too,
                          and a Reader, which calls `state` or `read` when the code asks for a property
engine/get.rs             `get`: a handle for something that is not declared
engine/attempt.rs         caravel.try, around any of this
engine/reactions.rs       runs the on_change callbacks
engine/output.rs          the line printed for each resource; masks secrets in the report
```

**What a run is for** is one value, `Purpose` in `engine/mod.rs`: to apply, to check, the precheck, `caravel lint` and `caravel validate`, or an
example in the documentation. Ask its methods, such as `looks()` for whether the system is read at all, and add no option of your own.

**The precheck.** Before anything is changed, `precheck` runs the whole manifest as `caravel validate` does, with the facts and
secrets of this host. A mistake far down then stops the run before the first change. Once the code has used a property of a
resource, which is not known yet, only an error of the type `Certain` counts, such as one about a parameter that does not exist.
Errors are told apart by their type, never by their text.

**What a stopped run leaves.** `Reactions` in `engine/reactions.rs` has all that follows from a change, and writes down in two files what
did not happen yet. `Owed` has the resources whose `on_change` did not run. `Unsettled` has those that changed before a service that looks
at them in `restart_if` or `reload_if`, in case the run does not get to that service. `catch_up` in `declare.rs` then says in the next run
that there was a change.

**Handles** are read-only for Lua. Only `make_handle` and `perform` write to them. A handle holds only what the run did, such as what a command printed
(`x-kept` in the schema). `Reader` looks for all others each time that the code asks, so nothing goes stale. In a check, `Reader::is_open` decides what is not
known: once this declaration would change anything, all but what `stays`, and all of something that another one would change. `Pending` in `run.rs` has every entry that
would change something, and its `touches` is the only place that says whether a path is concerned.

**What validation cannot know.** Something else stands in for it, and there are four names to keep apart:

- `(secret)`, `MASK`: a text that would be a secret, as `caravel validate` does not read them. A document that is decoded from one is the
  table `unread` in `data.rs`, in which everything is the same table again.
- `(unknown)`, `UNKNOWN`: a text in a handle, as nobody looked at the system. `Kind::stand_ins` makes these by type, for the properties that
  a handle always has. The handles of modules in Luau get them too, for what `Returns` says and the module had no value for.
- `unread` in `declare.rs` and `handle.rs`: that one of the two is in the parameters, or which properties of a handle are stand-ins.
- `Unchecked`: the resource that takes the place of one that refused such parameters, or whose program cannot run here. It does nothing.

`Owed` and `Unsettled` above are not about this. They are about what did happen, and what must still follow from it.

**Code from the command line** has no file: `apply_code` runs it in `Project::here()`, under the name `-e`.

**Limits.** `run_watched` in `devkit/src/command.rs` lets a caller stop a command, which `download::run_limited` uses for disk space. A command
that prints more than `max_output` in `config.toml` is always stopped.

In Lua a resource is a table with `__call`, and with the function `with`: see `engine/defaults.rs`, which
adds the defaults to the parameters before the steps above. The editor types say it is a function that
also has `with`, as luau-lsp completes no parameters for a table that can be called.

The engine knows a resource only as a `Kind` (its name, methods and the schemas of its parameters
and handle) and an `Instance` (one declaration). `Kind::of` makes the first from a Rust type, and
every `Resource` is an `Instance`. Documentation and editor types are made from the `Kind`.

A module's resource is a Lua function, run by `engine/module.rs`: it checks the parameters against
the module's `Params` type, then calls the function, which declares other resources in the normal
way. `Run::within` records what they are part of, and `Bases` decides whether a relative path starts
at the project or at a module, from the file that the call is in.

A module's resource in Rust is an `Instance` too, `Declaration` in `module/program.rs`. Each step starts the
module's program, `main` of which is `Module::run` in `devkit/src/run.rs`: it reads one request from standard
input and writes one answer to standard output, both JSON (`devkit/src/protocol.rs`). Its `Kind` comes from
`artifacts/description.json`, which `caravel module build` writes, so only applying needs the program itself.
Binaries are never in git. `artifacts/built.json`, also ignored by git, says which ones were compiled here and from which
code. Cargo only looks at the time of files, so `Code::compile` in `build.rs` only accepts what cargo had already if it is the
program that is noted there for the same content of all files, and compiles anew otherwise. For a module from git, `module/release.rs` gets them from the release of its tag: `module add` downloads all and
writes their SHA-256 to `Caravel.lock`; a host downloads its own to `artifacts/<sha256>` in the cache. **Nothing may get
the path of a binary before its hash was compared.** Where the files are is an address with `{tag}` and `{file}`,
`artifacts` in `[module]`. From a `caravel-server`, `module/hosted.rs` gets them instead.
Parameters are checked by `module/types.rs`, as for Luau modules, so mistakes read the same; the program then
validates them. A change to the protocol needs a new `VERSION`, and every module must be built again.
`caravel-devkit` must be published before a version of Caravel that needs a new one.

`Modules` in `project.rs` has what `Caravel.toml` lists. Nothing is read or downloaded until a module
is opened. One from git is a folder in the cache, named after its commit, and messages call its files
`motd@v1.0.0/Banner.cvl`.

Resources are applied straight away, in the order of the manifest. The first failure stops
the run. `Run` in `engine/run.rs` is the one place for this: `begin` refuses to start another step
after a failure, `step` carries one out and adds it to the report, and `stop` ends the run.

**What failed** is a `Failure` in `engine/failure.rs`, whether a resource or the code did. `Run::fail` stops the code: while the failure is
there, no resource is declared, and the interrupt function in `execute` ends whatever Lua still does, also after a `pcall`. Only
`Run::take_failure` lets code run again. `Failure::to_lua` is the only place that makes what code gets to see of it, with secrets masked.

**`caravel.try`** is `engine/attempt.rs`. `attempt` does the three `Parts`, which are plain Rust functions, so that a run can have parts
that do not come from the manifest. It takes the failure of each part, prints it at once, and at the end fails anew with all of them, or
sets `Run::handled`. A run with something handled is a success, but it is not complete for `Unsettled` and the file history, as code was left
out. `on_failure` has its own `Declared`, so that the rules about purges and exact lists do not compare it with a `run` that ended halfway.
`rehearse` does the same while nothing is looked at: `run` succeeds there, and `on_failure` runs anyway, with a stand-in for the failure. What
code says with `error` or `assert` is `deliberate`, and no mistake to be found before a run. `Report::status` depends on `error` alone, so a
resource can be `failed` in a run that is not.

**`[events]`** in `Caravel.toml` is `engine/events.rs`. `Project::open` finds the manifests, so one that is not there is an error before the run.
`carry_out` in `engine/mod.rs` runs a `Job`: the code, or why it cannot run, and then `follow` runs the events in the same `Run`, each with a Lua of its
own from `execute`. Functions are known by their address, so `Reactions::start_afresh` forgets those of the Lua before. If the precheck finds
a mistake, `carry_out` runs a second time for the events alone. The failure is masked in between, as the second time has a `Session` of its
own. `Project::around` finds the project of a manifest that is not there. `caravel validate` runs the events once for each host with `run_events`.

**`caravel lint`** (`cli/lint.rs`) runs every file, each with a Lua of its own. `Report::loaded` has the files that `require` ran. What went wrong in a
file alone does not count if a run that succeeded required it. All of it runs with `Options::loose`: what depends on the host is no failure (`Run::counts`). A file with
a name that the code puts together (`Bases::puts_together`) gives a value that stands for everything (`data::unknown`), like the one for secrets.

**`caravel validate`** (`cli/validate.rs`) lints first. `find_hosts` then decides whose facts count, and `wanted` which manifest each host has. These run without `loose`, for several hosts at
once, so nothing in a run may be shared between threads.

## The server

Read [SERVER_SECURITY.md](SERVER_SECURITY.md) first. `caravel` has no web server, database or async
runtime: keep it so, and check with `cargo tree -p caravel`.

- `caravel agent run` starts `caravel agent connect`, which is all that talks to the server. A run only
  leaves its report in `outbox/` in the state folder, with `uplink::keep`.
- In `server/src`: `http.rs` has the port and its limits, `joining.rs` lets hosts in, `reports.rs` checks what
  they send, `db.rs` and the files in `db/` have every query, `cli.rs` the commands, `setup.rs` has `init`, `ca.rs` the
  certificates. The commands use the database directly, as the user of the service.
- `src/uplink/line.rs` and `server/src/online.rs` are the two ends of the connection that a host keeps open, a WebSocket. It has a thread of its own in
  `agent connect`, with `tungstenite`, which needs no async runtime. Commands and their output go over it. Reports do not depend
  on it. `caravel-server hosts` asks the service who is online, over a socket in the state folder.
- `web/` has the web GUI, on its own port: `mod.rs` has its addresses, sessions and the checks of every request, `pages.rs` what
  they look like, and `html.rs` the macro `html!`, the only way to make HTML. `accounts.rs` has passwords and the hashes of
  other secrets. `web/commands.rs` has the pages for commands on hosts, and `db/command_pages.rs` their queries, which read only as much as a page shows. What an admin does goes through a function in `db/` that takes a `By`, for the audit log.
- Commands on hosts: `protocol/src/commands.rs` is what everybody says to each other, and `protocol/src/follow.rs` watches a command and prints it, for `caravel-server command` and `caravel
  command` alike. In the server, `db/commands.rs` has every rule about who gets what, in SQL, and `let_out` there is the only place that lets a command out. `commands.rs` waits
  for something to send and answers laptops, and `online.rs` carries it to the hosts. On a host, `src/uplink/commands.rs` is the connection, and `src/commands.rs` the files and the process of each command, which is
  `caravel agent command ID`. The two only meet in the files, so either may die. `server/tests/e2e/commands.rs` attacks all of it, and `tests/distro/commands.sh` does so with systemd.
- `At` in `src/module/hosted.rs` is the server that `[server]` in `Caravel.toml` names, and `Named` the options `--server` and `--port` of every command that asks one.
- What `caravel validate` gets from the server is `src/uplink/facts.rs` on the one side, and `/v1/facts` in `http.rs` on the other.
- Rights of tokens and roles are one table, `rights.rs`: `Rights::may(action, on)` is the only place that decides,
  but for `let_out` in `db/commands.rs`, which checks again in the statement that gives a command to a host.
- `modules/` has the modules that the server keeps: `store.rs` is the folder with their files, `serve.rs` the requests, `sync.rs` gets
  releases of repositories that are followed, and `cli.rs` the commands. Their queries are in `db/modules.rs`. On the side of the hosts,
  `src/module/lock.rs` is `Caravel.lock`, for modules from git and from servers alike. `src/module/hosted.rs` has those of servers, `src/uplink/modules.rs` the requests, and `src/uplink/access.rs` chooses between the certificate of a host and a token.
- Versions of Caravel: `protocol/src/signed.rs` reads a signed release, and both sides use it. In the server, `releases.rs` has the commands, `installing.rs`
  what a host gets without having joined, `install.sh` the script for it, and `db/releases.rs` the queries. The files are in the folder of the modules.
  On the host, `src/upgrade.rs` is `caravel agent upgrade`, which somebody runs there or the server sends as a command. The agent starts itself anew once its program was replaced.
  `upgrade_self.rs` is how the server upgrades itself: both what the server does, which only asks for it, and what systemd then runs as root. `upgrade_hosts.rs` says which hosts can be upgraded, and how
  far that is. [RELEASING.md](RELEASING.md) has how a release is signed.
- The package is in `packaging/server`. The reference pages come from `cargo run --example gendocs_server`, and its manual pages from `genshare_server`.
- `server/tests/e2e.rs` and `e2e/hosting.rs` run both programs; `tests/distro/server.sh` installs the package.

## Adding a resource

1. Write `src/resource/<name>.rs`. `file_line.rs` is a small one to start from. Doc comments
   on the struct and its fields are the user documentation.
2. Add it to `pub mod` and `each_resource!` in `src/resource/mod.rs`.
3. Run `cargo run --example gendocs`, add the new page to `docs/src/SUMMARY.md`, and add the
   resource to `docs/src/guide/resources.md`.
4. Decide which of its parameters people may see with their values, on screen and in logs, and add it to the test
   `what_is_shown_was_decided_for_every_parameter` in `src/engine/output.rs`. `SHOWN` there has their names. Never one that can hold a
   password. Look at `details` and `what` too: they have the words for changes, such as `installed`.
5. Add tests, as below.

What to keep to:

- `check` changes nothing. `apply` makes the changes `check` found. Running twice changes
  nothing the second time.
- `writes` returns the files that it writes, so that declaring one that a purge would delete is an error before anything is changed.
  A resource that finds out later what it writes tells `ctx.files.claim`. A module in
  Rust has the same method, and its answer to `declare` has the paths, which `check_writes` in `src/module/program.rs` does not trust.
- `state` returns the `Handle`, a struct whose comments are the documentation. A property without a value is an `Option`, and a method is a
  field of type `Action`. `changed` is added to all of them. One that takes long to find, or can fail on its own, is of type `Asked<T>` and comes from `read`.
- `NAMED_BY` are the parameters that say which one it is, and `get_with` is what else a declaration needs to be valid, so that `get` can read one. `exists` says
  whether it is there. The devkit has the same names, and a module with `NAMED_BY` and without `exists` does not compile. In a check, every property is unknown once something would change, unless `stays` says that this one surely stays, and `looks_at` says which files the properties are read from.
- Something missing in check mode may be what an earlier resource would create. Pass what you
  look for through `ctx.need(...)`, which fails only if it could not be, or ask
  `ctx.may_be_supplied()`.
- Look in `common.rs`, and `devkit/src/common.rs`, before writing a helper: it finds users and groups, checks names, paths and
  modes, and `tool` starts a program with a fixed `PATH` and language.
- What refuses something is there too, so that all resources refuse the same: `refuse_foreign` for a file that Caravel did not make, `refuse_system` and `refuse_system_at`
  before anything deletes a folder or what is in it, and `refuse_secret_address` for an address with a secret in it. How a file with secrets is, `State` in
  `src/secrets/access.rs` says, for every command.
- A resource that can show or record what it holds has a `sensitive: Sensitive` field, which brings its
  documentation. The engine turns it on when a declaration holds a secret, and `File` and diffs then
  hide what they show. What the resource itself says goes through `self.sensitive.hide(...)`.
- One that changes a file without `File::check` tells `ctx.history` so itself, as `file_line.rs`
  does, with `keep` before the change and `manages`. `File` does the rest.
- One that creates files builds a `File` and calls its `check` and `apply`, and accepts
  `owner`, `group` and `mode`. `validate` is not run on that `File`, so check what comes from
  the user first, with `check_path` and `check_permissions`. With several files, `check_as_item`
  marks the changes of each with its path.
- A path that a resource creates must get the label that SELinux has for it. `File` does that. What makes
  files in another way calls `label` for one path, or `label_all` for a folder, which runs as the owner of
  the folder. What exists keeps its label.
- What cannot work on a system fails with a message that says what it needs.

## Tests

| Where | For |
|---|---|
| In the module | Parsing and other logic that needs no system |
| `tests/apply.rs`, `tests/directory.rs` | Manifests run through the library, in a temporary directory |
| `tests/cli.rs`, `tests/secrets.rs`, `tests/secrets_access.rs` | The commands; the last one tries to get access that nobody gave |
| `tests/e2e_*.rs` | Whole projects run with the real binary |
| `tests/e2e_rust_modules.rs` | A module in Rust, from `tests/rust_module`, compiled and run. Needs both musl targets: `rustup target add x86_64-unknown-linux-musl aarch64-unknown-linux-musl` |
| `tests/docs.rs` | Generated files are current, and the examples in the docs are valid |
| `tests/agreement.rs` | What is written in two places says the same in both, such as a default, a message in the docs, or the list of supported systems |
| `tests/distro/*.sh` | Anything that needs root, packages or systemd, on every supported Linux. A new script needs a line in `run.sh`. What they share is in `lib.sh` |
| `tests/distro/edge/*.sh` | One script for each resource: odd values, failures halfway, and what were bugs once. `run.sh` finds them itself |
| `tests/vm/selinux.sh` | What needs SELinux to be enforcing, which a container cannot do: in virtual machines with Rocky Linux 8, 9 and 10. It needs qemu. The other scripts in that folder run in the machine |
