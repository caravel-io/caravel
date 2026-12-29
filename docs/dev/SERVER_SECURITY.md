# Security of the server

Read this before you change `src/protocol.rs`, `src/uplink/` or `server/`. Today the server only
collects. It will run commands on hosts, as root, so it is built as if it did.

## Who can do what

| Someone has | They can | They cannot |
|---|---|---|
| Access to the port | Ask to join, and so fill the queue up to a limit. Learn the certificate of the CA | Get in, see who has joined, read or send anything else |
| The pre-shared key | Let any number of hosts join, under names that are free | Take a name in use, read reports, or pose as the server |
| A host (root on it) | Send false facts and reports for that host | See or change other hosts, choose its ID, or replace another host |
| Access to the port of the web GUI | See the page to sign in, and try passwords, slowly | See whether there are hosts or who the admins are |
| An access token | Read the facts of all hosts, until it expires or is removed | Read runs, change anything, sign in to the web GUI |
| The account of a viewer | Read facts, runs and names of all hosts, and who waits | Change anything, or read the audit log |
| The account of an admin | The same, let hosts in, refuse them, and read the audit log | Remove hosts, see the pre-shared key, add admins. That needs the command line |
| The user `caravel-server` | Everything the server can: read all reports, sign certificates | Be root on the server, through the server |
| Root on the server, or its CA key | The same. Later: root on all hosts | |

Rules that follow, for all new code:

- **What a host sends is hostile.** Check, cut and escape it (`output::plain`, and `json` in `cli.rs`).
- **The server decides** the ID of a host and all its rights. A host is only ever what its certificate
  says: nothing in a request names a host.
- **Look the host up at every request** (`enter` in `http.rs`). A valid certificate alone is no access.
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
| Kept for one host | 64 MB of runs, and one list of packages |
| A list of packages | 20,000 packages, 4 MB of text; names and versions are cut to 200 characters. Another list counts 10 times a minute, as replacing one takes a while in the database. More are ignored, and the next report has the whole list again |

Connections without a certificate have places of their own, so strangers cannot take those of the hosts. A host needs one
of the strangers' places only until its TLS handshake is done. A client has 20 seconds for the handshake and for the head of
each request, and 30 seconds for the body.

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
  taken over cannot trick root through files that it owns. Only `init` keeps root, to write in `/etc` and to
  start the service, and it makes the data as the other user.
- `caravel-server backup FILE` is two processes. The one that stays root only writes the new file, mode 0600, and never opens the data. It starts itself
  again as `backup -`, which gives up root and writes to standard output. The backup has the CA key and is in the audit log.
- The unit also has `NoNewPrivileges`, a read-only system, no access to home directories or devices, a filter for system
  calls, and only the address families for IP and Unix sockets. See `packaging/server/caravel-server.service`.
- The database is created with mode 0600 before SQLite opens it.
- `server.toml` belongs to root and everyone can read it, as it holds no secrets.
- All SQL is in `db.rs`, with bound parameters.

## The audit log

Every action of an admin is in the table `audit`: who, when, which way, what, and to what.

- **A new action of an admin takes a `By`, and calls `note` in the transaction that does it**, all in `db.rs`. So there is
  no action without an entry, and no entry for what did not happen. What is done to a file goes through `noted`.
- Triggers in the database refuse to change or delete entries, so a mistake in our own code cannot do it. They do not stop
  someone who can write to the file.
- On the command line, `who` is the user who logged in, by the kernel (`loginuid`), or by `SUDO_USER` without it. Root can
  claim to be anyone, so this tells honest admins apart, and does not convict a dishonest one.
- Entries hold no secrets. They are cut and escaped when they are printed, as everything else is.
- What strangers do, such as failed tries, is not in there, as they could fill the disk with it.

## Access tokens

People and CI use them for `caravel validate --server`. The text is `cvlt1-F-S`, with the fingerprint `F` of the CA and
256 random bits `S`. The server keeps the SHA-256 of `S`, so a stolen database has no tokens in it.

- **A token has one right, to read facts**, and there is no other yet. A new right needs a new column, and an option of
  `tokens add` that someone has to type. It must never come with an old token.
- **The certificate of a host never gives the facts of another host.** `enter_with_token` refuses every connection with the
  certificate of a host, also if it sends a token that works. The routes for hosts do not look at tokens.
- `/v1/facts` is on the port for hosts and not on that of the web GUI, because there the server has a certificate of its
  CA. The client asks for the CA, compares it with `F`, and only then makes the connection on which it sends `S`. So `S` goes to
  nobody else, and there is no question to answer wrongly.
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

## The web GUI

It has a port, a certificate, a database connection and places for connections of its own. Nothing of it is on the
port of the hosts, and the certificate of a host means nothing to it. The code is in `server/src/web/`.

**Rules for new code**

- **A new page goes in `inside` or `admins` in `routes`**, which are behind `enter`. `open` is for signing in only.
- **Whatever changes something is a POST.** `guard` and `enter` check every form, so a handler has nothing to do for it.
- **HTML is only made by `html!`.** It takes a literal of our own, and escapes every value. It refuses `{name}` in the
  literal at compile time, as that would go past the escaping. Put a value only in text or in a quoted attribute. Put it
  in an address only if it is a number, a name that `host_name` checked, or encoded.
- **No JavaScript, and nothing from another server.** The policy (`Content-Security-Policy`) forbids both, so even HTML
  that got through could not run anything or send anything away.
- Limit how much of what a host sent is on a page.

**Threats**

| Threat | What helps |
|---|---|
| A host puts HTML in a fact, a name of a resource or an error | `html!`, the policy, and control and direction characters written out |
| Another website sends a form (CSRF) | The cookie is `SameSite=Strict`. `Origin` must be this very host and port, also before anyone has signed in. Each form has a secret of its session |
| Another website shows a page in a frame | `frame-ancestors 'none'` and `X-Frame-Options` |
| A stolen cookie | It is `HttpOnly` and `Secure`, with the prefix `__Host-`. It ends after an hour without use and after 12 in all, and when the person signs out, is removed or reset |
| A stolen database | It has only hashes: scrypt of passwords, SHA-256 of links and sessions, which are 256 random bits |
| Guessing passwords | At least 15 characters. 10 tries a minute from an address (IPv6: /64), 60 for a name |
| Finding out names | A name that does not exist gets the same answer, after the same work |
| Many tries to use up memory | Two passwords are checked at a time, with 32 MB each |
| A link that someone else reads | It works once, for a day. If the owner finds it used, an admin resets it. Opening it does not use it up, so previews do no harm. It is never in the log |
| A page left open by an admin | It acts only on the host with the number **and** fingerprint that it showed |
| Someone in the middle who uses the warning about the certificate | `admins add` prints the fingerprint to compare. A real certificate is better |

**Choices**

- Passwords use scrypt (N 2^15, r 8, p 3), which age already brought into Caravel. The cost is stored with each password.
- The certificate that the server makes is not of the CA for hosts, so nobody is tempted to trust that CA in a
  browser. It is kept, because a browser that is told to accept a new one every day teaches people to stop looking.
- There is no `Strict-Transport-Security`, as it would hold for all ports of the machine, and for ours there is no
  plain HTTP anyway.
- The address of a proxy in front is taken as that of the client. A header such as `X-Forwarded-For` is not believed.

## Not covered

- There is no second factor for the web GUI, so whoever has the password of an admin can let hosts in. Keep its port off
  the internet.
- A name can be kept from signing in by someone who tries it 60 times a minute from several addresses. `admins reset` does
  not help against that, a firewall does.

- **The CA key and the pre-shared key are plain files.** Whoever reads a backup of them can pose as the server.
- Whoever has the pre-shared key can add any number of hosts with free names, and send nonsense. Change the key
  after use in a place that others can read, such as cloud-init data.
- A flood of connections from many addresses can keep new ones out, though hosts lose nothing by that:
  they apply as always and send later. Use a firewall.
- A machine without a number in its firmware does not notice that its disk was copied. Both copies then
  report as one host.
- Facts can hold what an attacker would like to know, such as addresses and versions. Whoever has a token can read them all.
- Reports can hold secrets that people put in facts, commands or error messages.
- The audit log is in the database of the server. Whoever takes over the server can change it. It must also go somewhere
  else, such as the journal of each host, before commands do.
- Hosts behind one address, such as a NAT router or a TCP load balancer, share the limits of that address. One of them can
  keep the others there from joining, and use up the places for their TLS handshakes.
- Certificates cannot be revoked anywhere but in the server's own list. Nothing else should trust this CA.
- The server knows when hosts were last there, but does not warn anyone about one that is gone.
- A CA lasts ten years, and there is no way yet to replace it other than joining again.
- Nobody outside the project has reviewed this.
