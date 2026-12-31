# Caravel in diagrams

How the parts are connected, and what happens when. Each diagram answers one question. The words are in [ARCHITECTURE.md](ARCHITECTURE.md), and the
reasons for what the server does in [SERVER_SECURITY.md](SERVER_SECURITY.md).

A test compares the names of files, addresses and tables here with the code (`server/tests/docs.rs`).

| Question | Diagram |
|---|---|
| What is where? | [Programs](#programs), [Crates](#crates) |
| What happens in a run? | [A run](#a-run), [One resource](#one-resource), [When something fails](#when-something-fails) |
| What does the agent do? | [The agent](#the-agent), [One run of the agent](#one-run-of-the-agent) |
| How do hosts and the server talk? | [Joining](#joining), [After joining](#after-joining), [Who may ask for what](#who-may-ask-for-what) |
| How does a command get to a host? | [A command](#a-command), [The states of a command](#the-states-of-a-command) |
| How does code get to a host? | [The code of the agent](#one-run-of-the-agent), [A module](#a-module), [A new version of Caravel](#a-new-version-of-caravel) |
| Who can read a secret? | [Secrets](#secrets) |
| How does somebody sign in? | [The web GUI](#the-web-gui) |
| What does the server remember? | [The database](#the-database) |
| Where do the docs come from? | [The docs](#the-docs), [What checks the docs](#what-checks-the-docs), [The website](#the-website) |

## Programs

Everything starts from the host: the server never opens a connection to one.

```mermaid
flowchart LR
  subgraph laptop [Laptop of an admin]
    cli["caravel<br/>validate, module, command"]
    browser[Browser]
  end
  subgraph host [Each host]
    agent["caravel agent run<br/>keeps the time"]
    once["caravel agent once<br/>one run"]
    connect["caravel agent connect<br/>talks to the server"]
    state[("/var/lib/caravel")]
    agent -- starts --> once
    agent -- starts --> connect
    once -- "report, in outbox/" --> state
    state --> connect
  end
  subgraph machine [Server]
    service["caravel-server run"]
    admin["caravel-server hosts, command, ..."]
    db[("SQLite")]
    folder[("folder of modules<br/>and packages")]
    service <--> db
    service <--> folder
    admin <--> db
    admin -- "service.sock: look" --> service
  end
  git[("git repository<br/>of the project")]
  connect -- "9140: mutual TLS" --> service
  cli -- "9140: access token" --> service
  browser -- "9141" --> service
  once -- "code and modules" --> git
  once -- "9140: modules" --> service
```

Without a server, only the box of the host is there, and without the agent only `caravel apply`.

## Crates

An arrow means "uses". Nothing uses `caravel-server`, which has another license.

```mermaid
flowchart TD
  caravel["caravel<br/>src/"]
  server["caravel-server<br/>server/, AGPL-3.0"]
  protocol["caravel-protocol<br/>protocol/"]
  devkit["caravel-devkit<br/>devkit/, on crates.io"]
  extras["caravel-extras<br/>another repository"]
  facts["fact-rs<br/>another repository"]
  modules["modules in Rust<br/>of other people"]
  caravel --> protocol
  caravel --> devkit
  caravel --> extras
  caravel --> facts
  server --> protocol
  server --> devkit
  protocol --> devkit
  extras --> devkit
  modules --> devkit
```

## A run

`caravel apply`, and each run of the agent. The code is in `src/engine/mod.rs`.

```mermaid
flowchart TD
  open["Open the project<br/>src/project.rs"] --> gather["Collect facts<br/>src/engine/facts.rs"]
  gather --> announce["Print the first line"]
  announce --> pre{"Precheck: run all code<br/>without looking at the system"}
  pre -- "a mistake" --> events
  pre -- fine --> run["Run the manifest from top to bottom:<br/>each resource at once, see below"]
  run --> reactions["on_change of what changed, each once<br/>src/engine/reactions.rs"]
  reactions --> events["on_failure and always of Caravel.toml<br/>src/engine/events.rs"]
  events --> report["Report, with secrets masked<br/>src/report.rs"]
```

Without `[events]`, a mistake in the precheck ends the run there. With `--check`, the same happens, but nothing is changed.

## One resource

What `caravel.core.File{ ... }` does before the next line of the manifest runs.

```mermaid
sequenceDiagram
  participant M as Manifest
  participant D as src/engine/declare.rs
  participant R as src/engine/run.rs
  participant X as The resource
  M->>D: parameters
  D->>D: take out on_change, fill in the template
  D->>X: validate
  D->>D: would a purge or an exact list delete it?
  D->>R: step
  R->>X: check: what differs?
  alt something differs, and no --check
    R->>X: apply
  end
  R->>X: state: its properties
  R->>R: record it for the report, print the line
  R-->>D: changed or not
  D->>D: queue on_change
  D-->>M: the handle, such as conf.changed
```

A module in Rust is asked the same questions, but is a program of its own: `src/module/program.rs` starts one process for each step, and they exchange JSON.

## When something fails

```mermaid
flowchart TD
  fails["A resource fails"] --> stop["No more code runs, and nothing else is applied"]
  stop --> try{"Inside caravel.try?"}
  try -- no --> end1["The run has failed"]
  try -- yes --> handler["Its on_failure, then its always<br/>src/engine/attempt.rs"]
  handler --> goon{"go_on = true?"}
  goon -- no --> end1
  goon -- yes --> next["The run goes on after the block,<br/>and counts it as handled"]
  end1 --> owed["on_change that did not run is written down,<br/>and the next run does it: src/state.rs"]
  end1 --> events["on_failure and always of Caravel.toml"]
```

## The agent

`caravel agent run` does nothing itself but wait and start other processes, so what crashes there does not take it along. The code is in `src/agent.rs`.

```mermaid
flowchart TD
  wait["Wait until the next run is due.<br/>Read config.toml every 5 seconds,<br/>and keep `agent connect` running if there is a server"]
  wait --> busy{"Is another run going?"}
  busy -- yes --> wait
  busy -- no --> once["caravel agent once"]
  once --> replaced{"Was the program replaced,<br/>by caravel agent upgrade or a package manager?"}
  replaced -- no --> wait
  replaced -- yes --> again["Start itself anew"]
  again --> wait
```

## One run of the agent

The code is in `src/agent/once.rs`.

```mermaid
flowchart TD
  lock["Take the lock: one run at a time"] --> config["Read config.toml"]
  config --> paused{"Paused?"}
  paused -- yes --> check["Only check"]
  paused -- no --> source
  check --> source{"Is there a [source]?"}
  source -- no --> apply["Run the manifest"]
  source -- yes --> git{"Ask git for the newest commit"}
  git -- "got it" --> apply
  git -- "not reached" --> old["Use the last code"]
  git -- "refused" --> refused["Use the last code,<br/>but the run counts as failed"]
  old --> apply
  refused --> apply
  apply --> report["Write report.json, the earlier reports,<br/>and a copy in outbox/ if there is a server"]
```

## Joining

`caravel agent enroll`, with the pre-shared key and without. The code is in `src/uplink/enroll.rs` and `server/src/joining.rs`.

```mermaid
sequenceDiagram
  actor A as Admin
  participant H as Host
  participant S as Server
  H->>S: POST /v1/join/start: a nonce
  S-->>H: certificate of the CA, a nonce, a proof made with the key
  alt with the pre-shared key
    H->>H: does the CA fit the key, and the proof too?
  else without it
    H->>A: is this the fingerprint of your server?
    A-->>H: yes
  end
  Note over H,S: a new connection, which needs a certificate of that CA
  H->>S: POST /v1/join: name, signing request, a proof with the key if there is one
  alt the proof is right, and the name is free
    S-->>H: a certificate
  else
    S-->>H: wait
    A->>S: approve, after comparing the fingerprint of the host
    H->>S: POST /v1/join again, every now and then
    S-->>H: a certificate
  end
```

## After joining

`caravel agent connect`, in `src/uplink/mod.rs`. The server looks up the host in its list at every request, so one that was removed is out at once.

```mermaid
flowchart TD
  start(["Each turn"]) --> disk{"Was this disk copied<br/>from another machine?"}
  disk -- yes --> anew["Make a new key"] --> join
  disk -- no --> cert{"Is there a certificate?"}
  cert -- no --> join["POST /v1/join"]
  cert -- yes --> old{"Older than a month?"}
  old -- yes --> renew["POST /v1/renew, with a new key"]
  old -- no --> reports["POST /v1/reports,<br/>one for each file in outbox/"]
  reports --> line{"Is the connection open?"}
  line -- no --> open["GET /v1/connect: a WebSocket,<br/>for being online and for commands"]
  line -- yes --> wait(["Wait: for a report, a change of<br/>the settings, or the end of the connection"])
  open -- "it does not open" --> hello["POST /v1/hello, and try again later"]
  open --> wait
  hello --> wait
  join --> wait
  renew --> start
  wait --> start
```

If the server answers that it does not know this host any more, the host stops all commands that came from there.

## Who may ask for what

What the port 9140 answers to whom. The code is in `server/src/http.rs`, and the rights are in `server/src/rights.rs`.

```mermaid
flowchart LR
  anyone["Anybody"] --> open["/v1/join/start<br/>/v1/join<br/>/install<br/>/v1/releases/newest<br/>/v1/releases/{version}/{name}"]
  host["A host that joined,<br/>by its certificate"] --> hosts["/v1/connect<br/>/v1/hello<br/>/v1/renew<br/>/v1/reports"]
  host --> reads
  token["An access token"] --> reads["/v1/modules/find<br/>/v1/modules/versions<br/>/v1/modules/get"]
  token -- "tokens add --facts" --> facts["/v1/facts"]
  token -- "tokens add --publish" --> publish["/v1/modules/offer<br/>/v1/modules/publish"]
  token -- "tokens add --command" --> commands["/v1/commands/hosts<br/>/v1/commands/run<br/>/v1/commands/look<br/>/v1/commands/list<br/>/v1/commands/cancel"]
```

## A command

From the command line of the server, a laptop or the web GUI. All three only write it to the database, and `let_out` in `server/src/db/commands.rs` is the only place that lets it out.

```mermaid
sequenceDiagram
  actor A as Admin
  participant D as Database
  participant S as caravel-server run
  participant C as caravel agent connect
  participant P as caravel agent command
  A->>D: the command, its hosts, and the entry in the audit log
  A->>S: look
  S->>D: waiting to running, for hosts that are online,<br/>if whoever sent it still may
  S->>C: run: ID, command, seconds left, timeout
  C->>C: write the ID to the disk: it never runs twice
  C->>P: start
  P->>P: run it in a shell, and write its output to files
  loop while it runs
    C->>S: a piece of the output
    S->>D: store it
    S-->>C: want: how much is here
  end
  C->>S: done: how it ended
  S->>D: the result
  S-->>C: stored: the output can go
  A->>D: read the results
```

Both sides write it down before they act. If a connection breaks, the server only asks what became of the command, and never sends it again.

## The states of a command

Each host has its own state for a command (`State` in `protocol/src/commands.rs`).

```mermaid
stateDiagram-v2
  [*] --> waiting
  waiting --> running: sent
  waiting --> expired: not sent in time
  waiting --> canceled: canceled, or whoever sent it may not any more
  running --> ok: exit code 0
  running --> failed: another exit code
  running --> timed_out
  running --> canceled: stopped by the host
  running --> refused: the host takes no commands
  running --> unknown: nobody can tell
```

`unknown` can still become another state if the host answers later.

## A module

`Caravel.lock` is in the repository of the project, and decides. Whoever takes over a server or a repository of a module can only withhold a version, or offer a new one.

```mermaid
sequenceDiagram
  actor A as Author
  participant S as Server or git
  actor U as User of the module
  participant R as Repository of the project
  participant H as Host
  A->>S: caravel module publish --tag v1.2.0
  Note over S: a version is never replaced
  U->>S: caravel module add
  S-->>U: the code, and a binary for each system
  U->>R: Caravel.toml: which version<br/>Caravel.lock: its commit, or its SHA-256
  H->>R: get the newest code
  H->>S: get what Caravel.lock names
  S-->>H: code and binary
  H->>H: is that what Caravel.lock says?
  H->>H: run it, and compare a binary again before each run
```

The code is in `src/module/`: `lock.rs` for `Caravel.lock`, `git.rs` and `hosted.rs` for the two ways, and `release.rs` for the binaries of a module in git. On the server it is in `server/src/modules/`.

## A new version of Caravel

```mermaid
sequenceDiagram
  participant G as GitHub
  actor O as Whoever holds the signing key
  participant S as Server
  participant H as Host
  O->>G: push the tag
  G->>G: build and test, and make a draft with SHA256SUMS
  O->>G: check the draft, sign SHA256SUMS, publish
  S->>G: caravel-server releases add
  S->>S: is it signed? is every file as listed?
  Note over H: caravel agent upgrade, by hand or sent by the server
  H->>S: /v1/releases/{version}/{name}
  S-->>H: SHA256SUMS, its signature, the package
  H->>H: is it signed, by a key that this program knows?
  H->>H: does the package have the hash of the list?
  H->>H: unpack it, and see if the new program starts
  H->>H: install the package
```

The host does not trust the server with this: the keys are in the program (`protocol/src/signed.rs`), and `src/upgrade.rs` checks everything again.

## Secrets

Each file with secrets has a key pair, and each of its readers a copy of the private half, which only they can open. The server has no part in it. The code is in `src/secrets.rs` and `src/secrets/lock.rs`.

```mermaid
flowchart LR
  subgraph repo [Repository of the project]
    toml["Caravel.toml<br/>who should be able to read what,<br/>and the public key of each file"]
    lock["secrets.lock<br/>the private key of each file,<br/>once for each reader"]
    web["data/web1.cvl"]
    shared["data/smtp.cvl"]
  end
  person["A person<br/>with a global key"]
  web1["web1<br/>with its private key"]
  db1["db1<br/>with its private key"]
  person -- "caravel secrets rekey" --> lock
  toml -. "says for whom" .-> lock
  toml -. "public key, to encrypt" .-> web
  toml -. "public key, to encrypt" .-> shared
  lock -- "keys of both files" --> web1
  lock -- "key of data/smtp.cvl" --> db1
  web -- "can decrypt" --> web1
  shared -- "can decrypt" --> web1
  shared -- "can decrypt" --> db1
```

Every host has the whole repository, so `db1` has `data/web1.cvl` too, but cannot read the values in it.

## The web GUI

With a password, `/sign-in` compares it and gives the browser a cookie. With OpenID Connect, somebody else says who it is. The code is in `server/src/web/oidc.rs` and `server/src/web/sessions.rs`.

```mermaid
sequenceDiagram
  participant B as Browser
  participant S as Server
  participant P as Provider, such as Entra ID
  B->>S: /sign-in/oidc
  S-->>B: go to the provider, with state, nonce and a hash, and a cookie
  B->>P: sign in there
  P-->>B: go back, with state and code
  B->>S: /sign-in/oidc/done
  S->>S: does the state belong to the cookie?
  S->>P: code, verifier and secret
  P-->>S: who it is, with roles and groups, and a refresh token
  S->>S: which role is that? none: refused
  S-->>B: the cookie of a session
  loop every 5 to 60 minutes, when a page is asked for
    S->>P: refresh token
    P-->>S: still allowed, and with which role
  end
```

## The database

The tables of the server, in `server/src/db.rs` and the files in `server/src/db/`. Everything else is in files: the modules and packages, and the keys.

```mermaid
erDiagram
  hosts ||--o{ runs : reported
  hosts ||--o{ packages : "has installed"
  hosts |o--o{ command_hosts : "was sent to"
  commands ||--o{ command_hosts : "one for each host"
  commands ||--o{ command_output : printed
  admins ||--o{ sessions : "is signed in with"
  tokens ||--o{ rights : may
  modules ||--o{ module_files : "consists of"
  releases ||--o{ release_files : "consists of"
  followed {
    text name "repositories to get modules from"
  }
  audit {
    integer number "only grows: triggers refuse any other change"
  }
  store {
    text id "the mark of the folder with the files"
  }
```

`packages` and `runs` go with their host. `command_hosts` stays, with the name that the host had.

## The docs

A resource, a command or a setting is described once, in the `///` comment above it in the code. Everything else about it is generated from there, and committed, apart from the manual pages. The guide and the tutorials are written by hand.

```mermaid
flowchart LR
  comments["/// comments in src/, server/<br/>and the crate caravel-extras"]
  hand["written by hand:<br/>docs/src/guide, docs/src/server"]
  comments --> docs["src/docs.rs<br/>and the files in src/docs/"]
  docs -- "gendocs, gendocs_server" --> reference["docs/src/reference"]
  docs -- gendocs --> skills["skills/<br/>the parts between markers"]
  docs -- gendocs --> types["types/<br/>for editors"]
  docs -- "genshare, genshare_server" --> man["manual pages and completions,<br/>only in the packages"]
  comments -- clap --> help["--help"]
  reference --> book["The Caravel Book<br/>docs/src, with SUMMARY.md as its menu"]
  hand --> book
  skills -- "caravel ai skill" --> assistants["AI assistants"]
  docs -- "caravel editor types,<br/>with the modules of the project" --> editors["Editors, through luau-lsp"]
  docs -- "caravel module build" --> modules["docs/ of somebody's module"]
```

`gendocs` and the others are in `examples/` and `server/examples/`, and run with `cargo run --example gendocs`.

## What checks the docs

All of these are tests in Rust, but for the last two.

```mermaid
flowchart LR
  docsrs["tests/docs.rs<br/>server/tests/docs.rs"]
  agreement["tests/agreement.rs"]
  docsrs --> a["Does everything public have a comment?"]
  docsrs --> b["Are the generated files up to date?"]
  docsrs --> c["Is every lua example valid, and laid out as agreed?"]
  docsrs --> d["Is every page in SUMMARY.md?"]
  docsrs --> e["Do the commands in the skills exist?"]
  agreement --> f["Do the commands in the docs exist,<br/>and do the messages in them match the programs?"]
  build["npm run build, in site/"] --> g["Is there a broken link?"]
  people["The tutorials, run again in containers"] --> h["Does each step show what its page says?"]
```

## The website

Only a release changes the website. It has the book of each release from 0.4.0 on, all built with the website code of the latest one.

```mermaid
sequenceDiagram
  actor O as Whoever holds the signing key
  participant P as .github/workflows/pages.yml
  participant A as site/build-all.mjs
  participant B as site/book.mjs
  participant W as GitHub Pages
  O->>P: scripts/sign-release.sh starts it, after publishing the release
  P->>P: check out the latest release,<br/>and take docs/src out of the tag of each one
  P->>A: all books
  loop for each release, the newest first
    A->>B: docs/src of this release
    B->>B: titles, links and the menu, as Starlight wants them
    B-->>A: pages
    A->>A: Astro makes HTML: the newest in /caravel/,<br/>others in a folder such as /caravel/v0.5.0/
  end
  A-->>P: site/dist
  P->>W: publish
```

While writing, `npm run dev` in `site/` shows the book as it is on this computer, and converts a page again when it changes.
