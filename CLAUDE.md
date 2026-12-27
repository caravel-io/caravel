# Caravel

## Working rules

- **Ask, don't assume.**
- Keep this file up to date. Keep "Vision" (owner said it), "Proposals" (not agreed) and
  "Decisions" separate.
- **Keep things simple.** Easy maintenance is a goal; prefer the smallest design that works.
- The project is very early. Everything may be changed. Nobody uses it yet, so no code for
  backwards compatibility, or for older versions of Caravel, until much later (owner, 2026-12-26).
- Current focus: the client core loop.
- This file lives at the root of the `caravel` repo and is the copy to update. The
  `CLAUDE.md` one level up only imports it. Paths here are relative to this repo.
- Commit locally at milestones. Do not push unless asked.
- Commit as the owner (the identity in the repo's git config), with no agent author or
  co-author lines.

## Vision (from the owner)

A personal project by the owner and Patrick Mollman.

A configuration management product like Puppet and Ansible. Resources ("modules")
are written in Rust and driven from Lua. Composable: use only the parts you want.

- **caravel**: installed on each managed server; the core of the project.
  - `caravel apply <manifest.lua>`: one-off run, like an Ansible playbook.
  - `caravel agent run`, with the settings in `/etc/caravel/config.toml`: long-running,
    enforces state. The config sets the manifest and how to reach other
    services. Scheduled auto-apply is optional.
  - Collects system facts and can ship facts and reports to the inventory on each run.
- **caravel-inventory**: receives facts and reports; reporting. Read-only.
- **caravel-server**: optional orchestration (like Puppet Enterprise / Ansible
  Automation Platform). Runs the CA; remote execution over the agent's connection
  (WebSocket or HTTP polling, TBD). All traffic is mutual TLS.
- Open: whether server and inventory are one service. Users should be able to run a
  read-only inventory without enabling orchestration.

### Lua API intent

The original sketch. Where it differs from Decisions below, Decisions win.

```lua
for i = 1, 10 do
  caravel.core.File{ensure = file, path = "/tmp/file" .. i .. ".txt", content = "hello world\n"}
end

local sshd = caravel.core.File{path = "/etc/ssh/sshd_config"}
print(sshd.owner)  -- an existing resource's properties are readable, managed or not
```

## Repositories

This repo sits beside the others in a project directory that is not itself a repo.

| Path | What it is |
|---|---|
| `.` | The new code. One crate: library plus the `caravel` binary. Pushed to `caravel-io/caravel`, public since 2026-12-25. `lcrownover/caravel` is the old location |
| `../fact-rs/` | Fact gathering, at `caravel-io/fact-rs`. Published on crates.io for anyone to use, and Caravel uses that release; may be changed during Caravel work |
| `../caravel.nvim/` | The Neovim plugin, at `caravel-io/caravel.nvim` (public, Apache-2.0). It has no definitions of its own: it runs `caravel editor types [--docs]`, so changing that command can break it (`tests/cli.rs` checks it) |
| `../archive/caravel-archive/` | Previous workspace (`caravel-io/caravel`): server, CA, mTLS, module registry. Owner intends to discard it |
| `../archive/caravel_export_poc/` | Earlier plugin macro; superseded |

## Current state (2026-12-25)

`caravel apply <file.cvl|directory> [--check] [--diff] [--verbose] [--output json] [--report <path>]`; see "CLI design".

- Resources: `File`, `FileLine`, `Exec`, `Package`, `Service`, `Group`, `User`,
  `AuthorizedKey`, `PackageRepo`, `Timer`, `Cron`, `Mount`, `Sysctl`, `Archive`, `GitRepo`, including the module review's bug fixes
  and "add now" items, `on_change`, and service `restart`/`reload`.
- Layout, how a run works, how to add a resource and where tests go:
  `docs/dev/ARCHITECTURE.md`. Keep it current.
- No `unsafe`, and no `unwrap`, `expect` or panics outside tests; lints enforce it. Print with
  `say!`, `complain!` and `output::data` (`src/output.rs`), as `println!` panics when the
  reader has gone.
- Architecture reviews (2026-12-25 and 2026-12-26) were carried out in full except, on purpose:
  changes are still matched by property name, `Package` may refresh the index in `check`
  (documented on the trait), `hex` and `uuid` stay, and `owner`, `group` and `mode` are repeated
  in each resource, as serde cannot share fields and refuse unknown ones too.
- Every step of a run goes through `Run` in `src/engine/run.rs`, and what resources share is in
  `src/resource/common.rs`. Look there before writing a helper.
- A new resource is added to `each_resource!` in `src/resource/mod.rs`. Its doc comments are
  the documentation: run `cargo run --example gendocs`, which writes the reference pages,
  the skill's resource section and `types/caravel.d.luau`. `tests/docs.rs` enforces this.
- Docs book in `docs/`; `.github/workflows/ci.yml` tests and publishes to GitHub Pages
  (https://caravel-io.github.io/caravel/).
- Tests: `cargo test` (no root), `tests/distro/run.sh` (Docker; see "Testing").
- `samples/`: manifests in different styles for review; `samples/docker.sh` runs them.
- Projects work (see below), and so does the agent. Not there yet: `caravel apply` of a git address
  (modules, and the code of the agent, can come from one).

Known limits: SELinux handling is untested.

fact-rs 0.2 (typed facts, warnings, native collection) fixed the problems an
earlier review found. Caravel must stay loosely coupled to it (owner, 2026-12-26): no code
names a field's Rust type, and the types, docs and tables come from its schema, so a change there
only needs a new version in `Cargo.toml` and `gendocs`. fact-rs 0.3.0 makes ten common facts, such
as `network.hostname`, always available. Custom facts (decided by the owner): files in
`/etc/caravel/facts.d` add top-level facts (`facts.pp_role`); a file setting a built-in
name is ignored with a warning; an unknown top-level fact reads as `nil`. Windows does not
check who can change those files: add that before running custom facts there. `disks` and
`cpu.sockets` are not there on macOS and Windows yet, which is silent (fact-rs 0.3.1).

## Decisions (2026-12-25)

**Execution and API**
- Resources are applied immediately, in file order. No compiled catalog.
- Every declaration manages its resource. `ensure` values: File takes `"present"` (default),
  `"directory"` or `"absent"`; Package takes `"present"` (default), `"absent"` or `"latest"`;
  Service takes `"running"` or `"stopped"`. There is no
  read-only lookup. A bare `Service{name=...}` changes nothing (running/enable are only
  enforced when set).
- Capitalised names (`caravel.core.File`), string `ensure`.
- Unknown fields, undefined variables and declaring a resource twice are errors.
- The first failure stops the run. Check mode exists from the start.
- **Let the OS decide what is valid** (owner, 2026-12-25). Do not refuse what a newer version
  may support; ask the system's own tool, or pass the value on. Refuse only for a good reason,
  such as safety or the system silently doing something else, and only where it applies.
- `Exec` runs every time unless `creates`, `unless` or `onlyif` says to skip.
- Luau. Manifests are `*.cvl`; editor highlighting will come from a small plugin.
- First resources: File, Exec, Package, Service. Debian/Ubuntu and RHEL families.

**Output** (owner, 2026-12-26; `src/engine/output.rs`)
- One line per change: `changed: Package nginx (installed)`. The status is a word of the report,
  in lowercase and not aligned; the owner tried verbs in a column, as cargo has, and did not like
  them. `--verbose` adds what is unchanged, and where each resource is declared.
- At most 120 characters on a terminal, except errors. Never shortened in a pipe or a file, so
  that people can grep it. For the same reason: ASCII only, the status comes first, and
  failures go to standard output with the rest of the run.
- Colours, unless `--no-color`, `NO_COLOR` or no terminal. `--output json` prints the run report.
- A mistake in a manifest is one line, `init.cvl:3: undefined variable 'x'`, without a traceback.
- No warnings or errors unless something is really wrong. What a system does not support is
  silent, in fact-rs too.

**Reports**
- Terminal output plus `--report <path>` JSON (`docs/src/reference/report.md`).
- File content is recorded as SHA-256 only; text diffs appear only on screen with `--diff`.

**Code sources** (client; a file and a directory are implemented)
1. A file, run directly.
2. A directory with `Caravel.toml` or `init.cvl`, allowing imports. The common case.
3. A git URL: clone, then as 2.
4. `caravel-server::config-code`: code stored on the server. Set aside for now.

**Server** (not started)
- One `caravel-server` binary for inventory and orchestration; feature toggles maybe later.
- Its settings should follow the same rule as those of the client: see "CLI design".

**Project**
- Linux first; Windows and macOS later. Push mode and SSH bootstrap are set aside.
- `caravel/` is Apache-2.0. fact-rs stays a separate repo, used as a
  crates.io dependency. To try unpublished fact-rs changes, build with
  `cargo --config 'patch.crates-io.fact-rs.path="../fact-rs"' ...`, and do not commit the
  `Cargo.lock` change; publish fact-rs before Caravel relies on them.
- Ship AI tooling: the skill in `skills/`, also printed by `caravel ai skill`.

## Module decisions (after `docs/dev/MODULE_REVIEW.md`)

- Plan approved: fix the review's bugs, then its "add now" items.
- Exec: default timeout 300 s; fixed PATH, HOME and locale.
- Package: follow Puppet/Ansible on removals (the native tool may remove other packages).
- File: links are `ensure = "link"` with `target`, not a separate resource. When an earlier
  step might supply something missing, check mode says "would change".
- Version pins may downgrade; index refresh is opt-in; `latest` on a held package fails;
  lists use `names`; a service dying on start fails; guard exit 126/127 fails; line
  editing comes later; File under another user's directory is only documented.

**Next core resources (owner agreed to all of these, 2026-12-25), in this order**
1. Improvements: `Exec` `user` (built: `setpriv`, so Linux only; applies to the guards too);
   recursive directories for `File` (reverses the review's "skip"): `ensure = "directory"`
   with a `source` folder. Files not in the source are left alone unless `purge = true`. One
   `mode`, as in Puppet: `0644` gives files `0644` and directories `0755`. Both built. No
   `recurse` parameter: a source folder can only mean copying it (proposed to the owner,
   2026-12-25). The name is free for applying owner and mode to what is already there.
   Declaring a file that a purge would delete is an error; `.age` files in a folder too.
2. `Group` and `User` (built, `src/resource/account.rs`; owner agreed 2026-12-25 that homes are
   kept unless `remove_home`, and `groups` only adds unless exact, named `exact_groups` by
   the agent; `password` takes a hash, as in Puppet, and the user encrypts it themselves),
   `FileLine` (built; `line` and `match`; several different matches is an error, agreed;
   `before`/`after` place a line that has to be added), `AuthorizedKey` (built; `path` for the owner's `/etc/ssh/keys`; the
   user owns the file unless `owner` is set, by the owner's decision, so root-only keys need
   `owner = "root"`; `exact` removes the rest), `PackageRepo` (built;
   the owner wants keys from a URL: https only, downloaded once; `key_fingerprint` pins
   one, as Puppet and Ansible do, and replaced `key_sha256`; a key
   or `unsigned = true` is required; changing it refreshes that index, and is undone if that
   fails).
3. `Timer` (built, `src/resource/timer.rs`; systemd: `name`, `command`, `schedule` as in
   `OnCalendar`, `user`; owner agreed 2026-12-25 that a missed run is only made up for with
   `persistent = true`, and that it has a `run` method. Chosen while building: `run` waits
   for the command, a command holding a secret is refused, as every user can read units, and
   so is the name of a unit from a package), `Cron` (built, `src/resource/cron.rs`; owner
   agreed 2026-12-25 to one file per job in `/etc/cron.d`, and an error naming the package
   if cron is missing. The installed cron decides which schedules are valid; Caravel only checks the
   number of fields and plain numbers. No `owner`, as cron wants root),
   `Mount` (built, `src/resource/mount.rs`; owner agreed 2026-12-25 that `options` is only
   compared with `/etc/fstab`, never with the live options, and that the directory is
   declared with `File`. `ensure` is `mounted`, `unmounted` or `absent`; it mounts before
   writing the line, and never forces an unmount), `Sysctl` (built,
   `src/resource/sysctl.rs`; one file per setting in `/etc/sysctl.d`, and a value the kernel
   changes, such as `0x10` to `16`, is an error), `Archive` (built,
   `src/resource/archive.rs`; owner agreed 2026-12-25 that the folder belongs to the archive
   and is replaced as a whole, that a folder with other files is an error, and that `sha256`
   is optional. It notes what it unpacked in `.caravel-archive`. No `mode`, as one mode for
   all files would break programs), `GitRepo` (built, `src/resource/git_repo.rs`; owner agreed
   2026-12-25 that a branch follows the server on every run, and that edits and unpushed
   commits are an error unless `force`. Chosen while building: git runs as `owner`, so there
   is no `group` or `mode`. `ssh_key`, `shallow` and `submodules` agreed the same day, the last
   two as separate options that are off by default). That was the last of the list.
- Primitive building blocks only: nothing for one application, and no firewall resource.
- Any resource that creates a file accepts `owner`, `group` and `mode`, meaning the same as on
  `File`, with defaults that suit it (owner agreed, 2026-12-25). It does not take the rest of
  `File`'s parameters. Build it on `File`, as `AuthorizedKey` is.
- Anything that writes to a declared path must go through `src/place.rs`, which refuses
  symlinks another user could have made in its directories (audit finding F1, fixed).

**Restart/reload (agreed)**
- Every resource is declared the same way; its handle holds its properties and actions.
  No separate name-only reference.
- Service actions `restart` and `reload`: `svc.restart()` runs immediately, each call.
- `on_change = svc.reload` (or a function, or a list) on another resource runs once at
  the end of the run.
- `Exec` has a `run` method, and `manual = true` stops it running where it is declared (owner's
  idea, 2026-12-25; the name `manual` is not confirmed). Guards still apply.
- A method that changes something triggers its resource's own `on_change`, so actions chain.
  A callback queued again by another callback runs again, but never because of itself.
- Parameters are documented in two groups: the resource's own and **metaparameters**, shared
  by all or most resources (`MetaParams`, or a field marked `x-meta` such as `sensitive`).
- `reload_if` / `restart_if` take a list of booleans, acting if any is true:
  `reload_if = {conf.changed, conf.owner ~= "lcrown"}`.
- `restart` and `reload` never start a stopped service; `ensure = "running"` does that.
- `ensure` keeps its name (not `state`).
- Service handles also get `masked`, `pid`, `description`, refreshed after actions.

## Docs site (approved)

`///` comments are the single source. `schemars` plus a small generator produce the
resource pages, the skill's resource reference and Luau type definitions. Guides are
edited directly in the same book. CI fails on undocumented fields, stale generated files or
rejected Lua examples. Hosted on GitHub Pages for now.

`site/` builds it with Astro Starlight, which replaced mdBook (owner, 2026-12-25).
`site/book.mjs` converts `docs/src` as it builds, so pages stay plain Markdown and
`SUMMARY.md` is the sidebar. `site/caravel-grammar.mjs` colours resources and parameters.
In `site/`: `npm ci`, then `npm run dev`, or `npm run build`, which fails on a broken link.

## Relative paths

Every relative path, in `require`, `source` or `template`, starts at the base of the project, even in
manifests in subdirectories. Never at the shell's working directory. The base is the nearest folder
with a `Caravel.toml`, at or above the manifest (owner agreed 2026-12-26, so that
`caravel apply hosts/web1.cvl` can use the whole project). Without one, it is the manifest's own
folder. A `Caravel.toml` further up must belong to root, the user or the owner of the manifest, as
anyone could leave one in `/tmp` (`find_base` in `src/project.rs`).

## Projects (built)

A directory with a `Caravel.toml`, which may be empty. `init.cvl` is optional (owner,
2026-12-26): a project may have a manifest for each host or role instead. `Caravel.toml` keys:
`manifest` (default `init.cvl`; renamed from `entrypoint`, owner, 2026-12-26), `caravel` (version
requirement), `[module]`, `[dependencies]` and `[secrets]`. `init` makes `files/` (copied as is),
`templates/` (kept apart, as copying a folder does not fill in templates; proposed to the owner
2026-12-25) and `data/`, each with a small example. Encrypted files go under `data/`.
`require("a/b")` loads `a/b.cvl` or `a/b/init.cvl` from the base only.

## Roles and profiles (agreed with the owner 2026-12-26)

A convention that Caravel does not enforce, described in `docs/src/guide/roles.md`; tutorials 2 and 3,
the skill and `samples/08_project` follow it.
- `manifests/profile/<name>.cvl` declares the resources, reads its own values from `data/`, requires the
  profiles it needs, and returns the handles others need.
- `manifests/role/<name>.cvl` only requires profiles. One role per host.
- A host applies the manifest of its role: `caravel apply manifests/role/web.cvl`, and later the
  `manifest` in the agent's configuration. An `init.cvl` that picks the role by a custom fact is
  optional (owner, 2026-12-26). CI runs `caravel validate manifests/role/*.cvl`.
- What is needed several times, or with parameters, is a module.

## One binary and distribution

Decided: one `caravel` binary for apply, agent, admin commands, LSP and module scaffolding;
`caravel-server` stays separate. First release targets Linux and macOS; Windows later.
Resources may stay Linux-only, but their definitions must build on macOS.

A `v*` tag runs `.github/workflows/release.yml`, which uses `scripts/package.sh`: cargo-zigbuild
and nfpm for Linux (glibc 2.28+), and a macOS runner for macOS, as fact-rs 0.2 will not
cross-compile (Apple frameworks). Started by hand, it does everything except publish. Runners are
free now that the repo is public. No builds for Intel Macs (owner, 2026-12-26). `install.sh` is the curl installer,
`scripts/homebrew.sh` renders a formula (no tap yet), `../caravel.nvim/` is the first
editor plugin (VS Code and Zed later, each in its own repository).
The packages hold no systemd unit, as `caravel agent install` writes it.
The crates.io name `caravel` is already held by the owner's repo.

## CLI design (agreed)

What you do with the project you are in is a verb: `init`, `validate`, `apply`. Groups are for one
specific thing, with verbs of their own. This replaced the group `project` (owner agreed 2026-12-26).
`caravel facts [name]` takes no verb. No placeholders for unbuilt commands.

- Built: `init [dir]`, `validate [paths]`, `apply <path>`, `facts [name]`,
  `module new-resource|add|update|build|docs`, `secrets init|keygen|edit|encrypt|decrypt|sync`,
  `agent install|status|once|pause|resume|run`, `editor types [--docs]`, `ai skill`.
- `init` makes a project or a module (`--module`), or adds what one does not have yet: CI (`--ci`) or
  the git hook (`--hook`). So there is no `ci` command. It asks plain questions, only on a terminal and
  only about what no option answers; no TUI and no environment variables. It never changes a file
  that exists. A project gets the starter files, a module only `Caravel.toml`.
- `validate` is the one check, for people, the hook and CI. It cannot tell which files are manifests,
  so it runs `init.cvl`, or those that are named instead. It also runs the examples in the project's own
  modules, and fails if their pages are out of date.
- `apply` needs a path, as it changes the machine.
- `new-resource`, as `module new Banner` sounded like a new module (owner, 2026-12-26).
- Planned: `agent enroll`, `command run <cmd> --targets --server`,
  `module publish`, `editor lsp`.
- The command group is `secrets`, plural (owner, 2026-12-25); the Lua function stays
  `caravel.secret("...")`, as it holds one value.
- `secrets encrypt --string` and `secrets decrypt --string` both stay for now (owner, 2026-12-26).
- `validate` runs the manifest with this machine's facts by default, and with
  another host's when given `--facts <file>` (owner, 2026-12-25).
- The hook uses `validate --no-run`: running the manifest depends on this
  machine's facts, so `require("data/" .. hostname)` would block every commit on a laptop.
- A flag means the same everywhere (`--check`, `--config`, `--server`, `--targets`,
  `--facts-dir`). Commands that print information take `--output text|json`.
- **Settings of a machine go in `/etc/caravel/config.toml`, choices for one run are flags, and there are
  no `CARAVEL_*` variables** (owner agreed 2026-12-26). Variables cannot be seen on disk or changed while
  the agent runs, and `sudo` drops them. `--config FILE` names another file. The installer keeps its
  variables, and `NO_COLOR` is everyone's. `src/config.rs`.

## Documentation

`docs/src` is "The Caravel Book". `guide/` holds the tutorials and guide, edited directly,
with stubs for unbuilt features. The Lua basics are part of `guide/language.md`, and the
tutorials come after the guide (owner, 2026-12-25). `reference/` is generated by `cargo run --example gendocs`
from doc comments (resources, command line, facts, Caravel.toml, run report): do not edit it.
Update the guide when behaviour changes; `tests/docs.rs` checks every ```lua block.
The tutorials must suit a sysadmin at any level. Tutorials 1 to 3 build on each other, and 4, about
the agent, stands alone: after changing them, run them in a throwaway container. The owner wants
the guide to have people practise in a container (2026-12-26): the recipe is in `installation.md`.
fact-rs is now Apache-2.0.

## Data and secrets (built 2026-12-25; owner wants to see how it feels in testing)

User-facing description: `docs/src/guide/secrets.md`. Code: `src/secrets.rs`,
`src/cli/secrets.rs`, `tests/secrets.rs`.

- No Hiera layer: data is ordinary Lua.
- Redesigned after the security audit (owner agreed 2026-12-25): each value is encrypted
  directly to its readers' keys from `Caravel.toml`, with its file name inside. No per-file
  keys. `secrets.lock` only records readers, to spot what is out of date; it is not trusted.
  This replaced a per-file key kept in the lock, which could be forged. The price: longer
  values for widely shared files, and changing readers rewrites the data file.
- Adding a key to `Caravel.toml` is caught by review, helped by `sync` listing every reader.
  Keeping approved readers on each admin's machine was considered and left out for now.
- `caravel.encrypt`/`caravel.secret` are found with a small Luau tokenizer that refuses any
  use it does not understand, so nothing is silently left in plain text.
- `data/<host>.cvl` and `data/<host>/` belong to that host; `[secrets.shared]` for others.
- Commands: `secrets init|keygen|edit|encrypt|decrypt|sync`.
- Choices made while building, not yet confirmed by the owner: decrypted values are masked
  and make `File`/`Exec` sensitive; new files holding one default to `0600`; classic X25519
  keys (post-quantum ones are ~2,000 characters); `--key-file`.
- Not done: a server applying the same rules.
- Shared lists take patterns, `["web*"]` or `["*"]` (owner, 2026-12-26). Each value grows by very
  roughly 130 characters per host. If that gets too big: one key pair for the group, with its
  public key in `Caravel.toml`.
- `src/cli/scratch.rs` holds the decrypted file while it is edited, and deletes it on signals.

## Requested changes (not yet made)

- **`Package` should default to `refresh = true`** (owner, 2026-12-25, "i think"), noted
  by the docs session for whoever changes the code. To handle:
  - `ensure = "absent"` currently rejects `refresh = true`, so the default must not.
  - Check mode currently accepts an unknown package name when `refresh` is set
    (`src/resource/package.rs`); by default it would then never report a misspelling.
  - Then drop `refresh = true` from the tutorial, skill, samples and `examples/nginx.cvl`.

## Custom modules (agreed with the owner 2026-12-26; Luau ones are built)

The developer experience matters most: doc strings must be easy to write, and drive the docs,
hints and linting. Modules must look and feel like core, as `caravel.apache.VirtualHost`.
- Two kinds, the same to whoever uses them: Luau modules, which combine existing resources, and
  Rust ones, for what core cannot do. Luau first.
- A Rust module is a separate program, not a library: Rust has no stable ABI, a crash would take
  Caravel down, and loading a library needs `unsafe`. Its struct and `///` comments should be
  enough to generate all that Lua needs, with no wrapper written by hand.
- Modules are listed in `Caravel.toml`, much like dependencies in `Cargo.toml`: a path or a git
  address with a version. They need no `require`.
- Declaring something twice stays an error, also between modules. What several resources share
  goes in one of its own, such as `caravel.apache.Server`.
- `caravel-repository` could later hold Rust modules built for each platform. A lot of work.
- A Luau module declares its parameters as a Luau type with `---` comments (owner agreed).
- Built: `src/module/`, `src/engine/module.rs`, `caravel module`; guide in `docs/src/guide/modules.md`, whose example `tests/e2e_modules.rs` runs. Chosen while
  building, not confirmed by the owner: a file starting with a capital is a resource; what a
  resource returns needs a `Returns` type; relative paths in a module start at the module, and a
  parameter of type `Path` at the user's project; `path` may lead outside the project; the report
  has `within`, and does not count the module's resource itself.
- Git modules (agreed and built 2026-12-26): `src/module/git.rs`. Modules are listed in
  `[dependencies]`, which replaced `[modules]`. A repository that is a module says so with
  `[module] name = "..."` in its `Caravel.toml`; a module inside a project needs no file.
  `Caravel.lock` records the commit, only `module add` and `module update` change it, and a
  mismatch stops the run. Hosts download with `git` and the keys of whoever runs Caravel. A module
  may use another, but the project lists both.
- Chosen while building git modules, not confirmed by the owner: downloads are named after their
  commit and never cleaned up; `cache_dir` is only a setting; `http://` needs a `rev`; `editor
  types` downloads too; submodules are not fetched.
- A module needs no `init.cvl` (owner, 2026-12-26). Defaults that depend on the system go in
  `data/defaults.cvl` by convention; nothing looks them up by itself, unlike in Puppet.
- Next: the Rust kit. The workflows that `init` writes use the latest release, so they only work once a
  release has `caravel validate` (0.2.0).
- Once both work, the owner wants to be guided through writing a Luau module, then a harder one in
  Rust, typing everything in themselves from snippets.
- Hovering over a resource always shows, in this order (owner, 2026-12-26): a link to its hosted
  documentation, a summary, then the headers Parameters (with types), Examples and Details. `hover` in `src/docs.rs`
  builds it, so authors only write descriptions.
- `caravel module build <module>` writes a Markdown page per resource to the module's `docs/`, to
  commit. No HTML and no `Module.toml`: git hosts show Markdown, and `src/module/pages.rs` gets the
  link from the module's git remote and branch, only for pages already pushed. The owner did not
  want authors to have to host pages, and is open to requiring modules to be git repositories, as
  Go does (2026-12-26). A `path` module still works without git, but has no link.
- luau-lsp cannot describe a parameter's name inside `File{ ... }`, so caravel.nvim answers that
  hover itself, from the definitions.
- caravel.nvim runs `caravel editor types` in the project, and restarts luau-lsp when a saved
  module changes it.

## Agent mode (agreed with the owner 2026-12-26, built)

`src/agent.rs`, `src/cli/agent.rs`; guide in `docs/src/guide/agent.md`; `tests/distro/agent.sh`.
- Built before it (`src/state.rs`, `src/command.rs`): one run at a time and one that waits; an
  `on_change` that did not run is remembered by the resource that changed, not by what it calls, so
  functions work too, and the next run does it. `reload_if` is not remembered. The first signal to stop
  lets a package manager finish, the second does not, and hangups never count as the second.
- It runs every 30 minutes by default, configurable, with a `splay` setting for a random delay
  at the start.
- It applies the manifest it is configured with. With no manifest, or an empty one, it only reports,
  which is no failure. Every run writes a report, also one that could not begin (owner, 2026-12-26).
- Its settings come from `/etc/caravel/config.toml` only, not from arguments or variables (owner,
  2026-12-26). `manifest` is a path in the repository if there is a `[source]` with `git` and `branch`,
  and a normal path otherwise. Also `interval` and `splay`. Read again before every run.
- `agent pause [--for 2h] ["reason"]` makes it only check and report, until `agent resume` or the time
  is up. It has a file of its own under `/var/lib/caravel`, and is the only way: no `noop` setting
  (owner, 2026-12-26). This replaced "there is no report-only mode".
- If git cannot be reached, it applies the last code it downloaded, and `agent status` says so (owner).
- `agent install` takes no manifest (owner). `caravel apply` waits while another run is going.
  One may wait, and more get an error (owner). `--check` does not wait.
- `/etc/caravel/config.toml` is for the agent and `caravel apply` alike (owner).
- Code comes from a local directory or a git URL first; the server later.
- `agent status [--output json]` shows all of it in one place, and Caravel, not fact-rs, adds
  `facts.caravel`: `version`, and `manifest`, which is what the agent is set to apply, also after
  someone applies another by hand (owner, 2026-12-26). What a run applied is in its report.
- The owner's notes on Tutorial 4 (2026-12-26): examples use `/opt`, not `/srv`; `install` does not say
  what to do next; the starter `config.toml` is written like technical documentation, for a technical
  reader, in at most 80 columns, and leaves `[source]` to the docs.
- Suggested by the agent when the owner asked, not confirmed: the status has a line
  `source: <address>, main (3f1c2ab)`, only with a `[source]`, and no word "local" or "remote", as the
  address says it. A manifest that is set but does not exist is a failure, with the reason in the status.
- Chosen while building, not confirmed by the owner: all files are in `state_dir`, a new setting,
  and none in `/run`; `branch` defaults to `main`, and `splay` to nothing; `agent run` starts a
  process for each run, and starts itself anew when the program was replaced; it skips its turn if
  another run is going. Lock files are readable only by their owner, as whoever can open one could
  hold it, so the status looks at the process instead.

## Loose ends (2026-12-26)

- Open findings in `../security-audit/REPORT.md`, to check against the code first: S6 (partly
  fixed), S7, F2, F3, P1, R1 and the Lows. P2 to P5 are fixed.
- CI warns that some actions still target Node 20.
- Never tried: NFS and Windows shares in `Mount`, and anything since Timer on macOS.

## Templates (built 2026-12-25; owner chose Luau over MiniJinja)

`File{ template = "...", vars = {...} }`, exclusive with `content` and `source`.
`src/template.rs`; guide in `docs/src/guide/templates.md`. Requirement from the owner:
"changed" must mean a real change, so `pairs` (everywhere) and loops over `vars` go in key
order. Loops over tables built inside a template, or over `facts` maps, use Luau's stable
but unsorted order.

## Testing

`tests/e2e_*.rs` drive the real binary over temporary projects (`tests/common/mod.rs`):
data loading, templates, secrets, whole runs. Add a scenario there for each new feature.

Supported Linux (owner agreed 2026-12-25): RHEL 8 to 10 (tested on Rocky), Debian 12 and
13, Ubuntu 22.04, 24.04 and 26.04. `tests/distro/run.sh` runs the resources on all of them,
or on the images named. It builds once, on Rocky 8, so the binary needs glibc 2.28 like the
released one. **While working and before a push, run `tests/distro/run.sh newest`** (the newest of
each family). **Run all of them before a release** (owner, 2026-12-26), or when a change is about
something that differs between versions, such as systemd or a package manager. It is free, and
Actions minutes are not (owner, 2026-12-25). So `distros.yml` only runs when started by hand, on
one runner. `release.yml` tests the binaries it ships. Both also check that macOS
still compiles; pushes do not (owner, 2026-12-25), so run `cargo test` on a Mac now and then.

A feature that cannot work on a supported system must fail with a message saying what it
needs, with a test for that message.

Agreed for later: Rocky VMs, for SELinux and older kernels; macOS runners once the repo is
public (the oldest supported macOS is undecided); a Windows build job when the port starts,
as the code does not compile there yet.

## Tabled or deferred
- Getting code from the server (`caravel-server::`): set aside; client first.
- Module distribution beyond a path or git: see "Custom modules".
- Later idea: a CDK-style tool (`new module` scaffolds Rust, Lua stubs and docs; publishes;
  may act as an LSP server).
- Idea: a dedicated manifest extension (`.cvl`?) so the LSP only loads on Caravel files.

## Backlog (future; do not start)

- **Remote commands from the CLI**, for admins:
  `caravel command run 'whoami' --targets server1,server2 [--server caravel-server.example.org]`.
  With `--server`, the command is queued on the server for those targets, as if run from
  its web GUI. Without it, plain SSH is used.
  - Possibly the agent, CLI and developer tools are all the same `caravel` binary.
  - To settle later: how the admin authenticates to the server (agent certificates should
    not be enough to command other hosts) and where results are shown and recorded.

## Reporting requirement
Client actions must produce proper events. Design them with the future inventory upload
in mind, along the lines of Puppet's run reports.

## Proposals (not yet agreed)

### Code sources
- Git ref is a separate setting.
- Server codebases are directories under `<data_path>/code/<name>/`, filled by any means
  (git, rsync). Agents fetch an archive over mTLS, skipping it if the hash is unchanged.
  No upload API. The agent evaluates the code; the server does not. A host therefore
  receives data meant for other hosts, which affects the secrets design.

### Transport
Agent-initiated connections only; no listening port on the agent. HTTPS with mTLS:
POST reports, long-poll for jobs. WebSocket later if output streaming is needed.

### Enrolment and trust
Agent generates its own key and sends a CSR. Join token or manual signing; agent checks
the server CA fingerprint on first contact. Renewal and revocation required.
A server that distributes code is effectively root on every agent.

### Suggested order (steps 1 and 2 are built)
1. `apply` with File, Package, Service, Exec; check mode; structured run report.
2. Agent mode: TOML config, schedule, local and git sources, run lock.
3. Server: enrolment, facts and report ingestion, query API, then UI.
4. Orchestration: server codebases, remote jobs.
5. Third-party extensions.

### One key pair for mTLS and secrets? (owner's question, 2026-12-26)
Suggested: two keys, one enrolment. The agent makes both and one approval covers both. A TLS key
should be replaceable at each renewal, while replacing a secrets key means an admin re-encrypts
that host's data, and secrets must work without a server. To settle: how the public key gets from
the server into `Caravel.toml`, as a bad server could swap in its own.

## Not yet designed
Host groups and classification;
file and template sources; privilege model; protocol and version compatibility; report
retention and database; testing across distributions; packaging and installation.

## Open questions
1. Secrets: confirm the choices listed under "Data and secrets" after testing.
