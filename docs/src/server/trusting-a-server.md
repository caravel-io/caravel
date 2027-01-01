# Trusting a server you've never met

A new machine starts for the first time. It should join your Caravel server, and from then on do as root what the server says. It has never spoken to that server. Somebody answers at the address.

How does it know who that is?

SSH has the same problem, and everybody knows its solution: it shows a fingerprint, asks whether you are sure, and you type `yes`. Hardly anybody compares it. And a machine that is set up by a script at 3 in the morning has nobody to
ask.

## The answer is in the key

To let hosts join without an admin, the server has a pre-shared key. You put it on the new machine, in a file. It looks like this:

```text
cvl1-27ca90b14f0e8d3655abc7f21e086d9b-5f0c...
     |                                |
     |                                a secret: 32 random bytes
     the fingerprint of the server
```

The first part is the trick. You had to bring the secret to the new machine anyway. The fingerprint travels with it, so the machine knows its server before the first packet is sent. Nobody has to compare anything, so nobody can skip it.

## The first conversation

```text
 host                                                  server
   |-- a random number ----------------------------------->|
   |<- certificate of the CA, its own random number, -------|
   |   and a proof that it has the secret                  |
   |                                                       |
   |   is that the CA from my key? is the proof right?     |
   |                                                       |
   |== a new connection, which takes a certificate of =====|
   |   that CA, and nothing else                           |
   |-- my name, my public key, my own proof -------------->|
   |<- a certificate for this host ------------------------|
```

The secret itself is never sent, in neither direction. Both sides only prove that they have it, with an HMAC over what was said so far:

```rust
// protocol/src/messages.rs
fn host_fields(e: &Exchange, public_key: &[u8], name: &str) -> Vec<u8> {
    let (ca, host, server) = (sha256(e.ca), e.host_nonce, e.server_nonce);
    let public_key = sha256(public_key);
    let what: &[u8] = b"caravel join 1: host";
```

Everything that matters is in there: which server the host saw, both random numbers, the public key, and the name. So the proof is good for this host, at this server, in this minute. If somebody records it and sends it again, it is worth nothing.

## Three people in the middle

Somebody sits between the host and the server, and answers in its place. How far do they get? That depends on what they have.

If they have nothing, they can only send a certificate of their own. Its fingerprint is not the one in the key:

```text
error: this is not the right server: the fingerprint of its CA is 9c1e-52d0-..., and not 27ca-90b1-...
```

The real certificate is public, so they could copy that and send it. Then the fingerprint is right. But they do not have the secret, so their proof is wrong.

Now say that they also have the secret, for example from another machine that was set up with the same key. Fingerprint and proof are both right. But then the host opens the second connection, and there they need the **private** key that belongs to
the certificate. That one is only on the server, so the connection fails.

This last case is why the fingerprint is in the key at all. With a secret alone, everybody who knows the secret could play the server.

## And the other way around?

The server has to be careful too, as a key can leak. So the pre-shared key gives somebody a place in the list of hosts, and little else:

- A name that is taken is not given away. If `web1` exists, the next `web1` waits for an admin, key or not.
- Each random number of the server is good for one try, within a minute.
- You can change the key at any time. Hosts that have joined do not notice, as they have certificates of their own by then.

Without the key, a host can ask as well. It then shows both fingerprints, and waits until an [admin approves it](hosts.md#let-a-host-join-without-the-key).

> All of this is about `caravel agent enroll`. If you install Caravel itself with the script of the server, the machine has nothing yet that could check anything. [`install-command --verify`](versions.md#install-caravel-on-a-host) prints
> a command that compares the hash of the script first.

## Where to look in the code

| File | What is there |
|---|---|
| `protocol/src/messages.rs` | The key, the fingerprint, and both proofs. Host and server compile the same file |
| `src/uplink/enroll.rs` | The side of the host: `check_server` is the three people above |
| `server/src/joining.rs` | The side of the server |
