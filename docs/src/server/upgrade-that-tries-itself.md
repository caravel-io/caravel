# An upgrade that tries itself first

You click "Upgrade to 0.9.1", and a program on your server replaces itself, while it runs, as root. If the new one does not start, there is nothing left that could repair it. And if the package is not what it seems, you have just installed it
on every host.

So two questions have to be answered before, and not after: **is it ours**, and **does it work here?**

## Is it ours?

The packages come from your Caravel server. It would be simple to trust them for that, as the hosts already take commands from it. But think of somebody who breaks into the place where the packages are. They would be root everywhere at the next upgrade, and it
would look like an upgrade.

So the hosts do not ask the server whether a package is good. Each release is signed by a person, by hand, with a key that is on no server and not on GitHub. The public half is compiled into every Caravel:

```rust
// protocol/src/signed.rs
const KEYS: &str = include_str!("../release-keys.txt");
```

What is signed is a list, with the version and the SHA-256 of each package. That the **version** is in the list matters. Otherwise, somebody could hand out an old release, with a real signature and a hole that was closed since, and call it
new.

The server checks all of that when it gets a version, and each host checks it again. The host does not care who checked it before.

## Does it work here?

Now it is certain that we made it. That does not mean that it runs on your machine, with your settings. Here is the moment that matters:

```rust
// protocol/src/replace.rs
        let new = unpack(kind, &package, &inside)?.join(self.name);
        // It must start, and understand the settings, while this one is still installed.
        let said = command::run_ok(Command::new(new).args(&self.ready), SHORT);
        let said = said.context("the new version does not work here, so it was not installed")?;
        self.expect(&said.stdout, release.version)?;
        install(kind, &package)?;
```

The package is only **unpacked**, into a folder that only root can enter. Then the new program is started from there, with `caravel agent ready`. It has to start on this system, read the `config.toml` of this host, and say which version it is. All the while,
the old one is installed and running.

If anything is wrong with that, the folder is deleted. The host stays as it was, and you read why in the result. The new version had its chance to fail when failing was free.

Only then does `dpkg` or `rpm` install it. The agent notices that its own file was replaced, and becomes the new version with `exec`, in the same process. Nobody has to restart the service.

## The server, which may only say "go"

The server upgrades itself too, with a button in the web GUI. Here it gets interesting, as `caravel-server` is not root. It talks to strangers on the network all day, so it has as few rights as possible. How does a program without rights install a package?

It does not. It can only ring a bell:

```text
 caravel-server, no rights                 systemd, root
      |
      |  makes an empty file
      |  /run/caravel-server/upgrade
      +------------------------------------> sees the file, and starts another program:
                                              1. delete the file, without reading it
                                              2. get the signed list from GitHub
                                              3. newer than what is installed? signed by us?
                                              4. try it, with the real settings and database
                                              5. install it
```

The file is empty, and nobody looks inside. There is no place in it for a version, an address, or a path. So what can somebody do who took over the server? They can ring the bell. Then the server is upgraded to the newest version
that we signed, which is probably what it needs.

In step 4, the new server runs as the user of the service, and opens the real database. If it cannot use it, nothing is installed.

## Where to look in the code

| File | What is there |
|---|---|
| `protocol/src/signed.rs` | The signed list, and the keys |
| `protocol/src/replace.rs` | `change_to`: the steps, the same for both programs |
| `src/upgrade.rs` | The host |
| `server/src/upgrade_self.rs` | The server, on both sides of the bell |
