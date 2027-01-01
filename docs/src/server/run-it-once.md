# Run it once, or not at all

You send a command to a host:

```sh
sudo caravel-server command run 'systemctl stop postgresql && rm -rf /srv/old-data' --hosts db1
```

At this very moment, the connection breaks. The server has sent the command. It has no answer. Did it run?

There are two possible worlds. In one of them, the command got lost on the way. In the other one, it ran, and only the answer got lost. **From the server, they look exactly the same.** No protocol can change that.

So there is only a choice between two mistakes. Send it again, and it may run twice. Do not, and it may never run. For many messages, sending again is fine, as one that comes twice does no harm.

A command as root can. Caravel never sends it again.

## Write it down first

That is easy to say. But what if the server itself crashes, and starts again? It has to remember what it did, also if the power fails in the middle of it. So both sides follow one rule: **write it down before you do it.**

The server marks the command as sent on its disk, and then sends it. There is only one place in the code that lets a command out, and it is one statement in SQL:

```rust
// server/src/db/commands.rs
                "update command_hosts set state = 'running', sent_at = ?1, error = null
                 where state = 'waiting' and exists (
```

The host does the same once more. It makes a file with the ID of the command as its name, before it starts anything. The kernel can make a file in such a way that it fails if there is one already:

```rust
// src/commands.rs
    /// Write down an ID with its command, through to the disk. `None` if it is there already: whatever became of it, it never runs again.
    fn claim(&self, id: &Id, text: &str) -> Result<Option<File>> {
```

"Through to the disk" means `fsync`, for the file and for its folder. Without the second one, the file would be safe and its name could be lost.

These are two locks on the same door. Each one alone keeps a command from running twice. If you restore the server from an old backup, the files on the hosts are still there. If you restore a host, the server still knows.

## Pull the plug anywhere

| The plug is pulled | What happened to the command | What the server says |
|---|---|---|
| On the server, before "sent" is on the disk | It never left | It still waits, and is sent later |
| On the line, after that | It may have arrived | It asks the host when that is back. If the host never heard of it: `unknown` |
| On the host, while it runs | It ran to some point | `unknown` |
| On the host, when it has ended and not said so yet | It ran, and the result is on the disk | The result, a little later |
| On the server, before the result is stored | It ran | The host sends the result until it hears "stored" |

The results go the other way, and there the choice is the opposite one. A result may come twice: storing the same one again changes nothing.

There is one more trap in the second line. Say that the host answers "I never heard of this command", and the lost message arrives a second later after all. Then it would run, although the server has told you that nobody knows. So a host that is asked about an ID that it
does not know **first writes it down as one that will never run**, and then answers.

## The most honest word

```text
db1  unknown
```

It would be easy to print `failed` here, and wrong. `failed` means that it ran, and had an exit code. `unknown` means that somebody has to look. It is rare, and when it is there, it is true.

This is also why `caravel-server command run` never repeats a command by itself. If you look and decide that it is harmless, send it again. It then gets a new ID, and is a new command.

## Where to look in the code

| File | What is there |
|---|---|
| `server/src/db/commands.rs` | `let_out`, the only way out |
| `src/commands.rs` | `claim`, and the process that runs a command |
| `protocol/src/commands.rs` | The states, and what the two say to each other |
| `server/tests/e2e/commands.rs` | The plug, pulled in every place |
