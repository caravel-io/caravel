# Caravel

## Working rules

- **Ask, don't assume.**
- Keep this file up to date. Keep "Vision" (owner said it), "Proposals" (not agreed) and
  "Decisions" separate.
- **Keep things simple.** Easy maintenance is a goal; prefer the smallest design that works.
- The project is very early. Everything may be changed. Nobody uses it yet, so no code for
  backward compatibility, or for older versions of Caravel, until much later (owner, 2026-12-26).
- Current focus: 0.9.0 (2027-01-01) is on `main`, and counts as released once the owner has signed it. Next is 0.10.0, hosts managed by the server, on a branch of its own. The owner goes through the tutorials, and what they report comes first.
- This file lives at the root of the `caravel` repo and is the copy to update. The
  `CLAUDE.md` one level up only imports it. Paths here are relative to this repo.
- Commit locally at milestones. Do not push unless asked.
- `DEVLOG.md` has the name of each release and what was built for it, also what was taken out again (owner, 2026-12-31). Add to the next release as things are built. Nothing about security findings that
  are not released, and nothing from `../PRIVATE.md`.
- This repository is public. Plans that are not, and security findings that are open, go in `../PRIVATE.md`.
- `../TO-TEST.md` lists what only the owner can test, such as what needs a Mac or a real account. Test as much
  as possible yourself, add what you cannot, and take out what the owner has confirmed (owner, 2026-12-27).
- Examples are for sysadmins with servers that live long, such as backups (owner, 2026-12-27).
- American spelling everywhere, in docs, messages and code: `color`, `organize`, `practice`, `backward` (owner, 2026-12-28).
- All code that we show, in docs, samples and doc comments, is as `caravel fmt` writes it: every entry of a table has a line of its own, and the `=` of a resource's parameters
  are aligned (owner, 2026-12-28 to 2026-12-30). `tests/docs.rs` checks it. In running text, a resource may be on one line. The pages of the extras follow with the next version of their crate.
- The people in examples and tests are pirates, with names that are obviously examples (owner, 2026-12-31): `blackbeard` is the main one, `mary` the second, also as the other admin, `francis` the third, and `calico` only where a fourth is needed. Never `anne`, `jack` or `grace`, which were used before; `tests/docs.rs` checks it.
- Commit as the owner (the identity in the repo's git config), with no agent author or
  co-author lines.

## Vision (from the owner)

A personal project by the owner and Patrick Mollman.

A configuration management product like Puppet and Ansible. Resources ("modules")
are written in Rust and driven from Lua. Composable: use only the parts you want.

Who it is for (owner, 2026-12-27): people who maintain long-running servers and want the least possible friction in
managing them as code, above all those who know Puppet. It enforces the state again and again, and is fast. Containers
can be set up with it too, but are not the aim. Simple is better: "Package > File > Service" are what matters most.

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
  caravel.core.File{
    ensure  = file,
    path    = "/tmp/file" .. i .. ".txt",
    content = "hello world\n",
  }
end

local sshd = caravel.core.File{
  path = "/etc/ssh/sshd_config",
}
print(sshd.owner) -- an existing resource's properties are readable, managed or not
```

## Repositories

This repo sits beside the others in a project directory that is not itself a repo.

| Path | What it is |
|---|---|
| `.` | The new code, a workspace: `caravel` (library and binary), `devkit/` (the crate `caravel-devkit`, for modules in Rust, which Caravel itself uses for files, commands and `Sensitive`), `protocol/` (what Caravel and the server share) and `server/`. Pushed to `caravel-io/caravel`, public since 2026-12-25. `lcrownover/caravel` is the old location |
| `../fact-rs/` | Fact gathering, at `caravel-io/fact-rs`. Published on crates.io for anyone to use, and Caravel uses that release; may be changed during Caravel work |
| `../caravel.nvim/` | The Neovim plugin, at `caravel-io/caravel.nvim` (public, Apache-2.0). It has no definitions of its own: it runs `caravel editor types [--docs]`, so changing that command can break it (`tests/cli.rs` checks it) |
| `../caravel.zed/` | The extension for Zed, at `caravel-io/caravel.zed` (public, Apache-2.0). It also runs `caravel editor types [--docs]` |
| `../caravel-extras/` | Centrally managed modules for convenience, as `caravel.extras.NAME` (owner, 2026-12-27). All eight are built, and `tests/extras.sh` passes on every system. At `caravel-io/caravel-extras`, and on crates.io as `caravel-extras` (0.1.0, 2026-12-28) |

## Current state

`caravel apply <file.cvl|directory> [--check] [--diff] [--verbose] [--output json] [--report <path>]`; see "CLI design".

- Resources: `File`, `FileLine`, `Exec`, `Package`, `Service`, `Group`, `User`,
  `AuthorizedKey`, `PackageRepo`, `Timer`, `Cron`, `Mount`, `Sysctl`, `Archive`, `GitRepo`, including the module review's bug fixes
  and "add now" items, `on_change`, and service `restart`/`reload`.
- Layout, how a run works, how to add a resource and where tests go:
  `docs/dev/ARCHITECTURE.md`. Keep it current.
- Run programs through `devkit/src/command.rs`, which sets `PATH` for root and `HOME`. Printing writes out control
  characters.
- No `unsafe`, and no `unwrap`, `expect` or panics outside tests; lints enforce it. Print with
  `say!`, `complain!` and `output::data` (`protocol/src/output.rs`), as `println!` panics when the
  reader has gone.
- Architecture reviews (2026-12-25 and 2026-12-26) were carried out in full except, on purpose:
  changes are still matched by property name, `Package` may refresh the index in `check`
  (documented on the trait), `hex` and `uuid` stay, and `owner`, `group` and `mode` are repeated
  in each resource, as serde cannot share fields and refuse unknown ones too.
- `../reports/2026-12-31/review/` has the reviews before 0.9.0, of the architecture and of security. What the owner approved of them was carried out on the branch `0.9.0`. Earlier ones were carried out before 0.4.0 and for 0.8.0. Since then: a resource says in `writes` which
  files it writes; errors are told apart by type (`Certain`), never by text; what a run is for is `Purpose`; `state` returns the
  `Handle`. The crate with what `caravel` and `caravel-server` share is agreed for 0.5.0; see "Agreed, not built yet".
- **Duplication that can drift apart annoys the owner most** (2026-12-30). A number that both programs depend on goes in `caravel-protocol`. A list by hand of something that the code knows
  needs a test that compares the two. Before writing a check, a limit or a list, look for one that exists, and move it to where both can use it. What modules in Rust need too is in the devkit:
  sizes and lengths of time (`units.rs`), whole SSH keys (`ssh_key.rs`), the markers of `FileBlock` (`block.rs`), folders that nothing may delete (`refuse_system` in `common.rs`), and `File::edit` for a change to a
  file that something else owns.
- Every step of a run goes through `Run` in `src/engine/run.rs`, and what resources share is in
  `src/resource/common.rs`. Look there before writing a helper.
- A new resource is added to `each_resource!` in `src/resource/mod.rs`. Its doc comments are
  the documentation: run `cargo run --example gendocs`, which writes the reference pages,
  the skill's resource section and `types/caravel.d.luau`. `tests/docs.rs` enforces this.
- Docs book in `docs/`; `.github/workflows/ci.yml` tests them, and `pages.yml` publishes those of the latest release to GitHub Pages
  (https://caravel-io.github.io/caravel/).
- Tests: `cargo test` (no root), `tests/distro/run.sh` (Docker; see "Testing").
- `samples/`: manifests in different styles for review; `samples/docker.sh` runs them.
- Projects work (see below), and so does the agent. Not there yet: `caravel apply` of a git address
  (modules, and the code of the agent, can come from one).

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
  Service takes `"running"` or `"stopped"`. Only
  `File.get{ ... }` and the like read something without managing it (0.9.0). A bare `Service{name=...}` changes nothing (running/enable are only
  enforced when set).
- Capitalized names (`caravel.core.File`), string `ensure`.
- Unknown fields and undefined variables are errors. So is a `nil`, a table or a
  function in a backtick string, and a relative `source` that is not in the project.
- The first failure stops the run, apart from `on_failure` and `always` in `caravel.try`, also when a user causes it with a link at a managed path in their home
  (confirmed by the owner, 2026-12-27). Check mode exists from the start.
- `User` keeps `group` and `groups`, as in Ansible, with docs that say which is which; `members` on `Group` may come later (owner, 2026-12-29).
- Names of parameters (owner, 2026-12-29): a singular one takes one value, and sometimes a list too, as `name` of `Package` and `key` of `AuthorizedKey`. A plural
  one always takes a list.
- **Let the OS decide what is valid** (owner, 2026-12-25). Do not refuse what a newer version
  may support; ask the system's own tool, or pass the value on. Refuse only for a good reason,
  such as safety or the system silently doing something else, and only where it applies.
- `Exec` runs every time unless `creates`, `unless` or `onlyif` says to skip.
- Luau. Manifests are `*.cvl`; editor highlighting will come from a small plugin.
- First resources: File, Exec, Package, Service. Debian/Ubuntu and RHEL families.

**Output** (owner, 2026-12-26; `src/engine/output.rs`)
- The first line of a run is `applying init.cvl on web1 (Debian 13, caravel 0.5.0)`, or `checking ...`, before anything slow
  (owner, 2026-12-28). It is one plain line, so that it can go to a file; nothing is ever redrawn.
- Green is for what changed and for `applying`, blue for all of `--check`, red for failures. The word `valid` of `caravel validate` is green too (owner, 2026-12-30). **Yellow is only for warnings**
  (owner, 2026-12-28), so `skipped` is bold.
- One line per change: `changed: Package nginx (installed)`. The status is a word of the report,
  in lowercase and not aligned; the owner tried verbs in a column, as cargo has, and did not like
  them. `--verbose` adds what is unchanged, and where each resource is declared.
- At most 120 characters on a terminal, except errors. Never shortened in a pipe or a file, so
  that people can grep it. For the same reason: ASCII only, the status comes first, and
  failures go to standard output with the rest of the run.
- Colors, unless `--no-color`, `NO_COLOR` or no terminal. `--output json` prints the run report.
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

**Server** (owner, 2026-12-27; the proposal with his notes is `../reports/2026-12-27/answered/server.md`)
- One `caravel-server` program with a small CA of its own, SQLite (Postgres may come later, so keep the
  queries in one place), a web GUI made by the server, and its own CLI, on the server first. It is a second
  crate in this repository. Settings in `/etc/caravel/server.toml`, by the same rules as `config.toml`.
- **It must be hardened: consider security with every new feature.** It is root on the fleet, by design.
- A host that joined takes commands. This replaced "off until the host allows it". `orchestration = false`
  turns it off, for a host in its `config.toml`, or for the whole server. Later, the server also has hosts run a manifest from somewhere else,
  like a Bolt task.
- Joining: the host asks for a certificate, which waits in a queue until an admin approves it, in the CLI or
  the GUI. A pre-shared key skips the queue, so that hosts can be set up without a step on the server. The key
  is long, easy to change on the server, and of no importance to hosts that have joined.
- A host that joins with the key under a name that is taken goes to the queue, as it may be someone else.
- Commands and their output go over a WebSocket. Joining and reports are ordinary HTTPS requests.
- The certificate holds a random ID. A host remembers the hardware ID of its machine, and joins anew if that
  differs, as on a cloned disk (suggested by the agent, and not contradicted).
- In `config.toml`, `[server]` has `host` and `port`, no `url`.
- **Hosts are what the server manages** (owner, 2026-12-28): the word is "hosts" everywhere, never "targets", also as the option
  `--hosts`. A host joins, and its state is then `managed`.
- No setting for a proxy in front of the web GUI, nor for `X-Forwarded-For` (owner, 2026-12-28): the log of the proxy has the addresses.
- `caravel-server backup FILE` works while the server runs (owner, 2026-12-28): nothing may fail or wait for it. `vacuum into` copies the database, and
  only the deletion of files of modules waits, by `backup.lock`. Restoring is `tar`, as described in the book.
- Port 9140, as a nod to the 8140 of Puppet (owner, 2026-12-28), and 9141 for the GUI, chosen to be next to it.
- Runs by hand are reported too.
- The GUI listens normally, with a certificate that browsers warn about until the admin sets a `cert` and `key`.
  Later: ACME.
- It should feel fast.
- Later: groups of hosts by what they are, such as those with one version of PHP, to report on and to use as
  the target of a manifest.
- Commands do not say what to do "next" in their output.
- **Built (step 1, 2026-12-27)**: `init`, joining, reports, `hosts`, `psk`, `fingerprint`. Code in `server/`,
  `protocol/` and `src/uplink/`. Read `docs/dev/SERVER_SECURITY.md` before changing them, and keep it current.
  The choices to confirm are in `../reports/2026-12-27/server-step1.md`.
- The pre-shared key is `cvl1-<fingerprint of the CA>-<secret>`, always made by the server.
- `caravel agent connect` is the process that talks to the server. Runs only leave reports in `outbox/`.
- `caravel-server` commands use the database directly, after giving up root.
- **Built (2026-12-28)**: the audit log (`caravel-server audit`), admins and viewers (`admins`), the web GUI (`server/src/web/`,
  port 9141), and `caravel validate` with access tokens (`tokens`). Rules for each are in `SERVER_SECURITY.md`. Chosen while
  building, not confirmed by the owner: passwords of at least 15 characters, with scrypt; `admins add` makes an `admin` unless `--role viewer`;
  a session ends after 1 hour idle and 12 in all; viewers do not see the audit log, which is never shortened; admins can approve and refuse
  in the GUI, but not remove; the GUI is on by default, and its own certificate is not of the CA; `/v1/facts` is on the port of the
  hosts; tokens work for a year.
- **Access tokens belong to accounts** (owner, 2026-12-30), for 0.9.0: `tokens add NAME --user ACCOUNT`, or on one's own page in the web GUI. **`init` makes the first account, `admin`**, and prints the link to
  choose its password, so that a small setup needs no other (owner's idea). Code in `server/src/tokens.rs`, `db/tokens.rs` and `setup.rs`. The database has version 7. Chosen while building, not confirmed by
  the owner: without `--user`, a token is for `admin`; a token never may do more than its account, and a viewer can only have some that read facts; `admins reset` ends all tokens of the account; 100 for each;
  a later `init` does not make `admin` again. Tokens end when the account is removed, and not because somebody has not signed in for a while (owner).
- **Publishing by hand to the server is the main case** (owner, 2026-12-28): a private repository, no CI and no release. With a server it is the normal
  way, and comes first in `deploying-modules.md`. `tests/distro/publish.sh` tests it from this computer to the agent of a host; run it
  after `run.sh`, which makes its images.
- **Modules on the server are built (for 0.5.0)**: the owner's answers are in `../reports/2026-12-28/server-modules.md`. The server only stores
  files, `Caravel.lock` decides, a version is never replaced, and a removed one keeps its hashes. `server = "..."` and `tag` in
  `[dependencies]`. `caravel module publish`, `caravel-server modules show|add|remove|follow|unfollow|sync|verify|init`, `[modules]` with
  `folder` (can be NFS), `file_size` and `size`. Reports stay in SQLite (owner), which is refused on a network file system. Rights are one table of (action, scope),
  `server/src/rights.rs`, for tokens and roles alike, so that roles of one's own can come later; tokens get them by options (`--facts`,
  `--publish`). Chosen while building, not confirmed by the owner: the package is compressed JSON, not tar; the spelling `modules sync`; it
  takes the newest release first and then all newer ones; only `https://` and public repositories; the folder has a mark,
  `.caravel-modules`, and without it only modules stop; viewers see the page Modules; `module publish` refuses a tag that git has on another commit, and a file that holds an access token or the
  pre-shared key.
- **Every host that joined and every valid access token may download every module** (owner, 2026-12-29). Nobody else may, and there is no setting to open it. Publishing
  takes `--publish`.
- Not there: `agent leave`, replacing the CA, a second factor, ACME.
- **The open connection is built (for 0.6.0)**: `src/uplink/line.rs` and `server/src/online.rs`, a WebSocket at `/v1/connect` which now also carries commands. `hosts` and the
  page Hosts say `online` in place of when the host was last seen, and `agent status` says `connected`, or `connected for reports only` with the reason. Read "The open connection" in
  `SERVER_SECURITY.md` first. Chosen while building, not confirmed by the owner: a ping every 30 s, and gone after 75 s of silence; a new connection after a day; one for each identity,
  and the last one wins; up to 10 s of random delay after a restart of the server; who is online is only in memory, and the command line asks for it over `service.sock` in `state_dir`.
- **Commands on hosts are built** (for 0.6.0; branch `0.6.0-server`): `caravel-server command run|list|show|cancel`, and `caravel command` with a token from
  `tokens add NAME --command HOSTS`. The rules are in "Commands on hosts" in `SERVER_SECURITY.md`, the page for admins is `docs/src/server/commands.md`, and the code is listed in `ARCHITECTURE.md`. Attacks on every rule are in
  `server/tests/e2e/commands.rs` and `tests/distro/commands.sh`. The words of the owner are under 0.6.0 in the backlog. **Chosen while building, not confirmed by the owner, and each easy to change**:
  - The points at the end of that section: `--sensitive`; no text of commands in the web GUI; `unknown` instead of sending again; the name of the host in front of each line of `--stream`; 30 days for a
    token with `--command`; removing a token or a host stops what runs, while `orchestration = false` on a host only stops new ones; Ctrl+C only stops watching; signed commands later.
  - The exit status: 0 all succeeded, 3 one failed, 4 none failed but not all have a result, 1 not sent. `run` does not wait for hosts that are offline.
  - The question before it runs, also for one host if a pattern found it. Without a terminal, `--yes` is needed.
  - All limits, such as 10 minutes to wait, 5 minutes to run, 8 at once on a host, and 1 MB of each stream. What leaves the process group gets no signal, but after a stop nobody reads its output, so it ends when it prints.
  - The text goes to the shell in the environment, as `CARAVEL_COMMAND`, so that other users do not see it in `ps`. It is no setting.
  - The database has version 4, and one of an earlier version is not converted.
- `cargo test` covers all crates. `cargo run -p caravel-server --example gendocs_server` writes the reference of the
  server. Both have the version in `[workspace.package]`.

**Project**
- Linux first; Windows and macOS later. Push mode and SSH bootstrap are set aside.
- License (owner, 2026-12-28): everything on the host is Apache-2.0, which is `caravel`, `caravel-devkit`, `caravel-protocol`, extras, fact-rs and the
  editor plugin. `caravel-server` is AGPL-3.0-only, in `server/LICENSE`, and may be opened up later. So nothing may move from
  `server/` to the other crates without the owner's word, and code of others in `server/` needs a contributor agreement first.
- fact-rs stays a separate repo, used as a
  crates.io dependency. To try unpublished fact-rs changes, build with
  `cargo --config 'patch.crates-io.fact-rs.path="../fact-rs"' ...`, and do not commit the
  `Cargo.lock` change; publish fact-rs before Caravel relies on them.
- Ship AI tooling: the skills in `skills/`. `caravel ai skill` says which there are and how to use one, and `caravel ai skill manifest|agent|module|server` prints one
  (owner, 2026-12-29). Nothing installs them, as every assistant has another place for skills. The first is called `manifest`, and `agent` is a skill of
  its own, for whoever operates hosts and does not write code (owner, 2026-12-29); what is about operating a host goes there and not in `manifest`. The one about the server is written by hand from the guide, as nothing
  may come from the code in `server/`, and tests check every command in the skills. The one for modules has to take an AI from nothing to a release, and `gendocs` fills its marked sections from the starter
  files and the source of the devkit (`module_skill` in `src/docs/book.rs`), and `tests/e2e_rust_modules.rs` compiles its example.
- The starter files in `src/cli/starter/` have a comment on every part, and build without warnings. `new-resource` prints a link to the guide.
  The tutorial about Rust does not explain Rust, and publishing is optional in it (owner, 2026-12-28).

## Module decisions (after `docs/dev/MODULE_REVIEW.md`)

- Plan approved: fix the review's bugs, then its "add now" items.
- Exec: default timeout 300 s; fixed PATH, HOME and locale.
- Package: follow Puppet/Ansible on removals (the native tool may remove other packages).
- File: links are `ensure = "link"` with `target`, not a separate resource. When an earlier
  step might supply something missing, check mode says "would change".
- Version pins may downgrade; `latest` on a held package fails;
  several packages are a list as `name`, and several keys of `AuthorizedKey` one as `key` (owner, 2026-12-29); a service dying on start fails; guard exit 126/127 fails; line
  editing comes later; File under another user's directory is only documented.

**Next core resources (owner agreed to all of these, 2026-12-25), in this order**
1. Improvements: `Exec` `user` (built: `setpriv`, so Linux only; applies to the guards too);
   recursive directories for `File` (reverses the review's "skip"): `ensure = "directory"`
   with a `source` folder. Files not in the source are left alone unless `purge = true`. One
   `mode`, as in Puppet: `0644` gives files `0644` and directories `0755`. Both built. No
   `recurse` parameter: a source folder can only mean copying it (proposed to the owner,
   2026-12-25). The name is free for applying owner and mode to what is already there.
   Declaring a file that a purge would delete is an error; `.age` files in a folder too.
   - **`keep`** (owner, 2026-12-31; built for 0.9.0, `src/resource/purge.rs` and `file/folder.rs`): a list of what `purge` leaves alone, each absolute or relative to `path`. A folder stays with all that
     is in it. What is in it may be declared elsewhere, before or after, or not be from Caravel at all. No patterns. `purge` works without a `source` too, if there is a `keep`, and `keep = {}` empties the folder. A `nil` in the list cannot be told from an empty list in Lua: that is only documented, for consistency, and there is no other word for emptying (owner, 2027-01-01). With
     neither it is an error, so that a forgotten `source` does not delete everything.
   - **No `purge` or `keep` on anything but `File`** for now (owner, 2026-12-31). `exact` and `exact_groups` stay as they are.
   - Chosen while building, not confirmed by the owner: an entry with `..` is an error even if it stays in the folder; an entry that is a link, or behind one, is an error if that leads to something in
     the same folder that would be deleted; where `lint` read a property that is `nil` there, such as the `path` of an `AuthorizedKey`, it says nothing about a purge with `keep`, and a real run does.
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
   changes, such as `0x10` to `16`, is an error. The files begin with `zzz-caravel-` to be read after others, and those
   that set all interfaces come first), `Archive` (built,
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
- `File` takes an `https://` address as `source`, with an optional `sha256`, which `http://` needs (owner
  agreed 2026-12-27). With `sha256` only the content counts. Without, `state/downloads.json` in `state_dir`
  holds a hash of address and content, and either one changing downloads again. Check
  mode never downloads. What downloads share is in `src/resource/download.rs`.
- `FileBlock` and `IniSetting` were built and taken out again (owner, 2026-12-27): `File`, templates and
  `FileLine` are enough for core. Convenience modules go in `../caravel-extras/`, where the code of both
  waits to be moved to the devkit for modules in Rust.
- `Package` takes a `.deb` or `.rpm` file as `source`, beside `name` (owner, 2026-12-29): a path, a file of the project, or an address with an optional `sha256`, as in
  `File`. A path as `name` is an error. Name and version are read from the file, never from its name. Code in `src/resource/package/source.rs`. The version in the file wins, also over a
  newer one that is installed (owner, 2026-12-29). Chosen while building, not confirmed by the owner: with `absent`, `source` is not used; signatures are left to the
  system, and apt never looks at them; the same version with other content is not noticed; a private copy is installed, so that nobody can change it after the check.
- `Package` refreshes the index by default (owner, 2026-12-25): once per run before it installs
  something, and at most once an hour for `latest`, by the time of `state/package-index` in `state_dir`. A
  failed refresh is a warning. Check mode does not refresh, and an unknown name fails there unless there
  is no index. The owner agreed to this for now (2026-12-27).
- Without `mode`, a file gets the mode that Linux gives it, also if it holds a secret: nothing deviates from what
  people expect (owner, 2026-12-27). A decrypted secret in a file that every user can read gives a warning, which
  `mode = "0644"` silences. Later, the editor could warn of a secret in a `File`
  without a `mode`. A new owner ends the
  right of group and others to write. `--diff` skips files that not every user can read. (Chosen while fixing the
  audit's findings, not confirmed by the owner.)
- Anything that writes to a declared path must go through `src/place.rs`, which refuses
  symlinks another user could have made in its directories (audit finding F1, fixed).

- **SELinux** (built 2026-12-27, `src/resource/selinux.rs`; guide in `docs/src/guide/selinux.md`): `SelinuxLabel`,
  `SelinuxPort` and `SelinuxBoolean`. They fail where SELinux is off. A declaration always makes a rule of its own, and
  what is there is read from the files of the policy, as `semanage` is slow. `SelinuxLabel` puts rules for inner folders
  last, as the last rule that fits counts, and looks at all files on every run. No resource for the mode, policy modules,
  or `semanage fcontext -e`; the guide has an `Exec` for the first and the last. No AppArmor resource. Not confirmed by
  the owner: see `../reports/2026-12-27/selinux.md`. In 0.4.0 (owner, 2026-12-28). The agent and the server run as `unconfined_service_t`;
  there is no policy for Caravel itself.
- Whatever makes files outside `src/place.rs` and `devkit/src/file.rs`, such as a program that it runs, must call `label_all`
  afterward.

**File history and defaults** (built 2026-12-27; what the owner has to confirm is in
`../reports/2026-12-27/history-and-defaults.md`)
- **History**: `src/history.rs`, `src/cli/history.rs`; guide in `docs/src/guide/history.md`. `[history]` in `config.toml`
  has `age` (90d) and `size` (1GB). A version that cannot be kept is a warning, never a failure. Files that are `sensitive`
  are kept too, as only root can read them. Whatever replaces or deletes a file must call `ctx.history.keep` first; what goes
  through `File` does. Not for `Archive`, `GitRepo` and what a module in Rust writes, as its own program does that.
- **Defaults**: `caravel.core.File.with{ ... }` (`src/engine/defaults.rs`), for every resource, also those of modules.
  Tables and `on_change` are replaced, not merged, and a default cannot be taken away. Nothing applies to declarations
  elsewhere, as in Puppet. The editor types call a resource a function that also has `with`, as luau-lsp does not
  complete parameters for a table that can be called.

**Restart/reload (agreed)**
- Every resource is declared the same way; its handle holds its properties and actions.
  No separate name-only reference.
- Service actions `restart` and `reload`: `svc.restart()` runs immediately, each call.
- `on_change = svc.reload` (or a function, or a list) on another resource runs once at
  the end of the run.
- `Exec` has a `run` method, and `on_demand = true` stops it running where it is declared (owner's
  idea, 2026-12-25; the name is his choice, 2026-12-28). Guards still apply.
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
`SUMMARY.md` is the sidebar (owner, 2026-12-28): `#` is a topic with a sidebar of its own, which are Caravel and Caravel server, with a
switcher above it (the plugin `starlight-sidebar-topics`); `##` is a group, and `###` a group in that one, all collapsed but the first.
The reference has the core resources and the extras in groups of their own. `gendocs` writes both from the comments in the code: those of the
extras from the crate `caravel-extras`, to `docs/src/reference/extras/`. Run it after a new version of that crate. Everything about the server is in its topic, also its
reference, with its pages in `docs/src/server/`, one for each thing that an admin wants to do.
`site/caravel-grammar.mjs` colors resources and parameters.
In `site/`: `npm ci`, then `npm run dev`, or `npm run build`, which fails on a broken link.
The website has the book of every release from 0.4.0 on, with a choice of versions beside that of the colors (owner, 2026-12-29). `/caravel/` is always the latest, and older ones are in folders such as
`/caravel/v0.5.0/`, with a banner that links to the latest. `site/build-all.mjs` builds them all with the website code of the latest release, so a change there must still work with the older books.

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
requirement), `[module]`, `[dependencies]` and `[tags]`. `files/` is copied as is, and
`templates/` is kept apart, as copying a folder does not fill in templates (proposed to the owner
2026-12-25). Encrypted files go under `data/`.
`require("a/b")` loads `a/b.cvl` or `a/b/init.cvl` from the base only.

## Roles and profiles (agreed with the owner 2026-12-26)

A convention that Caravel does not enforce, described in `docs/src/guide/roles.md`; tutorials 2, 3 and 5
to 8, the skill and `samples/08_project` follow it.
- `manifests/profile/<name>.cvl` declares the resources, sets up one thing completely, and reads its own values from `data/`.
- **A profile does not require another profile** (owner, 2026-12-29; it did before). Only the role puts them together. What several profiles need is a module.
- `manifests/role/<name>.cvl` only requires profiles. One role per host.
- A host applies the manifest of its role: `caravel apply manifests/role/web.cvl`, and later the
  `manifest` in the agent's configuration. An `init.cvl` that picks the role by a custom fact is
  optional (owner, 2026-12-26). CI runs `caravel lint`.
- **What belongs where** (owner, 2026-12-31): a role is only a list of profiles. A profile is plain Caravel code that needs little or no data, or glues modules to their data. Software with settings that somebody should be
  able to change is a module, also if one profile uses it, as its parameters then are the documented list of settings. Only profiles look up data; a module gets parameters. So there is no `caravel.settings`, which was considered.
- The tutorials name each parameter, as in `port = host.grog_port`. Passing a whole table, `caravel.grog.Server(host.grog)`, is only in the guide (`data.md`), for software with very many settings. So that it needs no `or {}`,
  a resource that is given `nil` has no parameters, and `caravel.merge` skips `nil` (owner, 2026-12-31).

## One binary and distribution

Decided: one `caravel` binary for apply, agent, admin commands, LSP and module scaffolding;
`caravel-server` stays separate. **Releases are only for Linux for now** (owner, 2026-12-29): macOS was dropped, as it held up releases, and nobody uses it there.
The code still has to compile on macOS, which `distros.yml` checks, so that it can come back. Windows later.

A `v*` tag runs `.github/workflows/release.yml`, which uses `scripts/package.sh`: cargo-zigbuild
and nfpm for Linux (glibc 2.28+). Started by hand, it does everything except publish. Runners are
free now that the repo is public. `install.sh` is the curl installer,
`../caravel.nvim/` is the first
editor plugin (VS Code and Zed later, each in its own repository).
The packages hold no systemd unit, as `caravel agent install` writes it.
The crates.io name `caravel` is already held by the owner's repo.

## CLI design (agreed)

What you do with the project you are in is a verb: `init`, `lint`, `validate`, `apply`. Groups are for one
specific thing, with verbs of their own. This replaced the group `project` (owner agreed 2026-12-26).
`caravel facts [name]` takes no verb. No placeholders for unbuilt commands.

- Built: `init [dir]`, `lint [paths]`, `validate [paths]`, `apply <path>`, `facts [name]`, `reports [run]`,
  `module new-resource|add|outdated|update|build|test|publish|docs`, `secrets status|edit|encrypt|decrypt|share|unshare|rekey`,
  `secrets key create|show`, `secrets host add|remove|list`, `secrets admin add|remove|list`,
  `agent install|status|once|pause|resume|run|enroll|upgrade`, `history [PATH]`, `history restore HASH [PATH]`, `config edit|set|unset`, `editor types [--docs]`, `ai skill`.
- `init` makes a project or a module (`--module`), or adds what one does not have yet: CI (`--ci`) or
  the git hook (`--hook`). So there is no `ci` command. It asks plain questions, only on a terminal and
  only about what no option answers; no environment variables. One of several answers is picked with the arrow keys (owner, 2026-12-30;
  `src/cli/picker.rs`), and there is no other TUI. It never changes a file
  that exists. A module gets only `Caravel.toml` and `.gitattributes`.
  A project has three forms (owner, 2026-12-30): by default the empty folders `manifests/role`, `manifests/profile`, `data`, `files` and `templates`, each with a `.gitkeep`, as the structure is to be
  encouraged; `--example` fills them with a small example; `--bare` writes only `Caravel.toml` and `.gitattributes`, and asks nothing. An `init.cvl` at the base is only for simple projects, so `init` writes none.
- **`lint`, `validate` and `fmt`** (owner and Patrick, 2026-12-30), which replaced `validate` with flags such as `--no-run`, `--full`:
  - `lint` finds what is wrong on every host, and needs nothing. It is what the hook and CI run. It runs every `.cvl` file of the project (owner), or only those that are named. A file that another one requires only
    counts as a part of that one. Not run: the folders of the project's modules, and folders with a `Caravel.toml` of their own. It also runs the examples in the project's own modules, and fails if their pages are out of
    date. **It must not cause friction**: a file whose name the code puts together may be missing, and `error` and `assert` do not count, without any notes. No `caravel.data.host`: `require` is the one way to get data.
  - `validate` lints, and then checks that everything works on the hosts, each with its facts and the manifest that its agent applies, or else `init.cvl`. On a host whose agent applies something of the project: this host. Elsewhere,
    with `[server]` in `Caravel.toml`: all hosts of that server. Otherwise this machine. `--hosts` and `--server` always ask the server, and `--facts` is for people without one. If the server cannot be reached, it fails.
  - Its output is only a first line, mistakes and a last line, as there can be thousands of hosts. `--verbose` lists them (owner). At most 20 mistakes are shown (the agent's choice).
  - `fmt` formats a whole project, or the files that are named. **Built** for 0.9.0 (`src/format.rs`, `src/cli/fmt.rs`, `tests/e2e_fmt.rs`), on StyLua (MPL-2.0; the owner agreed), with no settings. Tables always expand, except a
    list of plain values, which stays on one line if it fits and is written that way (owner, 2026-12-30). Not touched: `{}`, types, and tables in a backtick string. Only parameters are aligned. StyLua drops a comment in some places, so all comments are compared, and a
    file that would lose one is refused. `-` reads the input, for editors. CI from `init --ci` runs `fmt --check`, and the hook does not (owner). caravel.nvim formats with it
    (owner). `tests/docs.rs` checks that all examples in the docs that parse are formatted.
- **`[server]` in `Caravel.toml`** (owner, 2026-12-30), with `host` and `port`, as in `config.toml`: the server of a project, and of a module, for `validate`, `command`, `module add` and `module publish`. `--server SERVER` and `--port`
  name another one, in all of these commands. Never `host:port` in one value, no `port` at the top level, and never `HOST` for the server in the help, as hosts are what it manages. In `[dependencies]`, `server` and `port` stay keys of the module.
- `config set KEY VALUE [KEY VALUE]...`, as `manifest` and `source.git` are only right together. A change that
  leaves a mistake in the file is refused, and comments stay. Only `manifest` and `[source]` that do not fit together yet give a warning instead, so that they
  can be set one by one, as in tutorial 4 (owner, 2026-12-29); a run of the agent still fails. Keys and types come from the schema of `Config`.
- Nobody copies facts to a laptop to check for one server (owner, 2026-12-28), so tutorials do not use `--facts`, and there is no list of
  systems to validate for. Seeing an error in the logs or on the server is a normal part of development.
- `validate --facts` takes files and folders. The CI files use
  `facts/` if it is there, with `validate`, and `lint` otherwise. No command says what to do next.
- `apply` needs a path, as it changes the machine, or code with `-e`/`--execute` (owner, 2026-12-28). That code belongs to the
  project of the current folder, and is called `-e` in messages and the report. Chosen while building: a `Caravel.toml` in that
  folder that belongs to neither root, the user nor the owner of the folder is refused, as nobody named the folder.
- `new-resource`, as `module new Banner` sounded like a new module (owner, 2026-12-26).
- Planned: `command run <cmd> --hosts --server`,
  `editor lsp`.
- The command group is `secrets`, plural (owner, 2026-12-25); the Lua function stays
  `caravel.secret("...")`, as it holds one value.
- `secrets encrypt --string` and `secrets decrypt --string` both stay for now (owner, 2026-12-26).
- In `lint` and `validate`, a property that a resource always has reads as `[]`, `(unknown)`, 1 or `false`, or as the parameter of its name, so
  that code needs no `or {}` (owner, 2026-12-28; the values are the agent's choice). What `(unknown)` ends up in is not checked, except for
  the names of parameters. In real runs, what is not optional must be there.
- A flag means the same everywhere (`--check`, `--config`, `--server`, `--hosts`,
  `--facts-dir`). Commands that print information take `--output text|json`.
- **Settings of a machine go in `/etc/caravel/config.toml`, choices for one run are flags, and there are
  no `CARAVEL_*` variables** (owner agreed 2026-12-26). Variables cannot be seen on disk or changed while
  the agent runs, and `sudo` drops them. `--config FILE` names another file. The installer keeps its
  variables, and `NO_COLOR` is everyone's. `src/config.rs`.

## Documentation

`docs/src` is "The Caravel Book". `guide/` and `server/` hold the tutorials and guide, edited directly,
with stubs for unbuilt features. The Lua basics are part of `guide/language.md`, and the
rest of the tutorials comes after the guide (owner, 2026-12-25). `reference/` is generated by `cargo run --example gendocs`
from doc comments (resources, command line, facts, Caravel.toml, run report): do not edit it.
Update the guide when behavior changes; `tests/docs.rs` checks every ```lua block.
**Nothing may be only in the reference**: `nothing_is_only_in_the_reference` in `tests/agreement.rs` and `server/tests/docs.rs` fails if a command, an option, a setting or a function is on no page of `guide/` or `server/`, where tutorials do not
count. Each page of the web GUI has a section in `server/web.md`. The pages in the group "Tech dives" (named by the owner, 2026-12-31) are articles: each has one problem, one idea worth telling, and real code and output, with an enticing
title. They do not sound like an ad, and have no part about weak points. Those of Caravel are in `guide/`: `life-of-a-resource.md`, `code-runs-twice.md`, `how-files-are-written.md`, `secrets-without-a-server.md`, `one-comment.md` and `modules-as-programs.md`. Those of the
server are in `server/`: `trusting-a-server.md`, `run-it-once.md`, `upgrade-that-tries-itself.md` and `search-box-that-runs-code.md`. Change them with the code that they describe.
**Three levels** (owner, 2026-12-31): tutorials, step by step; pages with everything that a user can do with a feature, so that nothing is undocumented; and "Tech dives", about what happens inside and why, with code examples.
A subject has at most one page in each, with no line of links at the top: links go in the text, where they are of use. "Tech dives" is a group near the bottom of each of the two topics, Caravel and Caravel server, and no topic of its own. It is for a sysadmin who has written
simple tools in Rust and a small Neovim plugin: assume the basics. It may say what was decided against. The plan is in `../reports/2026-12-31/docs-plan.md`.
**`docs/src/introduction.md` is finished** (owner, 2026-12-31): change it only if the owner asks for exactly that, or if a command, its output or its behavior changed, and then only that part. No other wording, no additions, no other tone: propose these to the owner instead.
The introduction is a read of about three minutes that leaves people thinking "that is awesome, and easy" (owner, 2026-12-31): one example with what it prints, what happens when somebody breaks it, then a few things worth showing off, each with a short example, and how to begin. No tables, and no list of everything. Its commands have no `sudo`, to keep them simple (owner); one sentence says that they are run as root. The facts convince, so it has no praise and nothing that
sounds like selling, also about speed. The top of `README.md` reads like an old manual: short statements and examples (owner, 2026-12-28). It makes no claims against other products, and not that Caravel is the only tool in Rust, as it is not. What differs from Puppet and Ansible is in `guide/other-tools.md`. The page about how Caravel was made with AI is in the backlog, and not in the book until then (owner, 2027-01-01). The owner writes it by hand, so no agent does. A page about the owner, who writes it, comes after 0.4.0; the start of it is in `../reports/2026-12-28/creator.md` (owner, 2026-12-28).
All of it, comparisons included, is technical documentation: say everything the subject needs, without condensing it,
shaping lists to a set number of items, or sounding like marketing (owner, 2026-12-27).
In a command, what readers have to fill in themselves is a placeholder in the block, such as `caravel secrets host add <hostname> <public key>`. The names of the pirates need none. The text around a block says what each part does, and not what to replace. This is so, as many only read the blocks (owner, 2026-12-31). What the page itself made or fixed,
such as a container called `web2`, stays as it is.
**Prose reads smoothly, like an explanation, and does not bark commands** (owner, 2026-12-31): an explanation does not end in a short order, such as "Leave that alone." or "Commit both.", but says it in the sentence before, as in "so it has to stay as it is"; and no paragraph begins with a bold order or label, such as "**Add it.**" or "**Mistakes.**", as that is too punchy and sounds like an AI. Write a whole sentence that says what
happens and why. Bold is for a new term, the name of a button, and a real warning.
In messages and docs, a file does not "say" things (owner, 2026-12-31): "the readers of data/web1.cvl do not match secrets.toml", and not "for others than secrets.toml says".
A heading, and the text of a link to it, has the word that somebody would search for: "Access to secrets", and not "Who can read what" (owner, 2026-12-31). The same goes for the titles of pages, which are never clever. Only the tech dives keep titles of their own. A link to a section of another page names both: "See the [Secrets] guide, under [Access to secrets]" (owner).
The tutorials must suit a sysadmin at any level. Tutorials 1 to 8 are one series, **The Caravel guide** (named by the owner, 2026-12-29). It is where people learn, so it gets the most
effort of all the docs. It is a group of its own right after "Getting started", open from the start, and begins with `caravel-guide.md`, which says what each part takes. It must need no other page first: explain the Lua where
it is used. 1 to 3
build one project, `tortuga` (owner, 2026-12-30), on one machine, 4 (the agent) also stands alone, and 5 to 8 take the project to several
containers on one Docker network. `tutorial-module.md`, `tutorial-rust-module.md`, `tutorial-checking.md` and `tutorial-ci.md` stand alone. The first two begin the
group "Modules", and the last two are the group "CI/CD"; there is no group "More tutorials" (owner, 2026-12-29). Explain, but do not over-explain, and show the manual
way before any script (owner, 2026-12-29): so tutorial 5 sets up two servers by hand, and only tutorial 6 has `tools/join.sh`. After changing
one, or a message it shows, run it again, and for the series all of it, in throwaway containers. The owner wants
the guide to have people practice in a container (2026-12-26): the recipe is in `installation.md`. The containers get
only what systemd needs, and not `--privileged`, which takes Docker 28 (owner, 2026-12-30).
fact-rs is now Apache-2.0.

## Data and secrets (built 2026-12-25, designed anew with the owner 2026-12-31)

User-facing description: `docs/src/guide/secrets.md`. Code: `src/secrets.rs`, `src/secrets/access.rs`,
`src/cli/secrets.rs`, `tests/secrets.rs`, `tests/secrets_access.rs`. The discussion is in `../reports/2026-12-31/secrets-design.md`.

- No Hiera layer: data is ordinary Lua.
- Each `require` of a file in `data/` runs it again and returns a new table, so that no profile changes the values of another (owner, 2026-12-31). Everything else runs once.
- **`data.unseal()`** (owner, 2026-12-31; `src/engine/sealed.rs`): every host can load every data file and use what is not encrypted in it. Secrets are closed objects until `unseal()`, which
  opens all in what this `require` returned, returns the same table, and fails on a host without access. Reading a closed one is a `Certain` error (owner), so `if data.password then` is one too, and `lint` finds a
  forgotten `unseal()`. Those in a list can be read, and using them is the error. Whatever goes through a table that may be from a data file uses `sealed::entries`, or it would miss them. Chosen
  while building: what `caravel.merge` returns has it too, and so has a single secret, for files that only return one; no value in a data file can be called `unseal`.
- An AI may run the commands that give access to secrets with `--yes`, after it showed the user the name and the key, and where the key is from, and the user agreed
  to exactly these (owner, 2026-12-29). The skill says so.
- Data functions (owner agreed 2026-12-27; `src/engine/data.rs`): `caravel.json`, `.yaml` and `.toml` with `encode`
  and `decode`, `.base64`, `.sha256`, `.read` for files of the project, and `.merge`. Their names are taken, so no
  module can have them. What is made from a secret counts as a secret. Chosen while building: `encode` writes several
  lines with sorted keys, `null` is left out, lists are replaced by `merge`.
- **The design** (owner, 2026-12-31, decided at the end of a long discussion; it replaced a `secrets.lock`, seals and "global" keys, so ignore older reports):
  - **Write access to the repository is the trust boundary** (owner): whoever can write can also decrypt, and encryption is only there so that values can be in source control. So nothing protects
    `secrets.toml` against whoever can write. Hosts only have read access; one sentence about that in the docs is enough.
  - Two kinds of keys: **admins**, who read everything, and **hosts**. The word is admin, never global.
  - `secrets.toml` has `[admins]`, `[files]` and `[hosts]`. Its first lines say that it is safe to commit, and so does the command that makes it. `[tags]` stays in `Caravel.toml`, as tags may be for more than secrets.
  - Messages name only the hosts that can read a file, as admins can read all (owner, 2026-12-31). `hosts_in` in `src/secrets.rs` is the one place for that. An admin is named when they are added or removed, and all of them are when it is not known who could read a file before. No secret is written in any file while a `rekey` is waiting (`needs_no_rekey`). This is for clarity only: whoever can write to the repository is root on all hosts, by design, so build nothing against somebody who slips in a key (owner, 2026-12-31).
  - Each data file has one key, for all its secrets. It is in the file itself, in `caravel.unlock{ key, hash }` at the top: `key` is encrypted for everybody who can read the file, and `hash` is of their public keys, to
    see what is out of date. A call and no comment (owner), and not in the returned table, which is data. The line grows by about 130 characters for each reader, which the owner finds fine for `data/common.cvl`.
  - `admin add|remove`, `host add|remove`, `share` and `unshare` do everything in one step: they show who gains or loses access, and ask. `rekey` is only for after a change by hand, and only in the reference, not in the tutorials.
  - A new reader changes no value. Without one, the file gets a new key, and the command lists the passwords to change. After a change by hand, nobody knows who was taken out, so `rekey` always makes a new key.
  - A file that no host can read is a warning and no error, as it may be for a host that is still to come (owner).
  - Tags only count in their own project. `project/tag`, as `@dba/web`, is only for the server, later. Secrets never use it.
- Settled while building, not confirmed by the owner: everything encrypted is plain `age` format, so `age` can open it without Caravel; a file with secrets can be renamed, as its key goes with it; `host remove` also takes the
  name out of the lists in `[files]`; `secrets edit` hides the call; a file that is new needs no private key to encrypt in; `lint` fails if git ignores `secrets.toml`.
- `caravel.encrypt`/`caravel.secret` are found with a small Luau tokenizer that refuses any
  use it does not understand, so nothing is silently left in plain text.
- **After a change of `secrets.toml` by hand** (owner, 2026-12-31): `edit`, `encrypt` and `encrypt --to` write nothing in any file while the readers of one do not match `secrets.toml`, and name `caravel secrets rekey`. Wrong
  names and a key under two names are errors, also in `lint`, by the same functions as in the commands (`src/secrets/names.rs`). A file in `[files]` that is not there is a warning. `host remove` names the tags that
  still list the host.
- Choices made while building, not yet confirmed by the owner: decrypted values are masked
  and make `File`/`Exec` sensitive; one key cannot have two names; only the public key goes to standard output; classic X25519
  keys (post-quantum ones are ~2,000 characters); `--key-file`.
- Not done: a server applying the same rules.
- `src/cli/scratch.rs` holds the decrypted file while it is edited, and deletes it on signals.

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
- Declaring something again is allowed, also between modules (owner, 2026-12-28): code runs from top to bottom like a
  playbook, and Caravel does not care about resources that flap if they are declared that way. What a `purge` or an `exact`
  list would delete is still an error.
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
- No module can be called `core`, `secret` or `encrypt`, and only the real `caravel-extras` can be called
  `extras` (owner, 2026-12-27). A folder with `[module] name = "extras"` is accepted, for work on it.
- A module needs no `init.cvl` (owner, 2026-12-26). Defaults that depend on the system go in
  `data/defaults.cvl` by convention; nothing looks them up by itself, unlike in Puppet.
- **Modules in Rust are built** (2026-12-27): `src/module/build.rs`, `src/module/program.rs`, `devkit/src/protocol.rs`. The
  binary is in the module's `artifacts/`, which git ignores apart from the text `description.json`. Linux ones use musl. One process per step, with JSON.
  Changed code that is not built is an error. Cargo goes by the time of files, so what it had already is only taken if `built.json` has it for the same content (`Code` in `build.rs`).
  A resource without `sensitive` refuses a secret. Page:
  `docs/src/guide/tutorial-rust-module.md`. The choices to confirm are in `../reports/2026-12-27/rust-kit.md`.
- `writes()` in the devkit (owner agreed 2026-12-28): a resource in Rust says which files it writes, and a purge that would delete one is an
  error, in `validate` too. The paths are data from a module, so `check_writes` limits them. Without `writes`, or where the binary cannot run,
  nothing is said. Chosen while building, not confirmed by the owner: a control character in a path is an error, and links are followed in a run.
- The crate was called `caravel-kit` until 2026-12-28; the owner finds `caravel-devkit` more descriptive.
- `sensitive` is a field of type `Sensitive`, and its documentation is in one place, `devkit/src/resource.rs`.
- `caravel-devkit` 0.1.0 is on crates.io (2026-12-28). Publish it before a Caravel that needs a new version of it.
- `rust-version` is the stable Rust that we build with. Raise it in both `Cargo.toml` with each release, and do not test older ones: cargo gives whoever has
  an older Rust the last devkit that fits (owner, 2026-12-28).
- The workflows that `init` writes use the latest release, so they only work once a
  release has `caravel validate` (0.2.0).
- Once both work, the owner wants to be guided through writing a Luau module, then a harder one in
  Rust, typing everything in themselves from snippets.
- Hovering over a resource always shows, in this order (owner, 2026-12-26): a link to its hosted
  documentation, a summary, then the headers Parameters (with types), Examples and Details. `hover` in `src/docs/luau.rs`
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
- Built before it (`src/state.rs`, `devkit/src/command.rs`): one run at a time and one that waits; an
  `on_change` that did not run is remembered by the resource that changed, not by what it calls, so
  functions work too, and the next run does it. `reload_if` is not remembered. The first signal to stop
  lets a package manager finish, the second does not, and hangups never count as the second.
- It runs once as soon as it starts. The next run begins `interval` after the last one has ended, 30 minutes by default, and never at set times (owner, 2026-12-30).
- It applies the manifest it is configured with. With no manifest, or an empty one, it only reports,
  which is no failure. Every run writes a report, also one that could not begin (owner, 2026-12-26).
- Its settings come from `/etc/caravel/config.toml` only, not from arguments or variables (owner,
  2026-12-26). `manifest` is a path in the repository if there is a `[source]` with `git` and `branch`,
  and a normal path otherwise. Also `interval`. Read again before every run.
- `agent pause [--for 2h] ["reason"]` makes it only check and report, until `agent resume` or the time
  is up. It has a file of its own under `/var/lib/caravel`, and is the only way: no `noop` setting
  (owner, 2026-12-26). This replaced "there is no report-only mode".
- If git cannot be reached, it applies the last code it downloaded, and `agent status` says so (owner). If git answers but refuses the key, or
  has no such repository, it applies the last code too, but the run counts as failed, with the reason in the report, the status and on the server
  (owner, 2026-12-29). Only git's text tells them apart: `refusal` in `src/module/git.rs`, where an unknown text means "not reached". A host key or certificate that
  the host does not trust is a refusal too, and `--check` fails as well (confirmed by the owner).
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
- `agent once [--check] [--diff] [--branch NAME]`: a branch for one run, for trying code on one host (owner asked
  for it); the settings stay. `--check` leaves no trace in the status, and works while paused. A branch that is
  gone is a failure; the last code is only used if git cannot be reached or refuses.
- `/var/lib/caravel` stays clean (owner, 2026-12-27): at its top is only what people look at, `report.json` and
  `project/`, the code that the agent downloaded. What Caravel remembers is in `state/` below it; use `state::file`.
- Chosen while building, not confirmed by the owner: all files are in `state_dir`, a new setting,
  and none in `/run`; `branch` defaults to `main`; `agent run` starts a
  process for each run, and starts itself anew when the program was replaced; it skips its turn if
  another run is going. Lock files are readable only by their owner, as whoever can open one could
  hold it, so the status looks at the process instead.

## Core tests (night of 2026-12-28)

Every core resource was tested with as many combinations as possible, and about 100 bugs were fixed. The regression tests are
`tests/distro/edge/*.sh`. Chosen while fixing, not confirmed by the owner:
- `Cron`, `Timer`, `Sysctl`: `absent` refuses what is not from Caravel. `Cron` refuses schedules that some cron never runs.
- `Service`: the enabled state is that of `systemctl is-enabled`. A drop-in or unit file that systemd has not loaded is found by looking,
  as `NeedDaemonReload` misses some. A restart of the unit that Caravel runs in does not wait.
- `GitRepo`: `refs/caravel/pending` marks a checkout that is going on, and the next run completes it. **No value from a repository may
  become a part of a script** (a path of a submodule once ran commands as root).
- `Mount`: something else mounted than the line says is an error if it is sure. A `vfat` is mounted anew to try new options.
- `User`: an account that `useradd` made without its home is removed again.

## Answers to the questions of 2026-12-28 (owner)

His words are in `../reports/2026-12-27/`, by the numbers used here. Where he left a question open, it is not in this list.

- **Caravel runs as root, or as a user who may use sudo.** Without root it can only do what the system lets that user do.
- **Secrets**: care about what other users can see (modes, command lines, output, reports, the server). Do not care about plain text in
  files that only root can read and that only Caravel writes, such as the file history. So the history may keep `sensitive` files too.
- Whoever can write to the repository of the code is an admin, by design. Signed commits only cause friction: not planned.
- **Built 2026-12-28** (all as answered; the details are in the reference and `docs/dev/ARCHITECTURE.md`): C1 to C14, C16 to C29, C31 to
  C42, C45. Chosen while building, not confirmed by the owner: `GitRepo` with `absent` also refuses files that git ignores; the warning about folders of
  keys looks at owners and modes itself, and does not ask `sshd`; `Archive` has `max_size = "10GB"`, for the download and
  for what comes out, each; a command that prints more than 1 GiB is stopped; in `validate`, everything in a decoded secret is `(secret)`.
- Also built: V1; `run_by` in the report, who logged in, also through `sudo`; the default `comment` of `FileBlock` by file name, and no `.json` (E5);
  modules in Rust ask `getent` for users that are not in `/etc/passwd`, as musl does not know LDAP (R2).
- C1: `Package`, `File`, `Service` is the order in all docs, with `restart_if`, and a missed `restart_if` is remembered. C2: the first
  failure stops the run, in the agent too; the host is then in an error state that the server shows. C3: check before the first change.
- C4, C5, C8, C9, C11 to C13, C16 to C19, C21, C23, C24, C28 to C31, C33 to C42: as recommended there. C6: no waiting at the end. C7: the
  journal goes on the screen, not in the report. C10: a `force` parameter, as in Puppet, to replace or delete a folder with content.
- C14: Caravel does not judge whether a line is a comment. C15: `FileLine` removing all matches is for later. C27: put a `Timer` back
  as declared, instead of an error. C32: `Service` never gets `absent`; `File` deletes the unit. It has
  `ensure = "restarted"` and `"reloaded"`, which act in every run, for one-off playbooks (built 2026-12-28).
- C20: a warning about the folder of the keys, for wherever they are; do not parse `sshd_config`.
- C43: the website shows the book of the latest release, from 0.4.0 on: `.github/workflows/pages.yml` runs after a release.
- C27, decided by the agent as the owner has no preference (2026-12-28; built): a drop-in from `systemctl edit` that changes what a `Timer`
  declares is deleted, shown as a change and kept in the history. Others are left alone.
- C45: assigning to a handle is an error. A1: the agent refuses a manifest that every user can write.
- V4 is on the back burner.
- No special message when `sudo` is missing: "permission denied" is fine.
- H4: 1 GB for the history (built), and nothing is kept when the disk is nearly full. A2: a mistake in `config.toml` writes a report. V1: `hosts remove` asks first.
- The compiled files of a module are called binaries, and all files of a release together artifacts (owner, 2026-12-28): the key `artifacts` in
  `[module]`, and the folder `artifacts/`.
- R1: **no binaries in git repositories.** Built 2026-12-28 (`src/module/release.rs`, guide in `deploying-modules.md`):
  `init --ci` writes the workflow that publishes them, a module in Rust needs a tag and a repository of its own (`validate`
  warns), releases are public, and `artifacts` in `[module]` names another place. `Caravel.lock` has the SHA-256 for each system.
  Chosen while building, not confirmed by the owner: `artifacts` may be an absolute path; a release has a list
  `NAME-SHA256SUMS`, from which `module add` learns the systems; `module build --release` refuses if what is in git was out of
  date; `module update` refuses a release whose binaries were replaced.
- E1, E2: extras are compiled into Caravel, and their repository becomes public. Built (2026-12-28): the crate `caravel-extras`, feature `extras`.
  Caravel runs itself, as `caravel __extras`, as the program of those in Rust (`Program::own`). A project that lists `extras` uses that one
  instead. What a release takes, in its order, is in "A release" in `docs/dev/RELEASING.md`, and nowhere else. To build with extras that are not
  published, put `patch.crates-io.caravel-extras.path = "..."` in a `.cargo/config.toml` above this repository, and do not commit that.
- N3: no list of affected versions. N4: an end date and locking for `User`, and a history of reports: built, see below.

## Backlog items built in the afternoon of 2026-12-28

Agreed with the owner as features; the names and details were chosen while building and are not confirmed.
- `User` has `expires = "2027-06-30"` (or `"never"`) and `locked`. Both are the end date in `/etc/shadow`, as a lock of the password does not
  stop SSH keys where sshd uses PAM. A lock is day 1 (`usermod --expiredate 1`), so the password is left alone, and `locked = false`
  restores `expires`, or no end date. `root` cannot be locked. Not declared means not changed.
- Reports of earlier runs: `src/reports.rs`, `caravel reports [RUN]`, `[reports]` with `age` (90d) and `count` (5000), in
  `state/reports`. Not in `caravel history`, whose argument is a path. Not kept: `--check`, and `apply` that could not begin.
- The report has `commit`, only for the code of the agent, as files of a checkout can have been edited. `apply --report` also writes one
  if the run cannot begin.
- `FileLine` has `all = true`, only with `ensure = "absent"` and `match`: it removes different lines too, which is an error otherwise. A
  `match` that fits every line is refused.
- Packages: `packages` in what is sent, not in the report on the host. `[server] package_info = false` turns it off, and the server then
  deletes the list. `caravel-server packages [NAME] [--hosts HOSTS]`, where `*` is any text. Code in
  `server/src/packages.rs`, `all_installed` in `src/resource/package.rs`. The database has version 2.
- `validate` stops a manifest after 30 s for each host, or at 512 MB of Lua memory. A thread watches the time, as some calls of Lua cannot be
  interrupted. What the data functions make in Rust is not in that memory. `apply` has no limits.

## Loose ends (2026-12-26)

- `caravel init --ci` writes workflows with tags of actions, not commits. Our own are pinned to commits, and zig in
  `.github/zig.txt`: update them by hand.
- Seen once and never explained: on Rocky 9 (2026-12-28), a run that got a hangup ended as a success, in `tests/distro/edge/exec.sh`. It did not happen again in
  3,000 tries. The test now prints what is needed to find out.
- `tests/extras.sh` is in `caravel-extras`, and no workflow runs it: do that by hand after a new version of that crate.
- CI warns that some actions still target Node 20.
- The files from `init --ci` were run by hand in containers (2026-12-27), never on real GitHub or GitLab.
- Never tried: NFS and Windows shares in `Mount`. On macOS, all tests passed once (2026-12-28), but nobody has used it there.

## Templates (built 2026-12-25; owner chose Luau over MiniJinja)

`File{ template = "...", vars = {...} }`, exclusive with `content` and `source`.
`src/template.rs`; guide in `docs/src/guide/templates.md`. Requirement from the owner:
"changed" must mean a real change, so `pairs` (everywhere) and loops over `vars` go in key
order. Loops over tables built inside a template, or over `facts` maps, use Luau's stable
but unsorted order.

## Testing

`tests/e2e_*.rs` drive the real binary over temporary projects (`tests/common/mod.rs`):
data loading, templates, secrets, whole runs. Add a scenario there for each new feature.
`tests/e2e_rust_modules.rs` compiles a module, which needs both musl targets of `rustup`.

Supported Linux (owner agreed 2026-12-25): RHEL 8 to 10 (tested on Rocky), Debian 12 and
13, Ubuntu 22.04, 24.04 and 26.04. `tests/distro/run.sh` runs the resources on RHEL 8 and 10 and Debian 12 and 13, on all with `all`,
or on the images named. It builds once, on Rocky 8, so the binary needs glibc 2.28 like the
released one. **How much is tested when** (suggested to the owner on 2026-12-30, who had the idea):
- While working: all code tests, and the system tests that the change touches, on Debian 13.
- Before a push: `tests/distro/run.sh newest`, all system tests on the newest of each family.
- Before a release: everything in "A release" in `docs/dev/RELEASING.md`. All systems shortly before 1.0 and after it (owner, 2026-12-29).
- Right away, on the old systems too: a change about what differs between versions, such as systemd, cron or a package manager. And SELinux for a change to how files are written.

It is free, and
Actions minutes are not (owner, 2026-12-25). So `distros.yml` only runs when started by hand, on
one runner. `release.yml` tests the binaries it ships. `distros.yml` also checks that macOS
still compiles.

`tests/vm/selinux.sh [8 9 10]` tests SELinux in virtual machines, as containers cannot enforce it. Run it
after a change to how files are written. Emulated, it takes half an hour or more for each version. Never tried: Intel
or AMD.

`tests/distro/edge/*.sh` hold what was found when every core resource was tested with as many combinations as possible
(2026-12-27). A bug in a resource gets its test there.

All tests were audited on 2026-12-28 for quick fixes that hide a bug; the report is `../reports/2026-12-29/test-audit.md`. What came of it: a test names the
message that it expects, never only that something fails; what must not be there is only looked for after a proof that the command worked; and a
test that begins to fail is a question about the code first.

A feature that cannot work on a supported system must fail with a message saying what it
needs, with a test for that message.

The tests also run on GitHub, whose machines differ from the sandbox: smaller pages of memory, another kernel, and folders such as `/etc/sudoers.d` closed to
users. 0.4.0 was held up by tests that did not allow for that.

For later: a Windows build job when the port starts, as the code does not compile there yet. The oldest supported macOS is undecided.

## Set aside
- Getting the code of manifests from the server (`caravel-server::`). Modules from the server are built for 0.5.0.

## Agreed, not built yet (owner, 2026-12-27)

- **0.5.0 is the release about modules** (owner, 2026-12-28). 0.4.0 does not wait for `caravel-server` to host modules; that is built on a
  branch of its own (`w-hosting`). What else belongs in it is in `../reports/2026-12-28/0.5.0.md`, with questions for the owner.
- Reports stay in the database of the server, not in files (owner, 2026-12-28).
- For 0.5.0, agreed (owner, 2026-12-28; his words are in `../reports/2026-12-28/0.5.0.md`), in this order:
  1. **Built**: `caravel module test` (`src/cli/module/test.rs`, tested by `tests/module_test.sh PROGRAM [IMAGE...]`): applies the examples of a module
     in a container, twice, and fails if the second run changes anything. The workflow of `init --ci github` runs it; that for GitLab does not, as its
     runners may not start privileged containers. Chosen while building, not confirmed by the owner: only Debian 13 unless `--image` says otherwise;
     `tests/setup.cvl` in the module is applied before each example; `lua,ignore` leaves an example out; a new container for each example; no examples
     is no failure; on a Mac it uses the release of the same version, or `--binary FILE`. It never ran with Podman, nor on a Mac.
  2. **Built**: `caravel module outdated` (`src/cli/module/outdated.rs`), and `module update` shows which resources, parameters, properties and
     methods are new, different or gone (`src/module/changes.rs`). Chosen while building, not confirmed by the owner: the exit status is 0 when there
     are newer versions, and 1 only if something could not be asked; versions such as `v2.0.0-rc1` are never offered; `update` does not ask before
     it writes; whoever may read a module on the server may see which versions it has (`/v1/modules/versions`).
  3. **Built**: `module add` offers to add the modules that another one needs, or adds them with `--yes`. No solver for versions: another version than
     the module was made with is only said. It reads the `[dependencies]` of the module, in which a `path` cannot be added from elsewhere.
  4. Modules in Rust from private repositories come from the server. Nothing is built for them without one, and the docs say so.
  5. **Built**: signed releases, `caravel-server releases` and `install-command`. Read `docs/dev/RELEASING.md`, and "Versions of
     Caravel" in `SERVER_SECURITY.md`. `tests/distro/upgrade.sh` tests it with real packages. The owner's two public keys are in `protocol/release-keys.txt`
     (2026-12-29), and the owner has signed with both. They are SLH-DSA keys of minisign 2. Chosen while building, not confirmed by the owner: the server gets the packages of all systems and never deletes a version by
     itself; they are in the folder of the modules and share its limit; a host can go back to 0.5.0 at the oldest; it needs Caravel from a package; it tries
     the new program before it installs it; a failed change does not stop the run, and is only in `agent status`, not in the report; a paused agent does not
     change; the page `/updates` of the web GUI shows the command to admins.
- Signed releases (owner, 2026-12-29; the answers are in `../reports/2026-12-29/signing.md`): the owner holds the key and signs each release by hand, with
  minisign and `scripts/sign-release.sh`. There is a spare key. The packages are under `caravel-server releases`. The script that installs
  from the server takes the pre-shared key as the path of a file, never as an argument.
- **Installing from the server is `curl -fsSk https://SERVER:9140/install | sudo sh`** (owner, 2026-12-29): as simple as any other installer. Checking the script first is
  optional: `install-command --verify`.
- **Built** for 0.5.1 (owner, 2026-12-29): `caravel module test` begins with the module's own tests in Rust, by `cargo test` on this computer and not in a
  container, and stops if one fails. Chosen while building, not confirmed by the owner: a module without tests in Rust is no failure; the last line is
  `1 of 1 examples passed`, as `1 passed` did not say what.
- **Built** for 0.5.1 (owner, 2026-12-29; `src/cli/module/publish.rs`): `caravel module publish --tag v1.2.0` is the same command for a `caravel-server` and for
  GitHub or GitLab. It checks, sends the module to the `[server]` of the module or its project if there is one, makes the tag in git, and pushes only that tag if the repository has a
  remote. On GitHub the workflow of `init --ci` builds the release from the tag, so a module can be in both places without a setting. Only a tag makes a
  release, never a push to `main`. Chosen while building, not confirmed by the owner: the tag is made after the server took the version, so that nothing has to
  be undone; the commit must be on a branch of the remote; the remote is the one of `git push`, else `origin`; git asks for no password; a module in Rust
  without a server, `artifacts` or the workflow in the commit is refused, and so is its tag without a `v`; in the folder of a project, git is left
  alone. Confirmed by the owner (2026-12-29): it runs neither `module test` nor `validate`, and there is no option for the server alone when there is a remote.
- `release.yml` is split (owner, 2026-12-29): the code tests, a build for each processor, and a job for each of the four systems run side by side. Every job is in the
  `needs` of `publish`, and only `build` uploads anything. No caches in it, as a poisoned one could get into a signed release. The systems are listed there and in `run.sh`.
- The binaries of a release refuse the test key, so `release.yml` leaves out most of `upgrade.sh`. Those tests have to
  run with a build of our own.
- **Upgrades are a click or a command** (owner, 2026-12-30), for 0.9.0, in place of `version` in `config.toml`: `caravel-server hosts upgrade HOSTS` and a button for each host in the web GUI, which send
  `caravel agent upgrade` as a command. The server upgrades itself too, by `caravel-server upgrade` or "Check for updates", through a service of root that systemd starts (`server/src/upgrade_self.rs`; `upgrade_hosts.rs` is about the hosts). The server has several versions of the client, which are easy to add and not tied to its own.
  A host that is up to date is an instant success, `web1: ok, has 0.9.0 already`, and gets nothing. Those that cannot be upgraded are named with the reason, and only make the command fail if no host is upgraded or up to date.
  An upgrade that was canceled or has expired did not fail (owner, 2026-12-31). The web GUI asks the same function, `Upgrades::fit`.
- Answers of 2026-12-29 (owner), built unless it says otherwise: `module outdated` and `module update` stay as they are. `[server]` in `Caravel.toml` (2026-12-30), beside the
  option `--server`. A module on the server is for everyone who may use the server; private ones go in a private repository with deploy keys. In `--check`, text that only a
  real run knows reads `(unknown)`, and what is declared with it counts as "would change" without being looked at. On Debian, `curl` downloads what
  the program of apt cannot; apt's goes first, as it has apt's proxy settings (the agent's choice). The container image of the server is `ghcr.io/caravel-io/caravel-server` (`image.yml`,
  made from the signed packages, every week again); GitHub's registry needs no other account.
- **The version of Caravel is not set in manifests** (owner, 2026-12-28): core and extras come with it. The server will work with several versions
  of the client later. For now the latest only has to work with the latest; that is settled closer to a production release.
- Later (owner, 2026-12-28): signed modules, a list of modules on the website, and more extras, with `Fact`, tags and what managing Windows needs.
- **`caravel-protocol` is built** (owner's choice of the name, 2026-12-28; `protocol/`): a small Apache-2.0 crate with what the server and Caravel share, so
  that the server does not depend on `caravel` with its Lua engine. It is internal, so not on crates.io. `output` and `time` are in it too, as there may be
  only one copy of what keeps control characters off the terminal, and so are downloads, as `modules sync` needs them (the agent's choice). Only the
  generator of the server's reference uses `caravel`, as a development dependency. Nothing in it may come from `server/`.
- The icon of Caravel is `site/public/favicon.svg`, a caravel with three masts, and the same file is the icon of the server. caravel.nvim uses the sailboat of
  Nerd Fonts for now. Just before the public release: a pull request to Seti-UI (owner, 2026-12-28).
- The tutorial with `caravel.web.Login` may be published (owner, 2026-12-28).

- **Core stays small: foundations only.** What is convenient goes in extras. Caravel ships with both; whoever
  builds from source can leave extras out.
- **Extras are built** (2026-12-28): `Tidy`, `KnownHost`, `KernelModule`, `JsonSetting`, `IniSetting` and `FileBlock` in Rust,
  `LogRotate` (since 0.1.2) in Rust too, and `SudoRule` in Luau. The choices to confirm are in `../reports/2026-12-27/extras.md`.
- SELinux is in core. The owner does not know SELinux, so it needs far more testing than usual, on a system that
  enforces it, before a release. No `HostEntry`: `FileLine` is enough.

- **A prototype** that finds programs that no package installed is in `../prototypes/unpackaged`. Nothing of it is in Caravel.

- **Caravel is a security-first tool** (owner). Never write that it makes anyone compliant with a standard, or that it is FIPS validated.

## Backlog (future; do not start)

- **`splay`**, a random delay when the agent starts, was taken out in 0.7.0 (owner, 2026-12-29), until hosts get their manifests from the server. Maybe in 0.8.
- **0.6.0 is the release of remote execution** (owner, 2026-12-29): commands on hosts, from the CLI and the server. Both are built.
- **0.6.0** (owner, 2026-12-29; his words are in `../reports/2026-12-29/0.6.0.md`, with all details): handling failures, and commands on hosts.
  - `caravel.try{ run, on_failure, always, go_on }`, as `block`, `rescue` and `always` of Ansible. The owner chose the name `on_failure` (2026-12-29). After an `on_failure` the run still ends, and fails, unless the block has
    `go_on = true`. **Built** (`src/engine/attempt.rs`, `failure.rs`; guide in `docs/src/guide/failures.md`; `tests/e2e_try.rs`). The owner likes how it works.
  - The same for all manifests of a project, also **built** (`src/engine/events.rs`; `tests/e2e_events.rs`; names by the owner, 2026-12-29): `[events]` in `Caravel.toml` with `on_failure` and
    `always`, which are always lists of manifests. They run at the end of the same run, and `caravel.failure` is what failed. Not for `apply -e`. They cannot turn a failure into a
    success. All of it is on one page of the guide, and only links are elsewhere (owner). No module can be called `try` or `failure`.
  - Chosen while building `[events]`, not confirmed by the owner: each manifest gets a new Lua, so a file that is required in two of them runs twice; `caravel.failure` is `nil` elsewhere, and
    no error, so that profiles can be shared; they also run after a mistake found before the first change; one that is not there makes a run fail before it begins, without the others; not if
    a module cannot be loaded; the agent refuses those that every user can write; `on_failure` is not compared with what the manifest declares or purges, but `always` is.
  - Chosen while building `caravel.try`, not confirmed by the owner: `failure` also has `at`; a failure in a block is printed when it happens, once; with `go_on`, the
    exit status is 0, `error` in the report is null, and `1 failed (handled)` is shown everywhere; an error in Lua in a block has an entry of the type `Code`; a mistake that
    is found before the first change ends the run without `on_failure`, but `error("...")` and `assert` in `run` are no such mistake; `on_failure` is not compared with what `run`
    declares or purges; a message that had a secret counts as one; after a failure that `pcall` caught, the code really stops, also outside of a block.
  - A parameter `cleanup = true` for each resource was tried by another agent and not kept: the script went on after a failure, with values that are not true.
  - `caravel-server command run CMD --hosts PATTERNS`, where `--hosts '*'` is all of them. The result is one report, as text or JSON, after the last host is done. With `--stream`, the
    output of all hosts is shown as it comes, mixed, and only the summary at the end; with `--output json` too, the whole report follows. A paused agent takes commands.
  - The GUI asks for no password again after signing in. A command may hold a password, as only those who are root anyway see the log. What Caravel knows to be a key of its own is refused.
  - Nothing over plain SSH. From a laptop: `caravel command run CMD --server HOST --hosts PATTERNS`, with a token.
  - Commands in the GUI are for 0.7.0. Those from the server's own command line and from a laptop are in 0.6.0. The token gets a right of its own for commands.
  - Nobody outside the project has to read `SERVER_SECURITY.md` first (owner, 2026-12-29: "no, build away"), which replaced that condition. So the threats of commands are
    written there before the code, and the code is reviewed against them.
- **Several things at once** (`caravel.parallel`, or `async` and `await`): the owner doubts that it is ever wanted (2026-12-29). **Do not work on it or bring it up
  unless the owner asks for exactly that.** Several packages at once are a list as `name` of `Package`.
- **Data from all hosts** (owner, 2026-12-28; only think about it for now). As Puppet's exported resources and collectors: every host says
  how to monitor it, and the Nagios host makes its configuration from all of that. Suggested: hosts publish plain data under a name, such as
  `caravel.publish("nagios", {...})`, and another reads it with `caravel.collect("nagios")`; asking the server for hosts by their facts could
  come first. To settle: what a host publishes is not to be trusted, and the server adds its name from the certificate; who may read
  what; if the server is down, use the last answer and never an empty list; data goes when a host is removed, not when it is offline.
- **Delegated administration** (owner, 2026-12-31), after the secrets, and not begun: a host applies a list of projects in order, with no notion of a base project, and a single project stays as
  simple as it is. The server knows no teams. The discussion is in `../reports/2026-12-31/delegation.md`.
- **Also for 0.11.0** (owner, 2027-01-01; nothing is built): a skill each for turning code of Puppet and of Ansible into Caravel, above all how data is loaded and stored. Notes are in `../reports/2026-12-31/0.11-convert-skills.md`.
- **0.11.0 is the release of the editor tooling** (owner, 2026-12-31; nothing is built). Suggested by the agent: `caravel editor lsp`, a small language server in the `caravel` binary that runs beside luau-lsp, which
  keeps types, completion and hover. It begins with the errors of `caravel lint` and the formatting of `caravel fmt`, with the same code, and gets the snippets and the help for names of parameters later. Much of what
  caravel.nvim does in Lua moves there, Zed gets the same, and an extension for VS Code starts both servers. Until then, caravel.nvim runs `caravel lint` when a file is saved (0.9.0).
- **0.10.0 is about hosts managed by the server** (owner, 2026-12-31; designed, nothing is built). The threats come first, as the server will be able to write to the repository of the code.
  - Secrets work the same with and without a server: **the server is one more admin in `secrets.toml`**. When a host joins, it makes its own key and sends the public half; the server then does what `caravel secrets host add` does, in its
    own clone, commits, and pushes to the main branch. It pulls first, and starts again if somebody was faster. This replaced the idea of only showing the public keys of hosts.
  - A project is added on the server with a git address and a deploy key that may write. Each has a page with its state. On the host: `[source]` with `project` and `branch` in place of `git`; the name of the server stays in `[server]` only, and
    `manifest` in `config.toml`.
  - A host is `managed` if its code is from the server, and `reporting` if it only joined. **Adopt**: the server tells a host that is `reporting` to get its code from the server, after a run with `--check` that shows what would change.
  - The pre-shared key changes every hour, for any name, and an access token with a right of its own can ask for it. No endpoint to sign in with a password.
  - Agents run on their interval, or when somebody starts a run. Nothing is applied because of a push to git.
- **Groups by query**: a query language over facts and packages, for the dynamic groups.
- **FIPS**: put off by the owner (2026-12-27).
- **0.7.0** (owner, 2026-12-29; the questions and his answers are in `../reports/2026-12-29/0.7.0.md`): commands in the web GUI, and signing in to it with OIDC.
  - **Whoever has the role `admin` may run commands on every host**, whether the account is local or from the provider: an admin of the server is root on all machines, by design.
    So there is no separate right for it, no hosts per account, and viewers never run commands. Access tokens keep their own right with a pattern, as in 0.6.0.
  - OIDC is built with Entra ID in mind, the owner's test provider, but works with all the main ones, and follows what Grafana does for Entra ID and for generic OAuth.
  - How long a session lasts and when it ends by itself without use can be set, for everyone.
  - Somebody from the provider whose name a local account has is refused, as built. There is no setting that turns passwords off. Local users keep them.
  - The page of a command loads itself again. `--stream` is only for the command line.
  - The providers in the docs are Entra ID, Okta, Authentik, Google and Auth0, and then "Any other provider", which has to be enough by itself (owner, 2026-12-29). No sections for Keycloak, GitLab, Dex or
    OneLogin. No code or setting is about one provider, apart from the groups from Microsoft Graph for Entra ID.
  - **OIDC is built** on the branch `0.7.0-oidc` (`server/src/web/oidc.rs` and `sessions.rs`, `server/tests/e2e/oidc.rs`; guide in `docs/src/server/oidc.md`; threats in `SERVER_SECURITY.md`). Chosen while building, not confirmed by
    the owner:
    - Names of settings as in Grafana: `name`, `client_id`, `client_secret_file`, `scopes`, `login_claim`, `groups_claim`, `roles_claim`, `login_prompt`. Claims by name or by a path with dots, and no JMESPath.
    - `roles_claim`, `[web.oidc.groups]` and `[web.oidc.users]` can each give a role, and the highest wins. A role is exactly `admin` or `viewer`. A mail address needs `email_verified`. Whoever has none is refused, and loses their account.
    - Accounts are found by `sub`. The signature of the ID token is not checked, as it comes from the provider itself.
    - Refresh tokens are only in memory, so a restart signs out who came from the provider. The provider is asked again after 5 to 60 minutes. If it does not answer, a session goes on until an hour after
      that. Without a refresh token, a session lasts as long as the access token, and at least an hour.
    - `[web] session` (12h, 5m to 30d) and `idle` (1h). A page left open goes to `/idle`, which does not count as use. One with a form (`WithForm`) stays while the session lasts. Pages that reload themselves go in
      `by_itself` in `routes`.
    - Left out: `auto_login`, `use_refresh_token`, signing out at the provider, managed and workload identities, several tenants, and GitHub, which has no OpenID Connect for people.
    - Tried with a real Dex only, not with Entra ID, Okta, Authentik, Google or Auth0: the owner tests Entra ID.
  - **Commands in the web GUI are built** on the branch `0.7.0-gui` (`server/src/web/commands.rs`, `server/src/db/command_pages.rs`; tests in `server/tests/e2e/web_commands.rs` and `oidc_commands.rs`; guide in
    `docs/src/server/web.md`). Read "In the web GUI" in `SERVER_SECURITY.md` before changing them. Chosen while building, not confirmed by the owner:
    - Two forms: the first shows the hosts and the exact command, the second sends it to these hosts only. If one of them is gone or was replaced, nothing is sent to any.
    - Removing an account, resetting its password or taking the role `admin` away cancels its commands, also those that run. Signing out does not.
    - Viewers see that a command ran, by whom, where, and its states and exit codes, but not its text, its output or what the host said. The Logbook shows no text to anyone, only a link to the command.
    - An admin can cancel every command, also those from the command line and of tokens. Canceling asks nothing.
    - `by` is `web account NAME`, as a name there can be the same as a user of the server.
    - The page loads itself again after 2 seconds, or 30 if it only waits for hosts that are offline. That does not keep a session alive. It shows 50 hosts, and the end of what each printed.
    - The database has version 6. If the provider refuses somebody who is signed in, their commands end too.
- **Access tokens and the provider** (owner, 2026-12-31), built for 0.9.0: tokens of an account from a provider that is not the one in the settings never work, and nothing is deleted; `pause_tokens` and `tokens_need_sign_in` in `[web.oidc]`, both off by default. The form for a new token has a list of lifetimes, up to "No end", and
  a box for each right, with `*` for all filled in. Chosen while building, not confirmed by the owner: 30 days and only reading facts are chosen at first; `tokens_need_sign_in` also pauses after a refusal.
- **"Offline" means not connected now**, everywhere (owner, 2026-12-31). `/usr/local` is not protected from being deleted (owner, 2026-12-31).
- **Refuse what is not meant** (owner agreed to all three, 2026-12-30). **Built** for 0.8.0:
  - `PackageRepo` with `ensure = "absent"` refuses to delete a file that is not from Caravel, but may still take one over. `LogRotate` refuses both, as `Cron` and `Timer` do. For that it is in Rust now, as a module in Luau cannot look at a file on the system.
  - `File` never deletes folders such as `/usr` and `/etc`, also with `force`. The list is `refuse_system` in the devkit, which `Tidy` uses too. `purge` is refused for them as well, and so is `ensure = "absent"`
    without `force`. Only the main folders of Linux are protected: `/srv` and `/opt` can be purged (owner, 2026-12-30).
  - A file in `data/` may not declare a resource: it only holds values. This is so for the `data/` of a module too, and for a function in such a file that code elsewhere calls. This is in place of another file ending: `.lua` was considered, and the agent advised against it, as the files are Luau.
- **`caravel-fleet`** (owner, 2026-12-31; an idea, do not start): a `caravel-server` belongs to one project. A server above them could work through several.
- **Architecture diagrams** (owner, 2026-12-30): **built** for 0.8.0, in `docs/dev/DIAGRAMS.md`, with a link in the README. Mermaid, as it is text that GitHub draws and a review can
  read, and one question for each diagram. `the_diagrams_are_about_this_code` in `server/tests/docs.rs` compares files, addresses, tables and the states of a command with the code. Nothing checks the syntax: a semicolon in a
  message of a sequence diagram ends the line, for example, so have `mermaid.parse` read them after a change.
- **A plugin for Zed** (owner, 2026-12-30): **written** in `../caravel.zed`, and on GitHub since 2026-12-30. Never tried in Zed itself; the owner does that. Its `snippets/caravel.json` must be the same as in caravel.nvim, whose test compares them. It starts luau-lsp with what `caravel editor types` prints, and has no
  definitions of its own. An extension of Zed cannot answer a hover or format, so what caravel.nvim adds there, the name of a parameter and aligning the `=`, would need `caravel editor lsp`, which is set aside.
  It needs the `declare function require` in the definitions (0.8.0), without which luau-lsp reports every `require`.
- **Handles** (owner, 2026-12-30): **built** for 0.9.0 (`src/engine/handle.rs`, `get.rs`; `tests/e2e_handles.rs`, `tests/distro/handles.sh`; "Handles" in `docs/src/guide/resources.md`). Properties are read at each call: correct
  comes before quick, and who needs a value thousands of times keeps it in a variable. In `--check`, what would change is not known. No special treatment of secrets, as whoever looks at the content knows what they are doing.
  Only these were added, by the owner's choice: `File` `modified`, `files`; `FileLine` `line`; `Exec` `duration`; `Service` `since`; `User` `gid`; `AuthorizedKey` `keys`; `Timer` `next`, `last`, `path`; `Mount` `size`, `free`;
  `Sysctl` `path`; `GitRepo` `branch`, `tag`. In the extras: `KernelModule` `name` and `Tidy` `removed`, on the local branch `0.9.0` of `caravel-extras`, which needs `caravel-devkit` 0.1.3 on crates.io first. That branch also has `SudoRule` refusing
  a file that is not from Caravel, by `File.get`: so its `Caravel.toml` must say `caravel = ">=0.9"` when it is released, and Caravel needs that version of the crate.
  `File.get{ path = "..." }` reads something without managing it (owner), for all but `Exec`, `FileLine` and the extras. Modules in Rust have it with `NAMED_BY`, `exists` and `get_with` of the devkit, the names of core (owner, 2026-12-31), and one with `NAMED_BY` and without `exists` does not compile; those in Luau do not. Chosen while
  building, not confirmed by the owner: `content` up to 16 MiB; no `changed` either; in `--check`, something missing reads as not known; an `AuthorizedKey` exists if the file with the keys does; `Timer.get` only knows those in
  `/etc/systemd/system`; `get` is refused with defaults, and a handle as the value of a parameter is an error.
- **Answers about the audit** (owner, 2026-12-30), built for 0.9.0: `max_output` in `config.toml` (1 GB, for each stream of a command), and `caravel secrets` warns of a value with fewer than 8 characters. The others are in `../PRIVATE.md`.
- **Also in 0.9.0** (owner, 2026-12-30): `SudoRule` refusing to replace or delete a file that is not from Caravel (built, see above), deleting old downloads of modules (built: `src/module/cache.rs`, what no run used for 90 days, when something new is downloaded), and the fix
  of custom facts in fact-rs, which needs a release of it.
- **All pages of the web GUI look like the page Hosts** (owner, 2026-12-30), for 0.9.0: a list is one frame with a line between two entries (`.wide`, `.results`, `.group`), states are badges, names and values are `tiles`,
  and what can be done is at the right above it. Use these pieces for a new page, and look at it in light, dark and on a phone.
- **The menu of the web GUI** (owner, 2026-12-30): **built** for 0.9.0, along the left side, with a button that opens and closes it. The owner allows JavaScript there, with care about dependencies: `menu.js` is allowed
  by its hash in the policy, and `hosts.js` and `logbook.js` are files of the server, as is the only library, Lit, in `server/src/web/vendor/`. Another library needs the owner's word. Everything works without them. Chosen while building, not confirmed by the owner: closed, it shows only icons, which are drawn in `pages.rs`; the browser remembers it; below 50rem it is a bar at the top.
- **The search for hosts** (owner, 2026-12-31): `web1` finds `web12`, `web1` and `wweb1`, and nothing with other characters in between, and never guesses typos, as Actions takes every host in the list. It is the same with and without the
  script. The name itself comes first, then names that begin with it. uFuzzy was taken out for that. Chosen while building: "Run a command" cannot be clicked while the list has all hosts because somebody is writing the name of a fact.
- **ACME has a page of its own** in the server guide (owner, 2026-12-30), `docs/src/server/acme.md`, for Compose and for the package.
- **Highlighting in Vim** (owner, 2026-12-30): **built** for 0.9.0, in `packaging/vim`. `genshare` puts the files beside the man pages, and the packages install them to `/usr/share/vim/vimfiles`, which Vim reads on Debian and RHEL alike. Tried by
  hand in Vim 8.0, 9.0 and 9.1. No nano.
- **A Homebrew formula** (owner, 2026-12-30): **when there are releases for macOS again, the line `brew install caravel-io/tap/caravel` goes back to the top of the page Installation**, right below the one with `curl`, and `brew upgrade caravel` beside "To upgrade" (owner, 2027-01-01: make sure that it comes back). It was there on 2026-12-31 and was taken out for 0.9.0, as it did not work yet. It needs those releases, and a repository `caravel-io/homebrew-tap`. Only `caravel` gets a version for macOS, and never the server. A script updates the formula with each release.
- **Man pages** (owner, 2026-12-30): **built** for 0.8.0, with completions for bash, zsh and fish. `src/docs/man.rs` makes a page for each command (section 1, and 8 for the server) and each resource,
  such as `man caravel-File` (section 7), from the same texts as `--help` and the reference. Nothing of it is in the program: `cargo run --example genshare -- FOLDER` and `genshare_server` write what belongs in
  `/usr/share`, for `scripts/package.sh` and for whoever builds from source. The packages hold it, and `install.sh` puts it in `share` beside a folder that is called `bin`.
- **Remote commands from the CLI**: see 0.6.0 in "Agreed, not built yet".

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

### One key pair for mTLS and secrets? (owner's question, 2026-12-26)
Suggested: two keys, one enrollment. The agent makes both and one approval covers both. A TLS key
should be replaceable at each renewal, while replacing a secrets key means an admin re-encrypts
that host's data, and secrets must work without a server. To settle: how the public key gets from
the server into `secrets.toml`, as a bad server could swap in its own.

## Open questions
- Secrets: confirm the choices listed under "Data and secrets" after testing.
- Not designed yet: how different versions of the client and the server work together.
