# Security of the server

Read this before you change `protocol/`, `src/uplink/` or `server/`. The server collects, and runs commands on
hosts, as root: see [Commands on hosts](#commands-on-hosts).

## Who can do what

| Someone has | They can | They cannot |
|---|---|---|
| Access to the port | Ask to join, and so fill the queue up to a limit. Learn the certificate of the CA. Download the versions of Caravel that are there | Get in, see who has joined, read or send anything else |
| The pre-shared key | Let any number of hosts join, under names that are free | Take a name in use, read reports, or pose as the server |
| A host (root on it) | Send false facts and reports for that host. Download every module | See or change other hosts, choose its ID, replace another host, or publish a module |
| Access to the port of the web GUI | See the page to sign in, and try passwords, slowly | See whether there are hosts or who the admins are |
| An access token | What it was given when it was made, and never more than its account may, until it expires or is removed: read facts of some hosts, publish some modules. Download every module. With `--command`, **be root on the hosts it names** | Anything else. It cannot read runs, replace or remove a version of a module, or sign in to the web GUI |
| A followed repository of a module | Offer new versions of that module, which nobody uses until a `Caravel.lock` names them | Replace a version, offer another module, or run anything on the server |
| Write access to the folder of modules | Take modules away, or fill the folder | Change what a host runs, as the host compares hashes |
| The account of a viewer | Read facts, runs and names of all hosts, who waits, which modules there are, and that a command ran: when, by whom, on which hosts, and its states and exit codes | Change anything, run or cancel a command, see its text or its output, or read the audit log |
| The account of an admin | **Be root on every host that takes commands**, by design (owner, 2026-12-29). Let hosts in, refuse them, and read the audit log | Remove hosts, see the pre-shared key, add admins. That needs the command line, or a command on the server itself if that is one of its hosts |
| The user `caravel-server` | Everything the server can: read all reports, sign certificates | Be root on the server, through the server. Give a host that has Caravel a version that is not signed |
| Root on the server, or its CA key | The same. Root on all hosts that take commands, and so can the user `caravel-server` | |

Rules that follow, for all new code:

- **What a host sends is hostile.** Check, cut and escape it (`output::plain`, and `json` in `cli.rs`).
- **The server decides** the ID of a host and all its rights. A host is only ever what its certificate
  says: nothing in a request names a host.
- **Look the host up at every request** (`enter` in `http.rs`). A valid certificate alone is no access.
- **Ask `Rights::may`** (`rights.rs`) before anything is read or done for someone, with what it is done to. Nothing else decides, but for `let_out` in
  `db/commands.rs`: it checks the rights of who sent a command once more, in the statement that gives it to a host.
- Secrets are never arguments of a command, nor in a log or an error.

## Joining

`K` is the secret in the pre-shared key, 256 random bits. `F` is the fingerprint of the CA, 128 bits
of its SHA-256. The key is the text `cvl1-F-K`. A proof is an HMAC-SHA256 with `K` over fields that each
have their length in front.

```text
1. host -> server  host nonce                       (TLS, server not verified yet)
2. server -> host  CA certificate, server nonce, HMAC("server", CA, both nonces)
   The host checks F and the HMAC, and stops if either is wrong.
3. host -> server  name, signing request, HMAC("host", CA, both nonces, public key, name)
                                                    (new connection; the server needs a certificate of that CA)
4. server -> host  certificate, or "wait"
```

**Why it holds**

- *The host talks to the right server.* `F` is in the key, so another CA is found out in step 2. Without
  the key of the CA nobody can end the TLS connection of step 3. This holds even against someone who has
  the pre-shared key, as every host that joins has had it. The HMAC of step 2 is a second lock, and tells
  a host that its key is out of date before it sends anything.
- *Only holders of the key get in.* `K` is never sent. The HMACs that a stranger can collect in step 2
  do not help: guessing 256 bits is hopeless, and a key has one length, so there are no weak ones.
- *A proof is good for one thing.* It names its direction, the CA, the public key and the host name. In the
  middle, nobody can put in a key or name of their own. The server nonce is signed for that host nonce,
  lasts 60 seconds, and counts once.
- *Someone in the middle* can pass on steps 1 and 2, and learns nothing by it. They cannot open step 3.
- A signing request is signed with its own key. The server takes over that key and nothing else.

**Without the key**, a person closes the gap. The host shows `F` and asks, or needs it with
`--fingerprint`. The request waits, and the admin compares the fingerprint of the host's public key.
`hosts approve` acts on the very request that it showed. The host keeps asking with the same signing
request, so a replay only gets a certificate for a key that the thief does not have.

**A name in use** always goes to the queue. Replacing a host needs an admin, as it may be a thief.

**In more detail**

- The fingerprint is the first 128 bits of the SHA-256 of the certificate of the CA, or of the public key of a host,
  written as eight groups of four hex digits. To pose as another, someone has to find a second input for a given
  fingerprint, which takes about 2^128 tries.
- All keys are ECDSA P-256. The server refuses a signing request with any other kind of key.
- The server keeps no list of the nonces that it gave out, so asking for them cannot fill its memory. A nonce is
  `<time>.<random>.<HMAC over both and the host nonce>`, with a key that exists only in memory. It does
  remember the nonces that were used with a right proof, for 61 seconds. After a restart, all earlier ones are invalid.
- Proofs, and the HMAC in the nonce, are compared in constant time.
- The host makes its root of trust from the same bytes that it checked, so a file with two certificates in it cannot have
  one checked and another one trusted.
- `enroll` reads the key from a file or from standard input. There is no option for the key itself, because other users
  can see the arguments of a process. The key is not stored on the host.
- `psk rotate` writes a new file, which the server reads at every try, so the old key stops working without a restart.
- If a host that is still waiting asks again, the server finds it by its public key. If the host has the pre-shared key by
  then and the name is free, it joins, also after an admin refused it. Whoever has the key could join as a new host anyway.

## After joining

- TLS 1.3 only, with aws-lc-rs. The CA signs two kinds of certificates: for hosts (`clientAuth`) and for
  the server (`serverAuth`), and it cannot sign other CAs. So a host cannot pose as the server.
- A host is found by ID **and** public key. Removing it works at the next request.
- Certificates last a year and are replaced each month, with a new key. The server accepts the old key
  until it has seen the new one, and never again after that.
- The key and certificate of the server exist only in memory. It makes them when it starts, and daily.
- The ID of the host is in its certificate as the URI `caravel:host:<ID>`. The names of the server are in the server's
  certificate, and hosts check them.
- A host that was off for longer than its certificate is valid cannot get a new one with the old. Its identity has to be
  removed, and it joins again, with an admin who approves it because the name is in use.
- The key of the host is in `state/identity.json`, mode 0600. Reports wait in `outbox/`, mode 0700. The status
  that everyone can read holds no secrets.
- A host connects directly, and ignores proxy settings in its environment.
- `caravel agent connect` runs as root, as a separate process. It reads short JSON answers from the server and
  starts nothing.
- If the firmware has a number for the machine, the host remembers it. When it differs, as on a copied
  disk, the host drops its identity and its waiting reports, and asks to join as a new one.

## Limits

| What | Limit |
|---|---|
| Failed tries to join, and new requests in the queue | 20 a minute for each address (IPv6: each /64) |
| All requests to join; requests of one host | 3000 a minute for each address; 600 a minute |
| Hosts that wait, without the key | 1000, and 100 for each address. All that wait are forgotten after 7 days without asking |
| Connections without a certificate | 2000, 100 for each address, 60 seconds each |
| Connections of one host; reports being received | 8; one, and 32 in all, of which 4 are unpacked at once |
| A report | 2 MB compressed, 16 MB unpacked, 1 MB each of facts and resources. The parser limits nesting |
| A version of a module | 10 MB of code, 8 binaries of `file_size` (50 MB) each. 10,000 versions, `size` (5 GB) in all |
| Uploads and downloads of modules | 2 and 64 at once; one and 2 for each token or host |
| Downloads of versions of Caravel | 64 at once for hosts, one each; 32 for strangers, 8 for each address, who may ask 300 times a minute |
| Kept for one host | 64 MB of runs, and one list of packages |
| A list of packages | 20,000 packages, 4 MB of text; names and versions are cut to 200 characters. Another list counts 10 times a minute, as replacing one takes a while in the database. More are ignored, and the next report has the whole list again |

Connections without a certificate have places of their own, so strangers cannot take those of the hosts. A host needs one
of the strangers' places only until its TLS handshake is done. A client has 20 seconds for the handshake and for the head of
each request, and 30 seconds for the body.

Whoever is refused may finish sending first, or many clients would only see that the connection broke. The server reads up to 1 MB more of it, for at
most 5 seconds, and keeps none of it. What says that it is larger is not read.

What the server does with a report:

- It unpacks at most 16 MB, whatever the compressed data claims.
- It reads only the fields that it knows, and refuses wrong types. Texts are cut to a maximum length.
- It stores a run once, by its run ID, for the host of the certificate. The same ID from another host is another run.
- The list of packages says what a host could be attacked with, so it is only on the server and nowhere that everyone can read. A
  host turns it off with `package_info = false`, and then the server deletes it. That always counts, whatever the limits say.
- The commands escape control characters before they print anything that came from a host, so a host cannot control the
  terminal of an admin. JSON output is escaped too.
- When the server has an error of its own, the client only gets to know that there is one. The details go to the log.

## The server's own machine

- The service has its own user and no capabilities. systemd lets it write only to
  `/var/lib/caravel-server` (mode 0700, files 0600).
- `sudo caravel-server ...` gives up root before it opens the database or a key, so that a server that was
  taken over cannot trick root through files that it owns. Only `init` and `upgrade` keep root. `init`
  writes in `/etc` and starts the service, and makes the data as the other user. `upgrade` installs a package, and never opens the data.
- `caravel-server backup FILE` is two processes. The one that stays root only writes the new file, mode 0600, and never opens the data. It starts itself
  again as `backup -`, which gives up root and writes to standard output. The backup has the CA key and is in the audit log.
- The unit also has `NoNewPrivileges`, a read-only system, no access to home directories or devices, a filter for system
  calls, and only the address families for IP and Unix sockets. See `packaging/server/caravel-server.service`.
- The database is created with mode 0600 before SQLite opens it.
- `server.toml` belongs to root and everyone can read it, as it holds no secrets.
- All SQL is in `db.rs` and `db/`, with bound parameters.

## The audit log

Every action of an admin is in the table `audit`: who, when, which way, what, and to what. So is what happens without one (owner, 2026-12-30), such as a host that joins, or a
failed sign-in.

- **A new action of an admin takes a `By`, and calls `note` in the transaction that does it**, all in `db/`. So there is
  no action without an entry, and no entry for what did not happen. What is done to a file goes through `noted`.
- Triggers in the database refuse to change or delete entries, so a mistake in our own code cannot do it. They do not stop
  someone who can write to the file.
- On the command line, `who` is the user who logged in, by the kernel (`loginuid`), or by `SUDO_USER` without it. Root can
  claim to be anyone, so this tells honest admins apart, and does not convict a dishonest one.
- Entries hold no secrets. They are cut and escaped when they are printed, as everything else is.
- **What happens without an admin goes through `note_some`, never `note`**, as it could fill the disk, and the log is never shortened. It takes 100 entries a day of each action for each
  `who`. What strangers do is in `OF_STRANGERS`, and has 100 for all of them together, as they can come under any name and from any address. The last entry says that there was more.
  - Each request for facts is an entry, also one for a later part of an answer, as whoever asks says where it begins.
  - A stranger can use up the limit to hide what they do next in the same way. The journal still has it, except for wrong tokens. Failed sign-ins count for each account, so tries for one do not hide those for another.
    Those of names without an account count together, as somebody whom the provider knows can change their name there.
  - A name that is not that of an account is `an unknown name`, as people type passwords in the wrong field.

## Rights

A right is an action and a scope: `publish_module` on `apache`, or `read_facts` on `web*`. All of this is in `rights.rs`:

- `Action` lists all actions. `Rights::may(action, on)` is the only place that decides. Without a right that fits, the answer is no.
- A token has its rights in the table `rights`. The two roles of the web GUI and the hosts have fixed ones, in `rights.rs`. A role
  that an admin puts together would be a third way to fill the same list, and is not built.

**Rules for new code**

- **A new action is a new `Action`, and a new option of `tokens add` that someone has to type.** It never comes with a token that
  is there already, nor with another action. A word in the table that this version does not know gives nothing.
- A scope is the name of what it is about, and only `*` in it is special. Compare it with the name that the server found in its database, or that it
  is about to store, and not with a text that means the same.
- Commands do not ask for rights. Whoever may run `sudo caravel-server` can do everything.

## Access tokens

People and CI use them for `caravel validate`, and to read and publish modules. The text is `cvlt1-F-S`, with the fingerprint `F` of the CA and
256 random bits `S`. The server keeps the SHA-256 of `S`, so a stolen database has no tokens in it.

- **A token has the rights that were given to it when it was made**, and no others, apart from reading modules. See [Rights](#rights).
- **A token belongs to an account, and never may do more** (owner, 2026-12-30). `add_token` compares its rights with those of the role. The trigger `an_account_may_do_less` deletes tokens that may more than the
  role after a change, and all of them after a reset, as whoever knew the password can have made one. They go with the account, by the database. Whatever ends a token also ends the commands that came with it.
- In the web GUI, people make tokens for themselves only: the owner is the one of the session, and never from the form. **A stolen session can make a token that outlives it.** That is in the audit log and on
  the page of the account, and `admins reset` ends it. An admin's session is root on all hosts anyway.
- **What the provider says about someone reaches their tokens only at a sign-in or during a session.** Somebody who left the organization and never signs in again keeps their tokens until these end, or somebody removes the account.
  With `tokens_need_sign_in`, the tokens pause if they did not sign in for that long, and with `pause_tokens` when the provider refuses them during a session. Both are off by default (owner, 2026-12-31), as a refusal
  (`invalid_grant`) can also be a new password: OpenID Connect has no word for a disabled account. A refusal sets `seen_at` of the account to null, and a sign-in sets it again. **Tokens of people from a provider that is not the one in the settings never work**, whatever these two say (owner, 2026-12-31). `TokenRules::sql` is the condition, and **every query
  that lets a token do something needs it**: signing in with it, letting commands out, and ending them. Local accounts are not concerned.
- **A token can have no end** (`--for forever`, "No end"), also one that runs commands (owner, 2026-12-31). It is then good until somebody removes it or its account. It is never the default.
- **The certificate of a host never gives the facts of another host.** A connection with the certificate of a host only ever has the
  rights of a host, also if it sends a token that works: it can read modules. The other routes for tokens refuse it, and the routes for
  hosts do not look at tokens.
- What tokens are for is on the port for hosts and not on that of the web GUI, because there the server has a certificate of its
  CA. The client asks for the CA, compares it with `F`, and only then makes the connection on which it sends `S`. So `S` goes to
  nobody else, and there is no question to answer wrongly.
- Which server is asked can come from the repository, in `[server]` in `Caravel.toml`. Whoever changes that line can make people and CI connect somewhere else, but does not get the token, as
  the fingerprint in it is not theirs. The name of the server is no secret, and in a public repository everyone can read it.
- The facts are sent compressed. The client unpacks at most 8 MB for each answer, so a small answer cannot fill its memory.
- The token is looked up at every request, so one that was removed or has expired is out at once. Making and removing one is
  in the audit log. Each use is in the log of the service.
- `S` is found by its hash. How long that takes says something about the hash at most, and nothing about `S`.
- The client takes a token from a file or from standard input, as other users can see arguments.
- An answer stops after 2 MB and the host that goes past it. The client asks for the rest, and stops if the server does
  not get any further. At most 4 answers are made at once. An address gets 20 wrong tokens a minute, and a
  token 300 requests.
- **The server gets no code.** It would have to run it. The facts of a host are hostile on the computer of the admin too:
  they are only data there. They cannot lead `require` out of the project, and messages are escaped. A host can send facts
  that make the code fail for that host, or that say it has another name. The names in the result are those of the server.

## Modules

The server keeps versions of modules, and hands them out. **It never runs, compiles or unpacks anything from a module**, also not when
it follows a repository. What is in them decides what root does on every host, so this is what the design has to hold up:

**`Caravel.lock` decides, not the server.** It is in the repository of the project, and has the SHA-256 of the code and of the binary for
each system. A host compares before it unpacks, keeps or runs anything, and compares a binary again before each run. So whoever
takes over the server, its folder or a token can only offer something new, or withhold what is there.

**What a version is**: a name, a tag, one package with the code, and one binary for each system. The package (`protocol/src/package.rs`)
is compressed JSON with paths and contents. There is no tar or zip, so there are no links, owners, modes or devices that a host would have to refuse.

**Rules for new code**

- **A version is never replaced.** The same name and tag with other files is refused, also after an admin removed that version. For
  that, the row and the hashes of a removed version stay in the database.
- **Check a version with `HostedModule::check`** (`protocol/src/module.rs`) before anything else is done with it, on the server and on the host. Names,
  tags, systems and hashes have fixed forms there, without `/` and without a dot at the start.
- **No path is made from what someone sent**, except from a SHA-256 of 64 lowercase digits.
- **Reading a module takes the certificate of a host that has joined, or an access token that works**, and no right (owner, 2026-12-29). There is no setting to open
  it to anyone else.
- Which versions of a module there are (`/v1/modules/versions`) is a part of reading it. The answer has at most 300 tags, the last ones that were
  published, and none that was removed.
- **Write under a temporary name**, and rename once size and hash are right. Then add it to the database. Whatever is in the folder and not in the
  database is removed after a while.
- **Work on the folder goes through `Store`**, which looks for its mark each time. It must never hold a lock of the
  database, or a place that hosts need for something else: a dead NFS server blocks whoever touches the folder, for good.

**Threats**

| Threat | What helps |
|---|---|
| A stolen token that may publish | It adds versions of the modules in its scope. Nobody uses these until someone changes a `Caravel.lock`. Every version is in the audit log, with the name of the token |
| Somebody publishes over the module of another | The scope of the token. `--publish` has no default |
| The server is taken over | It can withhold modules. It can give wrong hashes to `module add` and `module update`, which is the moment when someone trusts it. Both print the SHA-256, as `module publish` does, so that they can be compared. Signatures would close this, and are not built |
| A version is changed on the server | The hash in `Caravel.lock`. `module update` refuses other hashes for a tag that is in there already |
| Paths in a package that lead elsewhere | Only plain relative paths, checked before anything is written, into a new folder that only the user can read |
| A package that unpacks to very much | 10 MB packed, 64 MB unpacked, 5000 files |
| Uploads that fill the disk | Limits for a file, for all modules (`file_size` and `size`) and for the number of versions. They are checked against the sizes that the sender names, and the upload ends at these. 1 GB of the disk, or a twentieth, stays free. Two uploads at a time |
| Uploads or downloads that never end | 20 seconds without data, or 15 minutes in all, end them. They have places of their own, so hosts can still join and report |
| A host that downloads without end | Two at a time for each host, 64 in all, and the 600 requests a minute |
| A host or a token reads modules that it does not use | Accepted. Modules are code, and hold no secrets |
| Two servers use one folder | The mark has a random ID, which must be the one in the database |
| The folder is a mount, and it is not there | See below |

**The folder** can be on another file system, such as an NFS mount. `caravel-server init` or `modules init` puts a mark in it, the file
`.caravel-modules`. Each time, `Store` opens the folder once, looks for the mark in it, and does everything else relative to that open
folder. So if the mount is not there, nothing is written into the empty folder beneath, also if it goes away in between. Only
modules stop working then: the server starts, hosts join and send reports, and hosts that ask for a module get a clear answer.

The database has to be on a local disk. SQLite relies on locks and shared memory that network file systems do not have, and a
damaged database would lose the list of hosts and the audit log. The server refuses to open it on NFS, SMB, Ceph, AFS, Lustre and GPFS.

**Following a repository** is done by `caravel-server modules sync`, a command that an admin or a timer runs. The service itself never
does it. All that it connects to is the provider of OpenID Connect, if one is set, and the releases of Caravel on GitHub, when an admin clicks "Check for updates". The repository is hostile:

- Only `https://`, for git and for what it is redirected to, and no submodules. The user's and the system's git settings are not read.
- Nothing is checked out, so no filter, hook, link or file name of the repository reaches the disk. Files are read from the
  objects of one commit, by hash. Links and submodules in the module are an error.
- `prlimit` limits how large a file git may write, its memory and its time. The number and size of files are checked from the
  list, before they are read.
- The address comes from the admin. The place of the binaries can come from the repository (`artifacts` in its `Caravel.toml`), and must be `https://` then. A path on
  the server is refused, as the content of any file could end up in a module.
- So a repository can make the server ask any `https://` address that it reaches, also inside your network. It learns nothing from that: what
  comes back is only kept if it is a list of hashes or a binary that fits one, and errors go to the admin.
- Binaries must have the hashes in `SHA256SUMS` of the release. Someone who controls the repository controls both, so this only finds damage.
- A tag that has moved is a warning, and the server keeps what it has.

## Versions of Caravel

The server hands out packages of Caravel, which hosts install as root. **A version is only accepted if it is signed by the people who make Caravel**, and the
server is not one of them. Code: `protocol/src/signed.rs`, `server/src/releases.rs`, `server/src/installing.rs`, `src/upgrade.rs`. The keys and
how a release is signed are in [RELEASING.md](RELEASING.md).

What is signed is the list `SHA256SUMS`, with minisign. It has the version and the hash of every package. The public keys are compiled into Caravel and
the server. Builds for tests know another key, which is in this repository: a released program must refuse it, which `tests/distro/upgrade.sh` checks.

**A host checks everything itself.** An upgrade is the command `caravel agent upgrade`, by hand on the host, or sent by an admin with a click or with
`caravel-server hosts upgrade`. When sent, it is a command like any other, so "Commands on hosts" holds for it: who may, the audit log, and
`orchestration = false`. The button adds no power, as an admin can run any command. The host then:

1. gets the list, the signature and the package, with the certificate of the host, over the connection that it uses for everything else;
2. checks the signature, then that the version *in the list* is the one that it asked for, then the hash;
3. unpacks the package into a folder that only root can open, and runs the new program with `agent ready`. Nothing that is not signed was run until then;
4. has `dpkg` or `rpm` install the package.

Without a version named, it never takes an older one. So whoever takes over only the store of versions can keep new ones from hosts, and nothing else. Whoever
takes over the server itself can send commands, which are root on the hosts anyway, unless they have `orchestration = false`.

**A new host cannot check a signature**, as it has nothing yet that knows the keys. It gets a script from `/install`, which has the certificate of the CA in it:

- **The usual command trusts whoever answers**: `curl -fsSk https://SERVER:9140/install | sudo sh`. Whoever can change the traffic at that moment is root on the new
  host. The owner decided so (2026-12-29), as a long command would hardly be used, and the book says what the risk is.
- `caravel-server install-command --verify` prints one that compares the SHA-256 of the script first. The script is always the same for one version of the server
  and one name, so this covers the certificate in it too.
- After the script, the package comes over a connection that only a certificate of this CA can end. The other CAs of the system do not count, nor do proxy settings.
- Whoever controls the server at that moment is root on the new host. The server checked the signature when it got the package, but that
  does not help against someone who took it over. Whoever does not want that installs the package in another way, and checks the signature.
- The command has no secret. The pre-shared key is never an argument, but a file.
- Of the request, only the `Host` header is used, to choose between the `names` in `server.toml`. Nothing of it gets into the script.

**Open to strangers**, on the port of the hosts: `/install`, `/v1/releases/newest` and `/v1/releases/VERSION/FILE`. A new host has no
certificate, so they cannot be closed. They say which versions the server has, and nothing about hosts. They take no body, and names are only looked up in the database,
never used as a path.

| Threat | What holds |
|---|---|
| `releases sync` gets something false, or somebody puts it on GitHub | The signature. That is why `--from` may be `http://` |
| An old release passes for a new one | The version is in the signed list. `sync` without a version takes the one that GitHub calls the latest, and prints it |
| Strangers use up the downloads | They have 32 places, 8 for each address, apart from the 64 of the hosts. 300 requests a minute for each address |
| Versions fill the disk | They share the limits of the modules. Only an admin on the server adds any |
| A new version does not work on a system | It has to start and read the settings of the host before it is installed. If not, the host stays as it is, and the result of the command says why |

### The server upgrades itself

An admin can look for a newer `caravel-server` in the web GUI, and have it installed. The server talks to strangers and has no rights of root, and that stays
so. **What installs is another program run by systemd as root, `caravel-server-upgrade.service`, and the server can only say "go" to it**, by making the empty
file `/run/caravel-server/upgrade`. In place of a version, an address or a package, there is nothing to say. That service:

1. removes the file before anything else, and never reads it;
2. downloads the signed list from the address that is compiled into it, and checks the signature;
3. stops unless the version in the list is newer than the one that is installed;
4. downloads the package, compares its hash, and runs the new program as the user of the server, with the settings and the database that are there. If it cannot use them,
   nothing is installed;
5. has `dpkg` or `rpm` install the package, which starts the server again;
6. writes how it went to `/var/lib/caravel-server-upgrade`, which the server can read and not change.

`sudo caravel-server upgrade` does the same by hand. In a container there is no systemd, and the page shows the commands of Docker Compose instead.

| Threat | What holds |
|---|---|
| Whoever takes over the server wants root on its machine | They can only start an upgrade to the newest signed version, which is what the admin wants too |
| They start it again and again | One at a time, and systemd starts it at most 5 times in 10 minutes. Without a newer version, it only downloads the list |
| The file is a link, or a folder | It is removed by name and never opened. Its folder is made by systemd, in `/run`, where the server cannot make or replace anything else |
| GitHub, or somebody on the way, sends something else | The signature. An older list is signed too, and is refused as not newer. Whoever can do that can keep new versions away |
| A viewer, or a page of somebody else, starts it | It takes the right to upgrade the server, which only admins have, and the secret of the form |
| Looking for versions says something about this server | It asks GitHub only when an admin clicks, for a file that is the same for everyone. Nothing about the server or its hosts is sent |
| Many clicks | One look at a time, with a limit on the size and the time |
| The new version breaks the server | Step 4. `caravel-server backup` before it is for what no test finds, and the page says so |

`systemctl mask caravel-server-upgrade.path` turns it off for whoever does not want this.

## The open connection

A host that has joined keeps one connection open, a WebSocket at `/v1/connect`, on the same port and with the same certificates as everything else. Over it, the server
asks whether the host is still there, and sends it [commands](#commands-on-hosts). Joining, renewing and reports stay requests of their own. Code: `server/src/online.rs`, `src/uplink/line.rs`.

- **It begins like any request of a host**, behind `enter`: a certificate of the CA, and a host that is in the list. There is no other way in, so a stranger, a token or a
  browser never gets as far as a WebSocket.
- **A check at the beginning is not enough for a connection that stays.** The server looks at the list again as soon as the connection is registered, then every 5 minutes, and
  within a second after anything else wrote to the database, such as `caravel-server hosts remove`. A host that is not in it any more, or whose certificate has a key that no longer
  counts, is cut off then.
- **A connection ends after a day**, and the host makes a new one, so that TLS looks at the dates of both certificates again.
- **It takes one of the 8 places for connections** that a host has, and keeps it until it ends.
- **One for each host.** A new one ends the one before, which is usually dead. If the old one still answers, two machines use one identity: the server says so in its log, and the
  host that lost its place in `caravel agent status`. It tries again after 5 minutes, so that the two do not chase each other away.
- **Dead connections**: the server sends a ping every 30 seconds, and either side gives up after 75 seconds of silence. That is also often enough to keep most firewalls from dropping the
  connection as idle.
- **Messages** may have 64 KB at most, and a host may send 6,000 in a minute, pings included, as output comes in many. A message to a host may be larger, as a command of 64 KB can take six times as much in JSON. More ends the connection. A message that a side does not know is dropped, as
  versions will differ. What it says is not logged.
- **Memory**: about 19 KB for each host, measured with 5,000 (`thousands_of_hosts_are_online` in `server/tests/e2e/online.rs`). The buffers are small, and what a host does not read is not kept for it: a ping that cannot be sent within 20 seconds ends the connection.
- **After a restart of the server**, every host waits for a random time of up to 10 seconds. If that does not work, it waits longer and longer, up to 5 minutes, as for reports.
- **If it does not work at all**, because of something in between, the host still sends its reports, and tries again after a few seconds, then less and less often, up to every 5 minutes. `caravel agent status` says why.

**Who is online** is only in the memory of the service. `caravel-server hosts` asks it over the socket `service.sock` in `state_dir`. The folder is closed to all but the user
`caravel-server`, and the service asks the kernel who is at the other end: only that user and root get an answer. The socket gives nobody anything new, as this user can read the database.

## Commands on hosts

`caravel-server command run 'systemctl is-active nginx' --hosts 'web*'` runs a command as root on every
host that fits. So whoever can send one is root on these hosts, and that is the purpose of it.

The tables here are what `server/tests/e2e/commands.rs` and `web_commands.rs`, the tests in `server/src/db/commands.rs` and `tests/distro/commands.sh` attack. A new rule needs such a test too.

### The way of a command

```text
1. command line -> database   the command, its hosts, and the entry in the audit log, in one transaction
2. command line -> service    "look", over service.sock, or a request with a token, or a form of the web GUI
3. service      -> database   for each host that is online: waiting -> running, if everything still holds
4. service      -> host       ID, command, who, seconds left to start, timeout
5. host         -> its disk   the ID and the command, written through to the disk; then the journal; then it starts
6. host         -> service    output in pieces, then the exit code
7. service      -> host       "stored", and the host forgets the output, but not the ID
```

**The command line writes to the database, and the service sends.** The command line gives up root and works on the database, as all others do. The message over the socket holds nothing
but a request to look, so the socket is not a second way to give orders, and what is not in the database, with its entry in the audit log, cannot be sent. If the service does not run, the command waits
until its time is up. The command line reads the
results and the output from the database, also with `--stream`, so there is one way for them. The socket only says who is online.

**Step 3 is the only place that lets a command out.** One statement (`let_out`) changes `waiting` to `running`, for all hosts that are online, and only if the host is still in the list, the command is neither canceled nor too old, the token or the account that it
came with still works and still has the right for this host, and commands are not turned off. So the removal of a host, a token or an account, or a `cancel`, holds from the moment it is written, whether or
not anybody told the service. There is one more look right before the command is written to the connection (`may_go`), as it may have waited behind others.

Writing to a host that does not read can take long. If the host is removed or replaced meanwhile, the connection is cut in the middle, without a goodbye: that would take along what is
still to be sent.

### At most once

There are two records, and **each alone is enough** to keep a command from running twice:

- The server writes to its disk that a command is sent **before** it sends it (`synchronous=full`, only for this), and never sends such a command again, whatever happens afterward. On a new connection it only asks (`want`) how it stands with those that have no
  result, and no new command goes there before that. A host that does not know the ID first writes it down as one that will never run, and then says `unknown`.
- The host creates a file with the name of the ID, which must not exist yet, and writes it through to the disk **before** it starts. For an ID that it has, it only says what it knows.

| What happens | Result |
|---|---|
| The server dies before that is on its disk | The host never got it. It is sent when the server is back, unless its time is up |
| The server dies, or the connection breaks, after that and before the host has it | `unknown`. It did not run, but the server cannot tell, and does not send it again |
| The host dies after it wrote the ID, before or while the command runs | `unknown`, from the host itself once it is back. It does not look whether the command had begun |
| The host dies after the command ended, before it said so | The result is on its disk, and it sends it later |
| The server dies before it stored the result | The host has not heard "stored", and sends it again. The same result twice changes nothing |
| **The server is restored from a backup** | `caravel-server backup` marks everything that waits as `canceled` in the copy, so nothing old begins to run. With a snapshot of the whole machine, a command that still waits can be sent again: the file on the host stops it if it ran, and if it was canceled in between, it runs. It cannot be older than its `--wait` |
| **A host is restored from a backup** | It has lost its files, but the server does not send again what it sent |
| Both are restored to before the command | It can run again. Nothing is left that knows of it |
| A host never says how it ended | `unknown`, 2 minutes after the timeout. A result that comes later still counts |
| An ID is used again | IDs are 128 random bits, made by the server. A host refuses one that it has |

A host keeps the files for 90 days, and always the last 1,000. A command waits 7 days at most (`--wait`), so no file goes while its command could still come. How long a command may wait is sent as
seconds left, so clocks that differ do not matter.

### A command with a password in it

It happens, and the program cannot tell. What it does:

- **Other users of the host do not see it in `ps`.** The shell is started as `sh -c 'c=$CARAVEL_COMMAND; unset CARAVEL_COMMAND; eval "$c"'`, with the command in the environment. Only root can read the
  environment of a process of root, and what the command starts does not inherit it. Not a file, which would have to be deleted, and not standard input, which programs in the command
  would read from. **The programs that it starts are a different matter**: `mysql -psecret` shows its own arguments to everyone, as it always does. The book has to say so.
- **On the server, too, the text can come from standard input**: `caravel-server command run - --hosts web1`. As an argument it is in `ps`, in the history of the shell, and `sudo` writes it to the log.
- **`--sensitive`** keeps the text out of the journal of the host, the audit log and all output, which then say `(sensitive)`. The server deletes the text when the last host is done.
- **The file on the host always has the whole text**, also with `--sensitive`. Only root can read it, and it is what is left to look at if somebody took over the server and used `--sensitive` to hide.
- **The journal of a host is not only for root.** The groups `systemd-journal`, `adm` (Debian and Ubuntu) and `wheel` (the RHEL family) can read it. Without `--sensitive` it has the whole text.
- **The page Logbook has no text of commands.** Its search does not look in it either, so a match says nothing about it. It shows who ran something, when, on which hosts and with which ID, which is a link to the page of the command. There, only those who may run commands
  see the text. So one place decides who gets to read it.
- Every host that gets the command knows the password, and so does root there. With `'web*'` that includes a host that somebody let in with the pre-shared key under the name `web-x`. The question before it runs therefore shows the names.
- **Keys of Caravel are refused**: a pre-shared key (`cvl1-`), an access token (`cvlt1-`), an age key (`AGE-SECRET-KEY-`) and a private key in PEM. No command needs one, and each is worth more than the command. The list is in `protocol/src/keys.rs`, which a published module and `caravel secrets` ask too.

### Who can do what

| Attacker | What they can do | What stops them |
|---|---|---|
| On the network | Break connections, so that commands wait, expire or end as `unknown`. See when a host gets something, and roughly how much | TLS 1.3 with certificates on both sides, and no early data. They cannot read, change or add anything |
| Someone who replays or reorders messages | Nothing | TLS counts its records. Even inside the connection, an ID runs once, and pieces of output have an offset, so a piece that does not fit is refused |
| A stranger, or the pre-shared key | Join as a new host, and then receive what is sent to a pattern that fits its name | Commands are no route on the port of the hosts that is open without a certificate. The names are shown before a command is sent. Do not send passwords to patterns |
| Root on one host | Read the commands for that host. Lie about their results. Send output that never ends | The server only takes a result for a command that it sent to the host of this very connection, and that has none yet. All limits below. It cannot name another host, and never learns which others got the command |
| A stolen token from a laptop | Be root on the hosts that its patterns fit, until it is removed or ends | It has to be made with `--command HOSTS`, which no token has by itself. It lasts 30 days unless told otherwise. It sees only commands of its own. Each is in the audit log with its name. Removing it stops what waits and what runs |
| A viewer of the web GUI | See which hosts are online, and that a command ran: when, by whom, on which hosts, how it ended and its exit code | They get neither its text, its output, nor what the host said about it, as each can hold a secret. All that changes something needs `RunCommands` |
| An admin of the web GUI | Be root on every host that takes commands. That is what the role is | Nothing, by design. Each command is in the audit log, and in the journal and a file of the host |
| Someone with a stolen session or the password of an admin | The same | See [In the web GUI](#in-the-web-gui) |
| Whoever took over the service, but is not root there | **Root on every host that takes commands.** Change the database, so also hide it there | `orchestration = false` on a host, which only root there can change. The journal and the file of each host, which the server cannot change. Commands signed by a person would close this, and are for later |
| Whoever has a backup file | Read old commands and output, and what they hold. With the CA key in it, pose as the server to hosts that they can redirect, and so run commands | Only root can read the file that `backup` makes. A stolen backup is a stolen server: make a new CA |
| A cloned disk of a host | One of the two gets a command, and nobody knows which | A machine with a number in its firmware joins anew. For the others, see "One for each host" above: the server sends no commands for an hour to an identity that two machines used at the same time. It forgets that when it restarts, and notices again when both connect |
| Two servers from one disk | Each sends what waits in its own copy | The file on the host: whichever comes second is refused |
| Output that attacks the terminal or the log of the admin | Nothing | Control and direction characters are written out, in text and in JSON alike. With `--stream`, every line begins with the name of the host, which the server adds, so no host can pass its lines off as those of another |

### Limits

| What | Limit | Past it |
|---|---|---|
| Text of a command | 64 KB | Refused before it is stored. Linux allows 128 KB in one variable |
| Waiting | 10 minutes, `--wait` up to 7 days | `expired`, and never runs |
| Running | 5 minutes, `--timeout` up to 24 hours | Its whole process group gets SIGTERM, and SIGKILL 2 seconds later. A process that left the group gets no signal, as with `Exec`, and nothing waits for it. Nobody reads its output after a stop, so it gets SIGPIPE when it prints. Only after a command that ended by itself does a `cat` go on reading, for daemons |
| At once on a host | 8 | `refused`, with the reason. It does not queue there, where nobody could see it |
| Output on the host | The first 1 MB of each stream, in a file for root. The rest is read and thrown away, and counted | Says how much is missing. The disk of the host cannot fill, and the command is not blocked |
| Output that waits on a host for the server | 100 MB | The oldest goes, and the result says so |
| A message | 64 KB from a host, and 400 KB to one | The connection ends |
| Output in the memory of the server | One piece for each host, and 64 being stored in all | The server does not read on, so TCP slows the hosts down |
| Output of one command, from all hosts | 100 MB | Of further hosts only the first 4 KB is kept, and it says so |
| Output in the database | 1 GB, and the 1 GB of free disk that modules leave too | The oldest output goes, and the results stay. Without that room, no more output is kept |
| Commands that wait or run | 100 in all, 10 for each token | Refused |

### Turning it off

- **On a host**: `orchestration = false` under `[server]` in its `config.toml`. The host reads its settings right before each start. If it cannot, because of a mistake in the file, it refuses. The server cannot change this. What runs
  already goes on to its end.
- **On the server**: `orchestration = false` in `server.toml`, from the next start on. The service then marks everything that waits as `canceled`, and sends nothing.
- **`cancel ID`**: what waits never starts. What runs is stopped as at its timeout. A host that is offline stops it when it is back.
- **Removing a host** cancels what waits for it in the same transaction, by a trigger in the database, and the connection ends within a second. What runs there becomes `unknown`. A host that hears that it was removed stops what still runs.
- **Removing an account** of the web GUI, resetting its password, or taking the role `admin` from it does the same as removing a token.
- **Removing a token**, or its end, cancels all commands that came with it, where they wait and where they run. A command knows the hash of its token and not only the name, so a new token of the same name is another one.

A paused agent, or a run that is going on, changes nothing: commands are often for looking at exactly that.

### On the host

- The command runs as root, with `/bin/sh`, in `/`, with the clean environment of `Exec`, without a terminal, and with nothing on standard input.
- It gets a process of its own, `caravel agent command ID`, which reads the file and writes the result beside it. With systemd it is in a scope of its own (`caravel-command-ID.scope`), so that a command may restart or upgrade the agent and still
  has a result. The connection only passes on what is in the files. Without systemd it is only a process of its own.
- Nothing that the server says becomes a part of a path or of a line for a shell, but for the command itself. An ID is 32 hexadecimal digits, or the message is dropped, and the name of the person is only printed.
- The journal says, before it starts: `command 3f1c2ab8 from the server, by blackbeard: systemctl is-active nginx`. The name is what the server says it is. If the file cannot be written, the command is refused. The journal
  itself is not waited for: a machine that loses power can lose the last lines, but not the file.

### What is kept

| Where | What | How long |
|---|---|---|
| Database: the command, who, the hosts and the results | All, without the text if it was `--sensitive` | As the audit log, for good |
| Database: output | See the limits | 90 days, or until there is more than 1 GB |
| Host: the files | The whole text, and the output until the server has it | 90 days, and always the last 1,000 |
| Journal of the host | Who and what, without the text if it was `--sensitive` | As the journal is set up |
| Backups of the server | All that is in the database, with nothing waiting | As long as somebody keeps the file |

### From a laptop

`caravel command run CMD --server SERVER --hosts PATTERNS` asks the service with an access token, on the port for hosts, as `caravel validate` does. A new action, `RunCommands`, has the names of hosts as its scope.

- `Rights::may` is asked for every single host, with the name from the database, when the command is made and again in step 3.
- A name that the token may not use gets the same answer as a name that does not exist. A pattern only finds hosts within the scope, and the question before it runs says how many.
- With a token there is a question too, and `--yes` skips it. The service makes the command and the entry in the audit log in the same way as the command line does.
- The laptop asks for the names that fit, shows them, and then sends these names. The service takes no patterns there, so that a host which joins in between does not get a command that nobody meant for it.

### In the web GUI

The code is in `server/src/web/commands.rs`, and its queries in `server/src/db/command_pages.rs`. Whoever has the role `admin` has the action `RunCommands` on all hosts, whether the account is local or from the provider. No password is asked again.

| Address | Who | What it does |
|---|---|---|
| `GET /commands` | Those who see hosts | Lists commands. For admins, it has the form for a new one. `?hosts=` fills in the hosts, and nothing fills in the command, so no link can put one there |
| `POST /commands/check` | `RunCommands` | Shows the hosts, the exact command, and the button to run it. It stores nothing. It is a form so that the command is in no address, and so in no history or log of a proxy |
| `POST /commands/run` | `RunCommands` | Writes the command down for the hosts that were shown |
| `GET /commands/ID` | Those who see hosts | How it stands. The text and the output are only there with `RunCommands` |
| `GET /commands/ID/hosts/HOST` | `RunCommands` | All that one host printed, in parts |
| `POST /commands/ID/cancel` | `RunCommands` | Cancels it |

**What is shown is what runs.** The form with the button holds the command, the time limits, and the name and ID of every host on the page. The transaction that writes the command down compares each of them again. If one is not in the list
any more, or its name belongs to another host now, nothing is sent to any of them, and the page is shown again with the hosts of now. A host that joined since gets nothing, as it is not in the form. The form is not signed: somebody who can send it with other hosts in it could have
asked for these hosts on the page before.

**One form is one command.** The form has a random key, which `commands` keeps, `unique` for each account. A second one with the same key, from a double click, a reload or the way back, finds the first command and leads to its page. The key is looked for in the transaction that adds the command, so two at the same moment cannot
both be new.

**An account counts until the command is on its way.** A command knows the number of its account, which is never used again, so a new account of the same name is another one. The session, the account and its role are looked up in the transaction that adds the command, and the account and its role again in `let_out`. When an account is removed, is no admin any more, or has its password reset,
triggers in the database cancel what waits and mark what runs to be stopped, whichever way it came to that: `admins remove`, `admins reset`, or another answer of the provider, at a sign-in or when it is asked again. If the provider refuses somebody who is signed in, `refused` in `db/accounts.rs` does the same, although the account stays. So what somebody sent with a
stolen password ends with `admins reset`. Signing out, or a session that ends by itself, changes nothing about a command. From then on nobody asks the provider, so what waits for a host that is offline can still go out, for 7 days at most, after somebody lost their role there. `admins remove` cancels it.

**A page that loads itself again** has the header `Refresh`, to its own address with `?auto`. A request with that word finds the session as any other does, but does not count as use of it. So an open page does not keep a session alive, and says that the person was signed out when the session has ended. Leaving the word out only makes a request count as a click, which whoever has
the cookie can do anyway, and the longest time of a session holds for both.

| Threat | What helps |
|---|---|
| A stolen session, or a password that was guessed or stolen | **It is root on all hosts, until somebody notices.** The cookie is `HttpOnly`, `Secure` and `SameSite=Strict`, no script but those of the server can run on a page, which has nothing to do with it, and sessions end. Each command is in the audit log with the address, and on the host. `admins reset` or `admins remove` ends the session and all commands of the account. There is no second factor for local accounts: use a provider, and keep the port off the internet |
| Another website sends the form | `Origin`, the cookie, and the secret of the session in each form, as for all forms. All of it is checked in `guard` and `enter`, before anything of these pages |
| Another website puts the page in a frame, under something that people click | `frame-ancestors 'none'` and `X-Frame-Options: DENY`, on every answer |
| A link with a command in it, for an admin to click | An address never fills in a command. One with hosts only fills in the field, and running takes two more forms |
| A command that looks harmless, such as one copied from a website | The page shows all of it, also what is not visible: control characters, characters of no width, those that turn the direction, and spaces that are none are written out. Long lines are broken and not cut |
| An old page, and other hosts fit the pattern now | Only the hosts on the page get it. See above |
| A name on the page that belongs to another host now | The ID is in the form too. Nothing is sent |
| A double click, a reload, or the way back | One form is one command |
| HTML, terminal codes or tricks with the direction of text in output | `html!` escapes everything, and the policy forbids other scripts and forms to elsewhere. Control and hidden characters are written out |
| Output that looks like the page, or like another host | It is in a box of its own, below the name that the server put there. It cannot leave the box |
| A viewer who calls the addresses directly | `needs` in the routes. `run` also asks for the role in the transaction that adds the command |
| An account that is no admin any more while its command waits or runs | See above |
| A large form of a stranger, to fill the memory | Forms for commands may have 8 MB, others 8 KB. `guard` leaves theirs unread, and `enter` reads it only once the session is that of somebody who may run commands |
| Many pages that load again and again | One page reads the counts, 50 hosts, and at most 100 KB of each stream, however many hosts there are and however much they printed. With 5,000 hosts, one open page takes about 0.4 % of a processor in a build without optimization, and a page is there after 11 ms. Reports do not wait for it, as the web GUI has a database connection of its own. Measured by `many_people_watch_a_large_command` in `server/tests/e2e/web_commands.rs` |
| A host that sends its output in tiny pieces, so that putting them together takes long | A page reads at most 500 pieces of each stream of a host |

### Chosen, and easy to change

None of this has been confirmed by the owner:

1. **`--sensitive`** as described, instead of guessing what might be a password.
2. **The web GUI shows no text** of commands in the audit log, but a link to the command, where admins see it. The first reason for this is gone, as its admins are root on the hosts now.
3. **A command that was sent and never answered is `unknown`**, and is never sent again, even if the connection broke at that moment and it probably did not run.
4. **`--stream` puts the name of the host in front of each line.** Without it, one host can imitate the output of another.
5. **A token for commands lasts 30 days** unless `--for` says otherwise, and not a year as others do.
6. **What runs is stopped** when its token or its host is removed. `orchestration = false` on a host only keeps new ones from starting.
7. **Ctrl+C on the command line only stops watching.** The command goes on, and the message names its ID for `cancel`.
8. **An account that is removed, demoted or reset takes its commands along**, also those that run, as a token does.
9. **Viewers see that a command ran**, and neither its text nor its output.
10. **Signed commands** are for later. Until then, whoever takes over the service is root on every host that takes commands.

## The web GUI

It has a port, a certificate, a database connection and places for connections of its own. Nothing of it is on the
port of the hosts, and the certificate of a host means nothing to it. The code is in `server/src/web/`.

**Rules for new code**

- **Pages about the server** (`about.rs`) show admins how it is set up, and the names and rights of access tokens (`SeeServer`). They pick each value by hand, and never print the settings as a whole.
  Nothing secret is in them: not the pre-shared key, not a hash, and not the path of the secret of the provider. `/account` is for everybody, and shows only the sessions of whoever asks.
- **A new page goes in `inside` in `routes`**, with the action that it takes. All of that is behind `enter`. `open` is for signing in only.
- **Whatever changes something is a POST.** `guard` and `enter` check every form, so a handler has nothing to do for it.
- **HTML is only made by `html!`.** It takes a literal of our own, and escapes every value. It refuses `{name}` in the
  literal at compile time, as that would go past the escaping. Put a value only in text or in a quoted attribute. Put it
  in an address only if it is a number, a name that `host_name` checked, or encoded. `Lines` and `Field` in `html.rs` are for text that keeps its line breaks, and for a field that has to come back as it was.
- **Scripts only from this server, and nothing from anywhere else.** The policy allows files of this server (`script-src 'self'`), which are only those under
  `/fixed/`, all compiled into the program, and the text of `menu.js` by its hash. Never `'unsafe-inline'`, `'unsafe-eval'` or a nonce, so HTML that somebody
  got into a page runs nothing. `connect-src 'self'` lets scripts talk to this server only. Every other answer says what it is and has `nosniff`, so none of them
  can pass for a script.
- **Everything works without scripts.** They only make it quicker, and find the same hosts: what is typed has to be in the name or the system in one piece, as commands go to all
  hosts in the list (owner, 2026-12-31). `a_search_finds_the_same_hosts_with_and_without_the_script` compares the two. Text from people and hosts gets into the page through templates of Lit, which escape it. Never
  `unsafeHTML` or `innerHTML`.
- **Libraries are in this repository, and there is one** (the owner agreed, 2026-12-30). Nothing is downloaded when Caravel is built. Another one needs the owner's
  word. For a new version, read what changed, and put its hash here, which a test compares:

  | File | What it is | License | SHA-256 |
  |---|---|---|---|
  | `lit.js` | Lit 3.3.3, `core/lit-core.min.js` of `github.com/lit/dist` | BSD-3-Clause | `f607f470475d8ab790754cb70f72cdbe2390c4a57ab59df6cdb360eeb72bd87c` |
- **The search takes expressions** (`server/src/web/find.rs`), in CEL, which can only compute and has no way to files, the network or the database. An expression has at
  most 1000 bytes, limited depth, and 3 seconds for all hosts, after which it is stopped. Two run at a time, and one for each account, on every page (`search` in `find.rs`). The place belongs to the work, and not to the request, so hanging up does not free it (`work_in` in `http.rs`, for everything that is limited in this way). Its memory is not limited, so `refuse_growth` refuses what makes a value
  grow: `map`, `filter`, `+` for anything but numbers, and a list that is made from other values in front of `exists`. It sees the facts of hosts, which everyone who
  is signed in sees anyway.
- Limit how much of what a host sent is on a page.
- **A page that browsers load by themselves goes in `by_itself`**, also one that reloads itself. A look from there does not count as use, or a session would never end while the page
  is open. If a page is opened by a person first, have it reload itself with `?auto`, as the page of a command does, which `enter` takes for the same. `enter` gives every other page a `Refresh` to `/idle`, unless the page has one already.
- A page with a form to write in puts `WithForm` on its answer, also if it is itself the answer to a form, as the page with the button that runs a command. So do the list of hosts and the Logbook, as their searches keep the session, and the page would go away all the same. It then goes to `/idle/form`, which answers 204 while the session lasts, so that the browser stays where it is. It only asks once, so `menu.js` asks again, at least every 10 minutes, and leaves the page once the session has ended. Without JavaScript, a page that was searched or written in while the session went on can stay.

**Threats**

| Threat | What helps |
|---|---|
| A host puts HTML in a fact, a name of a resource or an error | `html!`, the policy, and control and direction characters written out |
| Another website sends a form (CSRF) | The cookie is `SameSite=Strict`. `Origin` must be this very host and port, also before anyone has signed in. Each form has a secret of its session |
| Another website shows a page in a frame | `frame-ancestors 'none'` and `X-Frame-Options` |
| A stolen cookie | It is `HttpOnly` and `Secure`, with the prefix `__Host-`. It ends after an hour without use and after 12 in all, or as `idle` and `session` in `[web]` say, with limits of 5 minutes and 30 days, and when the person signs out, is removed or reset |
| A screen that somebody walked away from | A page goes away by itself when the session ends without use, to one that does not count as use. See "Not covered" for pages with a form |
| A stolen database | It has only hashes: scrypt of passwords, SHA-256 of links and sessions, which are 256 random bits |
| Guessing passwords | At least 15 characters. 10 tries a minute from an address (IPv6: /64), 60 for a name |
| Finding out names | A name that does not exist gets the same answer, after the same work |
| Many tries to use up memory | Two passwords are checked at a time, with 32 MB each |
| A link that someone else reads | It works once, for a day. If the owner finds it used, an admin resets it. Opening it does not use it up, so previews do no harm. It is never in the log |
| Everything about signing in with a provider | See [below](#signing-in-with-openid-connect) |
| A page left open by an admin | It acts only on the host with the number **and** fingerprint that it showed |
| Someone in the middle who uses the warning about the certificate | `admins add` prints the fingerprint to compare. A real certificate is better |

**Choices**

- Passwords use scrypt (N 2^15, r 8, p 3), which age already brought into Caravel. The cost is stored with each password.
- The certificate that the server makes is not of the CA for hosts, so nobody is tempted to trust that CA in a
  browser. It is kept, because a browser that is told to accept a new one every day teaches people to stop looking.
- There is no `Strict-Transport-Security`, as it would hold for all ports of the machine, and for ours there is no
  plain HTTP anyway.
- The address of a proxy in front is taken as that of the client. A header such as `X-Forwarded-For` is not believed.

### Signing in with OpenID Connect

With `[web.oidc]`, a provider such as Entra ID says who somebody is, and what it says decides their role. The code is in `server/src/web/oidc.rs` and `sessions.rs`. It is the authorization code flow with PKCE, for a client that has a secret.

```text
1. browser -> server     /sign-in/oidc
2. server -> browser     go to the provider, with state, nonce and a hash of the verifier; a cookie
3. browser -> provider   the person signs in there
4. provider -> browser   go to /sign-in/oidc/done, with state and code
5. server -> provider    code, verifier and secret, over a connection of its own
6. provider -> server    ID token: who, which roles and groups, and the nonce; an access token and a refresh token
7. server -> provider    only if something is missing: the userinfo endpoint, or Microsoft Graph, with the access token
8. server -> browser     the cookie of a session

every 5 to 60 minutes, at a request of this person:
9. server -> provider    refresh token and secret; then 6 and 7 again, without a nonce
```

| Threat | What helps |
|---|---|
| Someone has the browser of a victim finish a sign-in that they began | The state must belong to the cookie of this very browser. It is checked before anything else happens |
| A stolen code | It works once, and only with the verifier, which follows from the cookie of the browser that began. The provider also asks for the secret of the server |
| A token from elsewhere | The server only takes an ID token that it fetched itself from the provider. Issuer, audience, nonce and end must fit |
| Claims about somebody else from the userinfo endpoint | Its `sub` must be there and equal that of the ID token (OpenID Connect Core 1.0, 5.3.2). Otherwise the sign-in fails |
| Someone at the provider takes the name of an admin | An account is found by the ID that the provider never gives to anyone else (`sub`), not by name or mail address. A name that is taken here is refused |
| A claim that means something else | `roles_claim` has no default. A role must be exactly `admin` or `viewer`, a group exactly as listed. A path with dots only counts if no claim has this name. There is no language for expressions, in which one mistake would let everybody in |
| **A mail address as identity** | It only counts with `email_verified` from the same place. Entra ID lets people change the claim `email` and does not send `email_verified`, so it never counts there. Only ASCII letters are the same in upper and lower case, as others can look the same or become the same. An address that was given to another person gives them the role: the docs say so |
| **More than 200 groups in Entra ID** (overage) | The server asks Microsoft Graph, at an address of ours for each cloud. The one in the token is never used, as it would get the access token. The discovery document only chooses between the two clouds of the US government. If Graph refuses, fails, or sends only a part, nobody gets in: never with fewer groups in silence |
| **Somebody is locked, or loses their role** (demotion) | The provider is asked again when the access token has run out, after an hour at most. The new role counts for this very request, also if it is a form. Without a role, the account goes with all its sessions. If the provider refuses, the session ends |
| **A stolen refresh token** | It is only in memory: not in the database, a backup, a log or an error, and its type cannot be printed. So a restart ends these sessions. It is worth nothing without the secret of the server. Whoever can read the memory of the server is root on the fleet anyway |
| A refresh token that works once is used twice | One request asks at a time for each session, and the others wait for what comes of it. The work goes on if the browser goes away, and keeps the new token before anything else can fail |
| A new token about someone else | Issuer, audience and end are checked as before, and `sub` must be that of the session. Otherwise it ends |
| **A provider that is down** | The session goes on, and ends if there is no answer an hour after the question was due. The question is repeated every 5 minutes at most. So someone who can cut the server off from the provider gains one hour. The accounts of the server still work |
| A provider that is slow | 10 seconds for each question, and 8 at a time for signing in. Questions about people who are signed in have 8 places of their own, so strangers cannot use those up |
| Strangers who begin again and again | Nothing is stored for them: all that has to be remembered follows from the cookie. 120 steps a minute for each address |
| A rogue answer of the provider | 1 MB at most, no redirects, no proxy, and only `https` addresses. Of an error, only its code gets into the log. If somebody has no role, the names of the claims and what is in those for roles and groups do, up to 1000 characters, with control characters written out |

- **The signature of the ID token is not checked.** It need not be if the token comes straight from the provider over TLS (OpenID Connect Core 1.0, 3.1.3.7, number 6): the keys to check
  it with would come over the same connection. So nobody may ever use `claims` for a token that came through a browser.
- **What nobody thought of counts as a no.** `Trouble::Silent`, with which a session goes on for now, is only for a question that got no answer, or an error that says nothing about the person, such as
  `invalid_client`. Everything else becomes `Trouble::No`. `REFUSALS` lists the errors that are about the person.
- The access token is only used for the userinfo endpoint and Microsoft Graph. What is in it is never read, as it is not meant for this server.
- The nonce of a new ID token is not compared: there need not be one, and no browser was between.
- The cookie of the attempt is `SameSite=Lax`, as the provider sends the person back from another website. It gives no access to anything. The one of the session stays `Strict`. The last page goes on by a
  `Refresh`, because after a redirect the browser would still count the request as coming from the provider, and leave out that cookie.
- **The provider can make anyone an admin.** Whoever controls it, or its groups and roles, controls what admins can do here. The first use of an account, a change of its role and its end are in the audit log.
- An account of the provider never has a password here, and `admins reset` refuses to give it one, as that would go past the provider.
- `CARAVEL_TEST_HOUR` and `CARAVEL_TEST_GRAPH` let the tests wait for seconds and stand in for Microsoft Graph. They are only in builds with `debug_assertions`, so a release does not have the code that reads them.

## Not covered

- The provider does not tell the server when it locks an account or takes away a role. A session goes on until the server asks again, for up to an hour, or two if the provider cannot be reached, unless an admin uses
  `admins remove`. Without refresh tokens, it goes on until its access token has run out, or for an hour.
- Signing out here leaves the person signed in at the provider, and does not revoke the refresh token there. The server only forgets it.
- A page with a form stays on the screen if the session went on in another tab when the page was due to go away. The form does nothing once the session has ended. A browser can also ignore `Refresh`.
- There is no second factor for the accounts of the server, so whoever has the password of an admin is root on all hosts that take commands. Keep the port of the web GUI off
  the internet. With OpenID Connect, a second factor is for the provider to ask for.
- A name can be kept from signing in by someone who tries it 60 times a minute from several addresses. `admins reset` does
  not help against that, a firewall does.

- If the key that signs releases is stolen, hosts accept what the thief signs until they have a version without that key.
- A host that is asked to go back to an older version does so. Its settings decide, not the server.
- Modules are not signed. Whoever runs `module add` or `module update` trusts the server at that moment.
- **The CA key and the pre-shared key are plain files.** Whoever reads a backup of them can pose as the server.
- Whoever has the pre-shared key can add any number of hosts with free names, and send nonsense. Change the key
  after use in a place that others can read, such as cloud-init data.
- A flood of connections from many addresses can keep new ones out, though hosts lose nothing by that:
  they apply as always and send later. Use a firewall.
- A machine without a number in its firmware does not notice that its disk was copied. Both copies then
  report as one host.
- Facts can hold what an attacker would like to know, such as addresses and versions. A token with `--facts` can read them.
- Reports can hold secrets that people put in facts, commands or error messages.
- The audit log is in the database of the server. Whoever takes over the server can change it. Commands are in the journal and in a file of each host
  too.
- Hosts behind one address, such as a NAT router or a TCP load balancer, share the limits of that address. One of them can
  keep the others there from joining, and use up the places for their TLS handshakes.
- Certificates cannot be revoked anywhere but in the server's own list. Nothing else should trust this CA.
- The server knows when hosts were last there, but does not warn anyone about one that is gone.
- A CA lasts ten years, and there is no way yet to replace it other than joining again.
- Nobody outside the project has reviewed this. The owner decided on 2026-12-29 that commands are built without waiting for it.
