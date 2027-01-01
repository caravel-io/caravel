# Devlog

What was built for each release of Caravel, and what was tried and taken out again. What changed for users, and what to do before an upgrade, is in
the [release notes](https://github.com/caravel-io/caravel/releases).

| Release | Name | Date | Lines of Rust | Tests in Rust |
|---|---|---|---|---|
| 0.1.0 | Maiden Voyage | 2026-12-26 | 19,100 | 187 |
| 0.2.0 | All Hands | 2026-12-26 | 21,400 | 205 |
| 0.3.0 | Night Watch | 2026-12-26 | 23,600 | 227 |
| 0.3.1 | Second Watch | 2026-12-26 | 23,700 | 229 |
| 0.4.0 | Flagship | 2026-12-28 | 52,800 | 465 |
| 0.5.0 | Full Cargo | 2026-12-29 | 62,300 | 516 |
| 0.6.0 | Aye Aye, Captain | 2026-12-29 | 73,600 | 644 |
| 0.7.0 | Permission to Board | 2026-12-30 | 79,400 | 702 |
| 0.8.0 | Shipshape | 2026-12-30 | 82,900 | 746 |
| 0.9.0 | Buried Treasure | 2027-01-01 | 93,800 | 860 |

The lines include the tests and comments. The tests on whole systems, which are shell scripts, are not counted.

## 0.9.0: Buried Treasure

A release about secrets, the code that people write, and looking after many hosts.

- **Secrets were designed anew, twice.** At first, every value was encrypted for each of its readers, so a short password for a thousand hosts took more than a hundred thousand characters. Now each data
  file has one key, and only that key is encrypted for each reader. `secrets.toml` says who can read what, `[tags]` put hosts in groups, and `caravel secrets rekey` applies a change by hand.
- **`unseal()`** came out of a question about a tutorial: why can a host not read the port in a file, only because there is also a password in it that is not for this host? Now it can, and
  only `data.unseal()` needs the right key.
- **`caravel fmt`** writes all code in one style.
- **Handles** read their properties when the code asks for them, and `File.get` looks at something without managing it.
- **`keep`** is a list of what `purge` leaves alone in a folder. Before, a file could only stay in a purged folder if it was in the project too, which a file from a template or from certbot never is.
- **The web GUI** finds hosts while somebody types, by text or by an expression over their facts. It upgrades hosts and the server itself, and access tokens belong to accounts.
- **A program of a module is always made from the code beside it.** `caravel module build` relied on cargo, which goes by the time of files. Code that was copied with an old time, as `rsync -a` does, was taken for compiled, and the
  old program ran. Somebody who read the tutorial found out, as it said that this cannot happen.
- **Ten readers went through the docs**, each an AI with the background of another kind of person, and did every tutorial in containers. Much of what they stumbled over was in the program and not in the text.
- **Tech dives** in the book: articles about how single parts of Caravel work, and why they are built like that.
- The people in the examples were Anne, Jack and Grace for two days. Nobody could tell that these were examples, so now they are `blackbeard`, `mary`, `francis` and `calico`.

## 0.8.0: Shipshape

A release for everyday work on a project.

- **`caravel validate` became two commands.** It did a little of both, depending on options such as `--no-run` and `--facts`, so it was hard to say what had been checked. `caravel lint` finds what is wrong on every host and needs nothing, and
  `caravel validate` checks the code with the facts of each host.
- **`caravel init`** makes the folders that we recommend, and asks its questions with a menu for the arrow keys.
- Manual pages and completions for shells, made from the same texts as `--help` and the book.
- An extension for Zed, and snippets there and in Neovim.
- A review of the whole code. Large files were split, and what was written in two places is now in one, or has a test that compares the two.
- Diagrams of how everything is put together, with a test that compares them with the code.
- Caravel began to refuse what nobody can mean, such as deleting `/etc`.

## 0.7.0: Permission to Board

- **Signing in to the web GUI with OpenID Connect.** The book has the steps for Entra ID, Okta, Authentik, Google and Auth0, and for any other provider.
- **Commands on hosts from the web GUI**, with pages that show what became of each.
- `splay`, a random delay for the agent, was taken out. It is worth having once hosts get their code from the server, and until then it was one more setting to explain.
- The guide was gone through step by step. Since then, the tutorial about several servers shows how to set one up by hand before there is a script for it.

## 0.6.0: Aye Aye, Captain

- **Commands on hosts.** `caravel-server command run` and `caravel command run` run a command on many hosts over the connection that each of them keeps open. The
  threats were written down before the code. The hardest part was the promise that a command never runs twice, also if the server or the host stops in the middle.
- **`caravel.try`**, for the part of a run that may fail, and `[events]` for manifests that run after every run, or after one that failed.
- `Package` installs a `.deb` or `.rpm` from a file or an address.
- `caravel module publish --tag` is one command for a server of your own and for GitHub or GitLab.
- The website has the book of every release since 0.4.0.
- There is no 0.5.1. It was planned, and overtaken by this release.

## 0.5.0: Full Cargo

- **Modules on the server.** It stores them, and hosts download from it what is in `Caravel.lock`.
- **Tools for those who write modules**: `module test` applies each example twice in a container, and fails if the second run changes anything. `module outdated` and `module update` say what is new.
- **Signed releases.** The key is not on GitHub: every release is signed by hand. The server can keep versions of Caravel and hand them to its hosts.
- One command installs Caravel from the server and has the host join.
- `names` of `Package` was taken out. Since then, `name` takes one package or a list.
- This was the first release without macOS. Nobody used it there, and it held up every release. The code still has to compile on a Mac, so that it can come back.

## 0.4.0: Flagship

The largest step so far: the code more than doubled.

- **`caravel-server`**: hosts join with certificates of their own and send facts and reports. With it came the web GUI, accounts, the audit log and backups.
- **Modules in Rust**, each a program of its own, and the crate `caravel-devkit` to write them with.
- **The extras**, such as `Tidy`, `KnownHost` and `LogRotate`, and resources for SELinux.
- **`caravel history`** keeps what a file was before Caravel changed it.
- **A night of trying to break things.** Every core resource was tested with as many combinations as possible, which found about 100 bugs. Each got a test.
- Getting it out took an evening. The tests passed on our machines and failed on those of GitHub, which have another kernel and smaller pages of memory.

## 0.3.1: Second Watch

Small improvements after the first time that somebody followed the tutorial about the agent: clearer settings, and a status that says why a run could not begin.

## 0.3.0: Night Watch

- **The agent**, which applies the code every 30 minutes from a folder or a git branch.
- `/etc/caravel/config.toml` for its settings.
- Only one run at a time changes a system, and a run that is stopped lets `apt` or `dnf` finish first.
- A container to practice in, for the tutorials.

## 0.2.0: All Hands

- **Modules from git**, with the exact commit in `Caravel.lock`.
- **Roles and profiles** as the way to arrange a project.
- `init`, `validate` and `apply` became the main commands. They had been in a group called `project`.
- **The output of a run** got the form that it still has: one line for each change, which can be searched and is never redrawn.

## 0.1.0: Maiden Voyage

The first commit, on December 25, had `caravel apply` and four resources: `File`, `Exec`, `Package` and `Service`. A day later, there were fifteen, and with them

- projects with `Caravel.toml`, and templates written in Luau;
- encrypted secrets;
- modules in Luau;
- the book, made from the comments in the code, and the plugin for Neovim;
- tests on every supported Linux.

Two things did not last. The website was built with mdBook for a few hours, and then with Starlight. And for three minutes, the book was called The Caravel Tome.
