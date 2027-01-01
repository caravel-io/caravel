# Tutorial: A module in Rust

Most modules are written [in Luau](tutorial-module.md), by combining resources that exist. Sometimes you need
more control over how something is done, and no existing resource suits the job. For example:

- **Only code can tell whether something is right.** A hash of a password is different each time it is made, so
  comparing two of them says nothing. You need to ask whether the password fits the hash.
- **You change a part of something that others change too**, such as one entry in a file with a format of its own.
- **You manage something behind an API**, such as a record in a DNS server or a volume on a storage system,
  and want to look at what is there before you change it.
- **An `Exec` with an `unless` works, but has become a program of its own**, with quoting inside of quoting, no
  useful `--check`, and nothing that tests it.

For these, you write a module in **Rust**: a small program that Caravel runs. Whoever uses it sees no difference
from the built-in resources.

## The problem: who may see this website

Say you run a website that is not for everyone: the runbooks of your team, or the status page of a cluster. nginx can
ask for a name and a password before it shows anything. It looks them up in a text file, with a line for each person:

```text
blackbeard:$2b$08$Jx0v...
mary:$2b$08$Qm4e...
```

After the name comes a **hash** of the password. It can show that a password is right, but it
cannot be turned back into one. People join and leave, and now and then one of them needs a new password. You have several
such servers, and want the logins in your code, like everything else. What does Caravel have for that?

`File` can write the whole file, if you make every hash by hand and paste it in. Then nobody can tell from the code
which password a hash belongs to. And one declaration has the whole file, so two profiles cannot each add their own people.

`FileLine` can add one line, so that others can add theirs. But you still make the hash by hand. It cannot be made while Caravel
runs, as a hash of the same password is different each time: a random part, the salt, goes into it.
Every run would find another hash than the one in the file, write it, and report a change. That happens every half hour, on every
server, although nobody changed anything.

`Exec` can do it. It takes the salt out of the line that is there, makes the hash again with that, and compares:

```lua,ignore
caravel.core.Exec{
  name        = "login of blackbeard",
  environment = {
    FILE = "/etc/nginx/logins",
    NAME = "blackbeard",
    PASSWORD = "ahoy-1722",
  },
  unless      = [[
    old=$(grep "^$NAME:" "$FILE" | cut -d: -f2)
    salt=$(printf %s "$old" | cut -d'$' -f3)
    new=$(printf %s "$PASSWORD" | openssl passwd -6 -salt "$salt" -stdin)
    [ -n "$salt" ] && [ "$new" = "$old" ]
  ]],
  command     = [[
    hash=$(printf %s "$PASSWORD" | openssl passwd -6 -stdin)
    touch "$FILE"
    sed -i "/^$NAME:/d" "$FILE"
    echo "$NAME:$hash" >> "$FILE"
  ]],
}
```

This works, and applying it again changes nothing. For one login on one server, stop here. But look at what you have to
live with:

- `caravel apply --check` says `would change: Exec login of blackbeard`. Is the login new, or only the password? It cannot say.
- Whoever reads your code has to understand the shell to find out that this is about a login.
- To take a login away, you need another `Exec`, with an `unless` of its own.
- To `sed`, the dot in `blackbeard.l` stands for any character, so a new password for `blackbeard.l` also deletes the login of `annell`. Nothing warns you.
- Nothing tests any of it.

What you want to write is this:

```lua,ignore
caravel.web.Login{
  path     = "/etc/nginx/logins",
  user     = "blackbeard",
  password = "ahoy-1722", -- step 10 goes further, and encrypts this
}
```

That is the resource you build in this tutorial. It is for one line of the file. It looks whether the password fits the
hash that is there, and only then decides whether to change anything. It adds a login, changes its password or takes it away, and says
which of these it did. It keeps the password off the screen, and can make nginx react to a change.

The example is small on purpose. A record in a DNS server or a volume on a storage system takes the same steps: look at what is
there, compare it with what was declared, and change only the difference.

## What to expect

It takes about an hour, and you type everything yourself. You should know [resources](resources.md) and enough Rust to
read it, as this page explains what Caravel needs and not the language. If you would rather have an AI assistant
write your modules, give it [the skill for that](ai-assistants.md#writing-modules). This tutorial then helps you to
judge what it wrote.

The most important rule is that a resource is **idempotent**. Once the system is as declared, `check` finds nothing, and
applying it again changes nothing, however often you do it. Caravel runs the same code over and over, so a resource
that is not idempotent restarts services and fills reports for no reason. Break this rule only if you have a good
reason, and say so in the documentation of the resource. Step 3 shows how to
try it.

## Before you start

Use a machine you can throw away, such as
[a container to practice in](installation.md#in-a-container-for-practice). That page builds the image
`caravel-try`, and starts a container from it that is called `web1`, as this tutorial calls it too. On another machine,
you need Debian or Ubuntu with systemd, `git`, `curl` and [Caravel](installation.md), and write its host name wherever
you see `web1`. Work as root.

Only the machine where you write the module needs Rust. The servers that use the module need nothing but
Caravel. Here, one machine is both.

Install Rust, from [its own website](https://rustup.rs), and the linker that it needs:

```sh
apt-get update && apt-get install -y gcc libc6-dev
curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal
. ~/.cargo/env
rustup target add $(uname -m)-unknown-linux-musl
```

- `gcc` is there for its linker, the last step of every compilation. Some libraries run small programs of
  their own while they are compiled, and those are linked with it too.
- The last line installs a **target**: a kind of system to compile for. A program for a `musl` target
  has everything it needs inside, also the C library. So one file works on every Linux distribution, old
  or new. `$(uname -m)` is the kind of processor that you have, such as `aarch64` or `x86_64`.

## Step 1: A website with a password

Start an empty project:

```sh
cd ~
caravel init members --bare
cd members
```

`--bare` leaves out the folders of a larger project. Create `init.cvl` beside it:

**`init.cvl`**

```lua
local cvl = caravel.core

cvl.Package{
  name    = "nginx",
  refresh = true,
}

cvl.File{
  path   = "/opt/members",
  ensure = "directory",
}
cvl.File{
  path    = "/opt/members/index.html",
  content = "Welcome aboard, matey\n",
}

local conf = cvl.File{
  path    = "/etc/nginx/conf.d/members.conf",
  content = [[
server {
  listen 8080;
  root /opt/members;
  auth_basic "Crew only";
  auth_basic_user_file /etc/nginx/logins;
}
]],
}

cvl.Service{
  name      = "nginx",
  ensure    = "running",
  reload_if = { conf.changed },
}
```

```sh
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: Package nginx (installed)
changed: File /opt/members (created)
changed: File /opt/members/index.html (created)
changed: File /etc/nginx/conf.d/members.conf (created)
changed: Service nginx (started)
5 resources: 5 changed
```

The website is there, but nobody gets in, as there are no logins yet:

```sh
curl -s -o /dev/null -w "%{http_code}\n" http://localhost:8080/
```

```text
401
```

401 means that a login is needed. nginx looks for one in `/etc/nginx/logins`, and that file is not even there. Filling it is the
job of your module.

## Step 2: Start the module

```sh
caravel module new-resource web.Login --rust
```

```text
created modules/web/src/login.rs
created modules/web/Cargo.toml
created modules/web/src/main.rs
created modules/web/.gitignore
added web to [dependencies] in Caravel.toml
compile it with `caravel module build web`, and use it as caravel.web.Login
how to write modules: https://caravel-io.github.io/caravel/guide/modules/#writing-a-module-in-rust
```

`web` is the module, and `Login` a resource in it.

- `Cargo.toml` lists three crates: `caravel-devkit`, which has all that a module needs from Caravel, `serde`,
  which reads the parameters, and `schemars`, which describes them for the documentation and for editors.
- `src/main.rs` lists the module's resources. You can leave it as it is.
- `src/login.rs` is the resource. It is an example that works, and comments say why each part of it is there.
  Have a look at it.

The new line in `Caravel.toml` is `web = { path = "modules/web" }`, below `[dependencies]`.

Hashes are best left to a library. Add the crate `bcrypt`, which is named after the kind of hash it makes:

```sh
cargo add -q --manifest-path modules/web/Cargo.toml bcrypt
```

`--manifest-path` says which `Cargo.toml` is meant, so that you can stay in the folder of the project.

Now replace the starter code in `login.rs` with this:

**`modules/web/src/login.rs`**

```rust
use caravel_devkit::prelude::*;

/// A login for a website that nginx protects with a password.
///
/// The website needs `auth_basic_user_file` in its configuration, with the same path. Other
/// logins in the file are left alone.
///
/// ```lua
/// caravel.web.Login{
///   path     = "/etc/nginx/logins",
///   user     = "blackbeard",
///   password = "change-me",
/// }
/// ```
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Login {
    /// File with the logins, such as `"/etc/nginx/logins"`.
    path: PathBuf,
    /// Name to log in with.
    user: String,
    /// Password to log in with.
    password: String,
}

impl Login {
    fn file(&self) -> File {
        File::at(&self.path)
    }

    /// The hash in this user's line, if there is one.
    fn hash<'a>(&self, text: &'a str) -> Option<&'a str> {
        text.lines()
            .find_map(|line| line.strip_prefix(&self.user)?.strip_prefix(':'))
    }

    /// The text of the file, with this hash for the user.
    fn with_hash(&self, text: &str, hash: &str) -> String {
        let mut new = self.without(text);
        new += &format!("{}:{hash}\n", self.user);
        new
    }

    /// The text of the file, without the user.
    fn without(&self, text: &str) -> String {
        text.lines()
            .filter(|line| self.hash(line).is_none())
            .map(|line| format!("{line}\n"))
            .collect()
    }

    /// The text of the file as it should be, made from what it is now.
    fn edited(&self, text: &str) -> Result<String> {
        if let Some(hash) = self.hash(text)
            && bcrypt::verify(&self.password, hash).unwrap_or(false)
        {
            return Ok(text.to_string());
        }
        Ok(self.with_hash(text, &bcrypt::hash(&self.password, 8)?))
    }
}

impl Resource for Login {
    type Handle = ();

    fn name(&self) -> String {
        format!("{} in {}", self.user, self.path.display())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let text = self.file().read()?.unwrap_or_default();
        self.file().check(ctx, self.edited(&text)?)
    }

    fn apply(&self, ctx: &Context) -> Result<()> {
        let text = self.file().read()?.unwrap_or_default();
        self.file().write(ctx, self.edited(&text)?)
    }

    fn state(&self) -> Result<()> {
        Ok(())
    }
}
```

It has three parts:

- **The struct** has the parameters. The comments with three slashes are the documentation, as those with `---` are in
  Luau. Your editor shows them when someone hovers over `Login` or one of its parameters, so say there what each
  one is for. The comment above the struct starts with a summary, and ends with an example, which is what most
  people look at first. `caravel lint` runs that example without applying it, so it tells you if you rename a
  parameter and forget the example. `deny_unknown_fields` makes a parameter that is not in the struct an error.
- **`impl Login`** has the functions of your own. All the real work is in `edited`, which gets the text
  of the file and returns what it should be. If the password fits the hash that is there, it returns the
  text as it was. This is what makes the resource idempotent. Otherwise it takes the user's line out and adds a new one at the
  end.
- **`impl Resource for Login`** is what Caravel calls. `name` is what the output says. `check` finds out
  what is different and changes nothing. It returns a list of changes, and an empty list means that all is
  well. `apply` makes the change, and only runs if `check` found something. `state` is for properties,
  which come in step 7.

`File` is not the resource of that name, but a helper with the same care. It replaces the file in one
step, so that nginx never sees half of it, and it keeps the owner and the mode. It also refuses a path
where another user could have planted a link to some other file. Its `check` returns what differs between the
file and the text that you give it, and shows the diff if someone asked for one. `ctx`, the context, tells it
that: it says whether this is a run with `--check`, whether diffs are wanted, and whether the declaration
holds a secret.

`apply` does the same work as `check` once more, and does not use what `check` found. It could not, as each of
these functions runs in a program of its own, which Caravel starts and which ends right after.

`bcrypt::verify` fails if the text in the file is no hash of its kind. `unwrap_or(false)` takes that as a no, so a
line that somebody ruined gets a new hash.

The `8` in `bcrypt::hash(&self.password, 8)` is the cost. Each step up doubles the time it takes to make or
check a hash. For a password file, a high cost is good, as it slows down whoever steals the file and
guesses. But nginx checks the hash again for every page and picture, so it must not take long either.
bcrypt looks at the first 72 bytes of a password only.

## Step 3: Build it and use it

```sh
caravel module build web
```

Cargo downloads and compiles what the program needs, which takes a minute the first time. After that, only
what changed is compiled, which takes a few seconds. It prints a line for each crate. The last lines are:

```text
built modules/web/artifacts/linux-aarch64 (1.9 MB)
wrote modules/web/docs/Login.md
```

On a machine with an Intel or AMD processor, the file is called `linux-x86_64`.

The command did three things:

- It compiled the program and put it in `modules/web/artifacts`. Beside it is `description.json`, with the
  parameters, their types and their documentation, which Caravel asked the program for. It also has a hash of
  your code and of the program, so that Caravel can tell when they do not belong together.
- It wrote the documentation to `modules/web/docs/Login.md`.
- It looked for what is missing in that documentation, such as a parameter without a comment, or a resource without
  an example. That would be a warning.

You run it after each change of the code. It prints these lines each time, so they are left out of the
output on this page from here on.

Add a login to the end of `init.cvl`:

```lua,ignore

caravel.web.Login{
  path     = "/etc/nginx/logins",
  user     = "blackbeard",
  password = "ahoy-1718",
}
```

There is no `require`, as `new-resource` listed the module in `Caravel.toml`. See what would happen
first:

```sh
caravel apply . --check --diff
```

```text
checking init.cvl on web1 (Debian 13, caravel 0.9.0)
--- /etc/nginx/logins
+++ /etc/nginx/logins
@@ -0,0 +1 @@
+blackbeard:$2b$08$WXq6zgxxTQSlwYH8D2oRvO5dGnhEGqMTYtHlZMZeZL1W2QxQxkzbu
would change: web.Login blackbeard in /etc/nginx/logins (created)
6 resources: 5 unchanged, 1 would change
```

`--check` and `--diff` work, and you wrote no code for them: `File` did. The line of the file has the user,
a colon and the hash. `$2b$` is the kind of hash, and `08` the cost. Then come a random part, the salt, and the
hash itself, without anything between them. Because of the salt, your hash is a different one, and it will be
different again when you apply it.

Now apply it, twice:

```sh
caravel apply .
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: web.Login blackbeard in /etc/nginx/logins (created)
6 resources: 5 unchanged, 1 changed
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
6 resources: 6 unchanged, 0 changed
```

The second time nothing changes, as `verify` found that the password fits. Always try this with a
resource of your own. If this one compared the hashes, it would make a new one at every run, and report a
change each time.

Is it a login that nginx accepts? `-u` gives `curl` the name and the password:

```sh
curl -s -u blackbeard:ahoy-1718 http://localhost:8080/
```

```text
Welcome aboard, matey
```

## Step 4: Break it

Someone changes the password by hand, or in this case ruins it. Add another login too, one that Caravel
knows nothing about:

```sh
sed -i 's/^blackbeard:.*/blackbeard:oops/' /etc/nginx/logins
echo 'calico:$2b$08$abcdefghijklmnopqrstuuS5bnyqaZ5G4Ze6E5GvGLVYpVbUGPPCi' >> /etc/nginx/logins
caravel apply . --diff
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
--- /etc/nginx/logins
+++ /etc/nginx/logins
@@ -1,2 +1,2 @@
-blackbeard:oops
 calico:$2b$08$abcdefghijklmnopqrstuuS5bnyqaZ5G4Ze6E5GvGLVYpVbUGPPCi
+blackbeard:$2b$08$9ZrhG5Wm0p3LXm7sX5SXmOQ4bqk1Y4Jm6bXrP0pXq3o2FZk1mFh8K
changed: web.Login blackbeard in /etc/nginx/logins (content)
6 resources: 5 unchanged, 1 changed
```

Blackbeard's line is repaired, and Calico's is as it was. A resource for one line of a file must leave the others
alone. Blackbeard's line moved to the end, as `with_hash` takes the old line out and adds the new one there. The order
does not matter to nginx.

## Step 5: Refuse what cannot be right

First see what you get for nothing. Misspell `user` as `usr` in `init.cvl`, so that the login looks like this:

```lua,ignore
caravel.web.Login{
  path     = "/etc/nginx/logins",
  usr      = "blackbeard",
  password = "ahoy-1718",
}
```

Then check the code without applying it:

```sh
caravel lint
```

```text
warning: web has code in Rust, but no repository of its own. Hosts that get this project from git will not have its binary: see https://caravel-io.github.io/caravel/guide/deploying-modules/
error: web.Login /etc/nginx/logins at init.cvl:35: unknown field `usr`, expected one of `path`, `user`, `password`
```

The warning is for modules that other machines use, which step 14 is about. You use yours on the machine where you build it, so it does not
matter here. `caravel lint` prints it each time, and it is left out below.


Change `usr` back to `user`. Caravel knows the names and types from your struct. It cannot know that a colon in a
name would ruin the file, or that a password is too short. In `login.rs`, add this function below
`name`, inside `impl Resource for Login`:

```rust
    fn validate(&self) -> Result<()> {
        if self.user.is_empty() || self.user.contains([':', '\n']) {
            bail!("user must be a name without a colon, not {:?}", self.user);
        }
        if self.password.len() < 8 {
            bail!("password {:?} is shorter than 8 characters", self.password);
        }
        self.file().check_parameters()
    }
```

The last line has `File` check the path, which must start with `/`.

`validate` gets the parameters and does not look at the system. It runs before `check`, and also with
`caravel lint`, which applies nothing. So you can find such mistakes on another machine, before the code
reaches a server. What can only be known from the system belongs in `check`.

Change the password in `init.cvl` to `"ahoy"`, and run:

```sh
caravel lint
```

```text
error: module web in Caravel.toml: its code in Rust changed after it was built: run `caravel module build web`
```

Caravel never runs a program that is not made from the code beside it. This is about `src`, `Cargo.toml` and
`Cargo.lock`, and not about the time of the files, but about what is in them. Build it, and try again:

```sh
caravel module build web
caravel lint
```

```text
error: web.Login /etc/nginx/logins at init.cvl:35: password "ahoy" is shorter than 8 characters
```

The message says which declaration it is about, and the line it starts on. You only wrote the part after
that.

Change the password to `"ahoy-1722"`, which is long enough, and apply:

```sh
caravel apply .
curl -s -u blackbeard:ahoy-1722 http://localhost:8080/
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: web.Login blackbeard in /etc/nginx/logins (content)
6 resources: 5 unchanged, 1 changed
Welcome aboard, matey
```

## Step 6: Take a login away

Most resources have `ensure`, for whether something should be there. For a login that should be gone,
nobody wants to give a password, so that becomes optional. In `login.rs`, replace the line
`password: String,` and the comment above it with this:

```rust
    /// Password to log in with. A new login needs one. Without it, an existing login keeps its own.
    password: Option<String>,
    /// Whether the login should be there. Defaults to `"present"`.
    #[serde(default)]
    ensure: Ensure,
```

An `Option` is a parameter that people can leave out. `Ensure` comes with the devkit, and is `"present"`
or `"absent"`. With `#[serde(default)]`, it is `"present"` if it is left out. Anything else is an error, without any
code of yours.

Now say what happens without a password. Replace the whole function
`edited` with this:

```rust
    /// The text of the file as it should be, made from what it is now.
    fn edited(&self, text: &str) -> Result<String> {
        if self.ensure == Ensure::Absent {
            return Ok(match self.hash(text) {
                Some(_) => self.without(text),
                None => text.to_string(),
            });
        }
        match (self.hash(text), &self.password) {
            (None, None) => bail!("a new login needs a password"),
            (Some(_), None) => Ok(text.to_string()),
            (Some(hash), Some(password)) if bcrypt::verify(password, hash).unwrap_or(false) => {
                Ok(text.to_string())
            }
            (_, Some(password)) => Ok(self.with_hash(text, &bcrypt::hash(password, 8)?)),
        }
    }
```

The second `match` compares the hash in the file with the password in the manifest:

1. There is no login and no password, so it cannot be made.
2. There is a login and no password, so it stays as it is.
3. There are both, and the password fits, so it stays as it is too.
4. Anything else that has a password gets a new hash.

In `validate`, replace the three lines that start with `if self.password.len()` with these:

```rust
        if let Some(password) = &self.password
            && password.len() < 8
        {
            bail!("password {password:?} is shorter than 8 characters");
        }
```

Remember Calico, whom nobody knows? Add this to the end of `init.cvl`:

```lua,ignore

caravel.web.Login{
  path   = "/etc/nginx/logins",
  user   = "calico",
  ensure = "absent",
}
```

```sh
caravel module build web
caravel apply . --diff
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
--- /etc/nginx/logins
+++ /etc/nginx/logins
@@ -1,2 +1 @@
-calico:$2b$08$abcdefghijklmnopqrstuuS5bnyqaZ5G4Ze6E5GvGLVYpVbUGPPCi
 blackbeard:$2b$08$9ZrhG5Wm0p3LXm7sX5SXmOQ4bqk1Y4Jm6bXrP0pXq3o2FZk1mFh8K
changed: web.Login calico in /etc/nginx/logins (content)
7 resources: 6 unchanged, 1 changed
```

Two declarations share one file here. The name has both the user and the path in it, so the output says which login
changed, and in which file.

## Step 7: Properties

A manifest can read what a declaration returns, such as `blackbeard.changed`. Every resource has that one. Give
yours another: all the users in the file, so that a manifest can find those who should not be there.

In `login.rs`, add this above `impl Login {`:

```rust
/// What a declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct Handle {
    /// Every user in the file.
    users: Vec<String>,
}
```

`changed` is not in it, as Caravel adds that by itself. Change `type Handle = ();` to:

```rust
    type Handle = Handle;
```

At the end of the file, replace the function `state` with this:

```rust
    fn state(&self) -> Result<Handle> {
        let text = self.file().read()?.unwrap_or_default();
        let users = text.lines().filter_map(|line| line.split_once(':'));
        Ok(Handle {
            users: users.map(|(user, _)| user.to_string()).collect(),
        })
    }
```

Caravel calls `state` after each check and each change, so that properties are always up to date. With
`--check` they show how things are now, as nothing was changed. Use it at
the end of `init.cvl`. The first login gets a name, so change its line `caravel.web.Login{` to:

```lua,ignore
local blackbeard = caravel.web.Login{
```

Then add this to the end:

```lua,ignore

for _, user in blackbeard.users do
  print("login: " .. user)
end
```

```sh
caravel module build web
echo "francis:x" >> /etc/nginx/logins
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
login: blackbeard
login: francis
7 resources: 7 unchanged, 0 changed
```

There is a stowaway: nobody knows `francis`. You could delete that line in an editor, or use Caravel for it. `-e` takes the code from the command
line instead of from a file, which is handy for something that you need only once:

```sh
caravel apply -e 'caravel.web.Login{
  path   = "/etc/nginx/logins",
  user   = "francis",
  ensure = "absent",
}'
```

```text
applying code from -e on web1 (Debian 13, caravel 0.9.0)
changed: web.Login francis in /etc/nginx/logins (content)
1 resource: 1 changed
```

It knows your module, as you are in the folder of the project.

## Step 8: Read its documentation

Your comments are now a page of documentation:

```sh
caravel module docs web
```

````text
# web

## caravel.web.Login

A login for a website that nginx protects with a password.

The website needs `auth_basic_user_file` in its configuration, with the same path. Other
logins in the file are left alone.

### Examples

```lua
caravel.web.Login{
  path     = "/etc/nginx/logins",
  user     = "blackbeard",
  password = "change-me",
}
```

### Parameters

| Name | Type | Description |
|---|---|---|
| `path` | string | **Required.** File with the logins, such as `"/etc/nginx/logins"`. |
| `user` | string | **Required.** Name to log in with. |
| `password` | string | Password to log in with. A new login needs one. Without it, an existing login keeps its own. |
| `ensure` | "present", "absent" | Whether the login should be there. Defaults to `"present"`. |

### Metaparameters

| Name | Type | Description |
|---|---|---|
| `on_change` | function or list | A function, such as `svc.reload`, or a list of functions, to run once at the end of the run if this resource changed. |

### Returns

| Property | Type | Description |
|---|---|---|
| `users` | list of strings | Every user in the file. |
| `changed` | boolean | Whether it changed, or in check mode would change. |
````

`password` and `ensure` are not marked as required, as you made them optional. `on_change` and `changed` are
there although you wrote nothing about them, as every resource has them. The same page is in
`modules/web/docs/Login.md`, for people who look at the module on a website such as GitHub.

Editors get the same from this command, which prints Caravel and your module as types in Luau:

```sh
caravel editor types | grep -A 15 "type web_LoginParams"
```

```text
export type web_LoginParams = {
    --- File with the logins, such as `"/etc/nginx/logins"`.
    path: string,
    --- Name to log in with.
    user: string,
    --- Password to log in with. A new login needs one. Without it, an existing login keeps its own.
    password: string?,
    --- Whether the login should be there. Defaults to `"present"`.
    ensure: ("present" | "absent")?,

    -- Metaparameters
    --- A function, such as `svc.reload`, or a list of functions, to run once at the end
    --- of the run if this resource changed.
    on_change: OnChange?,
}
```

If you have [Neovim with caravel.nvim](editor.md) on a machine with this project, open `init.cvl` and
hover over `Login`, or misspell a parameter. This needs neither Rust nor Linux. `caravel module build`
wrote what an editor needs to `artifacts/description.json`.

## Step 9: Keep the password off the screen

The passwords in `init.cvl` are plain text, and Caravel shows more of them than it should. Change
Blackbeard's password to `"ahoy"` once more:

```sh
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
failed: web.Login /etc/nginx/logins at init.cvl:35: password "ahoy" is shorter than 8 characters
1 resource: 0 changed, 1 failed
```

That may be in the log of every server by now. The [built-in resources](resources.md) that could show a
secret take `sensitive` for this. It is one of the **metaparameters**, which mean the same everywhere, and
your resource only has to say that it takes it. In `login.rs`, add this to the struct, below
`ensure: Ensure,`:

```rust
    #[serde(default)]
    sensitive: Sensitive,
```

It needs no comment, as Caravel brings the documentation. With it turned on, this is hidden without any code
of yours:

- the diffs;
- the hashes of the old and the new content, which are otherwise in the
  [run report](../reference/report.md);
- everything that the program prints;
- the details, if it crashes.

Caravel cannot know what is in your own messages, so there you mark what could be secret. In
`validate`, replace the line that starts with `bail!("password ...` with these two:

```rust
            let password = self.sensitive.hide(password);
            bail!("password {password} is shorter than 8 characters");
```

`hide` gives the text itself, or `(sensitive)` if that is turned on. Below `password = "ahoy",` in
`init.cvl`, turn it on:

```lua,ignore
  sensitive = true,
```

```sh
caravel module build web
caravel apply .
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
failed: web.Login /etc/nginx/logins at init.cvl:35: password (sensitive) is shorter than 8 characters
1 resource: 0 changed, 1 failed
```

Now a password that is long enough. Change it to `"ahoy-1720"`:

```sh
caravel apply . --check --diff
```

```text
checking init.cvl on web1 (Debian 13, caravel 0.9.0)
would change: web.Login blackbeard in /etc/nginx/logins (content)
login: blackbeard
7 resources: 6 unchanged, 1 would change
```

You see that something would change, and no longer what. Without `sensitive = true`, there would be a
diff with the old and the new hash, as in step 4. Look at the report of such a run too:

```sh
caravel apply . --check --output json 2>/dev/null | grep -A 4 '"property"'
```

```text
          "property": "content",
          "old": "(sensitive)",
          "new": "(sensitive)"
        }
      ],
```

There would otherwise be a SHA-256 of the whole file in both places. The new parameter is in the
documentation as well, below the metaparameters:

```sh
caravel module docs web | grep '`sensitive`'
```

```text
| `sensitive` | boolean | Keep what this holds off the screen and out of reports: contents and their hashes, diffs, commands and what they print. `(sensitive)` takes their place, and errors leave out the details. The name and path stay. The old version of a file is still kept for `caravel history`, where only root can read it. A decrypted secret turns this on by itself. |
```

As it says, the name stays. So never put a secret in what `name` returns.

## Step 10: A real secret

The password is off the screen, but still in your code. [Secrets](secrets.md) keep it encrypted there.
Make a key for yourself, and one for this machine. Add both to the project:

```sh
caravel secrets key create | caravel secrets admin add me -
caravel secrets key create --host | caravel secrets host add web1 -
```

```text
...
created secrets.toml, which says who can read the secrets: it holds only public keys, and is safe to commit
added me to [admins] in secrets.toml
...
added web1 to [hosts] in secrets.toml
```

The first line is for a person, who can change the secrets. The second one is for this
machine, `web1`, which can read them when it applies the code. Both give the public half of the key to the project.

Put the password in a file for this machine, and encrypt it:

**`data/web1.cvl`**

```lua,ignore
return {
  blackbeard = caravel.encrypt("ahoy-1720"),
}
```

```sh
caravel secrets encrypt data/web1.cvl
```

```text
data/web1.cvl                  1 value encrypted, can be read by: me, web1
```

`data/web1.cvl` belongs to the machine `web1` because of its name. Have a look at the data file: the password is gone from it, and in its
place is `caravel.secret("...")` with a long text. In `init.cvl`, change the line with Blackbeard's password
to this, and delete the line `sensitive = true,`:

```lua,ignore
  password = require("data/web1").unseal().blackbeard,
```

`unseal()` opens the secrets of the file.

```sh
caravel apply . --diff
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
warning: /etc/nginx/logins holds a secret, but every user can read it (mode 0644); recommend setting `mode` to "0600"
changed: web.Login blackbeard in /etc/nginx/logins (content)
login: blackbeard
7 resources: 6 unchanged, 1 changed
```

Two things happened:

- There is no diff, although you deleted `sensitive = true`. A declaration that holds a secret becomes
  sensitive by itself. If your resource did not take `sensitive`, it would not get the secret at all: the
  declaration would fail, and the message would say that it does not take `sensitive`.
- There is a warning. The password in the file is hashed, but it was made from a secret, and `File` in the devkit
  sees that every user of the machine can read the file. It has had the mode `0644`, which is the usual one, since
  step 3. This is a warning and not an error, as there are files that everyone has to read.

Here the warning is right, as whoever can read a hash can try to guess the password. But the mode `0600` that it
recommends is too strict for this file: only root could read it, and nginx has to read it too, which runs in the group
`www-data`.

You could give `Login` parameters for the group and the mode. But they belong to the file, and each `Login` is only about one
line in it. If two logins in one file had different groups, each run would change the group twice. The built-in `File` does this
already, and without `content` it leaves what is in the file alone. So declare the file before the logins that
go in it. In `init.cvl`, add this above `local blackbeard = caravel.web.Login{`:

```lua,ignore
cvl.File{
  path  = "/etc/nginx/logins",
  group = "www-data",
  mode  = "0640",
}

```

With the mode `0640`, root can read and write the file, the group can read it, and nobody else can do anything.

```sh
caravel apply .
ls -l /etc/nginx/logins
curl -s -u blackbeard:ahoy-1720 http://localhost:8080/
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /etc/nginx/logins (group root -> www-data, mode 0644 -> 0640)
login: blackbeard
8 resources: 7 unchanged, 1 changed
-rw-r----- 1 root www-data 66 Dec 27 12:00 /etc/nginx/logins
Welcome aboard, matey
```

The logins keep the group and the mode, as `write` leaves alone what you do not set. On a new machine, `File` makes an
empty file with the right mode, before any password is in it.

## Step 11: React to a change

`on_change` works with every resource, so also with yours. nginx reads the file at each visit and needs
no reload. But you may want a log of when passwords changed. In `init.cvl`, add this above
`local blackbeard = caravel.web.Login{`:

```lua,ignore
local note = cvl.Exec{
  name      = "note the change",
  command   = 'echo "$(date +%F) a login changed" >> /var/log/logins.log',
  on_demand = true,
}

```

`on_demand = true` means that it only runs when something calls it. Without that, an `Exec` runs where it is
declared. Below `password = require("data/web1").unseal().blackbeard,`
add:

```lua,ignore
  on_change = note.run,
```

Then break the file again, and apply twice:

```sh
sed -i 's/^blackbeard:.*/blackbeard:oops/' /etc/nginx/logins
caravel apply .
caravel apply .
cat /var/log/logins.log
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: web.Login blackbeard in /etc/nginx/logins (content)
login: blackbeard
changed: Exec note the change
10 resources: 8 unchanged, 2 changed
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
login: blackbeard
9 resources: 9 unchanged, 0 changed
2026-12-27 a login changed
```

Only the run that changed something wrote a line. The command ran after the `print`, as `on_change` is kept until
the end of the run. If several declarations have the same `on_change`, it still runs once.

You wrote no code for this either. Caravel calls `on_change` when `check` found a change and `apply` made it.

## Step 12: A method

`note.run` is a method: something that a declaration can do. `Login` gets one too. Someone lost their
laptop, and must be signed out now, whatever their password is.

A browser sends the password again with every page, and nginx keeps no sessions. So the way to sign
someone out is to change the password. The method `lock` replaces it with a random one that nobody knows.

Add another library, for the random part:

```sh
cargo add -q --manifest-path modules/web/Cargo.toml getrandom
```

In `login.rs`, add this to `Handle`, below `users: Vec<String>,`:

```rust
    /// Replace the password with one that nobody knows, which signs the user out at once. It stays
    /// like that until the login is declared with its password again.
    lock: Action,
```

An `Action` has no value: it says that there is a method of that name. In `state`, add this below the line
that starts with `users:`:

```rust
            lock: Action,
```

And say what it does, with a function below `state`:

```rust
    fn apply_action(&self, ctx: &Context, _action: &str) -> Result<()> {
        let text = self.file().read()?.unwrap_or_default();
        if self.hash(&text).is_none() {
            bail!("there is no login to lock");
        }
        let mut random = [0; 32];
        getrandom::fill(&mut random)?;
        let hash = bcrypt::hash(random, 8)?;
        self.file().write(ctx, self.with_hash(&text, &hash))
    }
```

`_action` is the name of the method, for resources that have several.
`check` and `apply` are not called for a method. There is a `check_action` too, for a method that sometimes has
nothing to do. Without one, Caravel takes it that calling the method always changes something, and with
`--check` it says so and does not call `apply_action`.

You need this once and not at every run, so give it a manifest of its own:

**`lock-blackbeard.cvl`**

```lua,ignore
-- This changes nothing. It only gets a handle on the login that is there.
local blackbeard = caravel.web.Login{
  path = "/etc/nginx/logins",
  user = "blackbeard",
}
-- This does.
blackbeard.lock()
```

A method belongs to a handle, and a declaration is what returns one. This declaration only has what is needed to find the login:
the file and the user. It says nothing about the password, so there is nothing to change. You wrote that yourself, in `edited`:

```rust
            (None, None) => bail!("a new login needs a password"),
            (Some(_), None) => Ok(text.to_string()),
```

The second line is this case: there is a login and no password, so the text of the file stays as it is. The first line is what happens if
`blackbeard` does not exist. The declaration then fails with that message, and the run stops there, before `blackbeard.lock()`.

```sh
caravel module build web
caravel apply lock-blackbeard.cvl
curl -s -o /dev/null -w "%{http_code}\n" -u blackbeard:ahoy-1720 http://localhost:8080/
```

```text
applying lock-blackbeard.cvl on web1 (Debian 13, caravel 0.9.0)
changed: web.Login blackbeard in /etc/nginx/logins (lock)
2 resources: 1 unchanged, 1 changed
401
```

The declaration and the call of the method each count as one in the last line. Blackbeard has been put ashore. But `init.cvl` still has her password, so the next run lets her in again:

```sh
caravel apply .
curl -s -o /dev/null -w "%{http_code}\n" -u blackbeard:ahoy-1720 http://localhost:8080/
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: web.Login blackbeard in /etc/nginx/logins (content)
login: blackbeard
changed: Exec note the change
10 resources: 8 unchanged, 2 changed
200
```

That is how it should be: the manifest says what is true. `lock` is for the first minute. After that,
change the password in `data/web1.cvl`, or set `ensure = "absent"`.

Methods also work in the `on_change` of another resource, as in `on_change = blackbeard.lock`.

## Step 13: Test it

So far you tried everything by hand. `edited` needs no file and no nginx, only text, so it is easy to test.
Add this to the end of `login.rs`:

```rust

#[cfg(test)]
mod tests {
    use super::*;

    fn login(password: &str) -> Login {
        Login::declare(json!({
            "path": "/etc/nginx/logins",
            "user": "blackbeard",
            "password": password,
        }))
        .unwrap()
    }

    #[test]
    fn changes_only_its_own_line() {
        let before = "calico:x\nblackbeard:y\nannette:z\n";
        let after = login("ahoy-1718").edited(before).unwrap();
        assert!(after.starts_with("calico:x\nannette:z\nblackbeard:$2b$"));
    }

    #[test]
    fn keeps_a_password_that_fits() {
        let first = login("ahoy-1718").edited("").unwrap();
        assert_eq!(login("ahoy-1718").edited(&first).unwrap(), first);
        assert_ne!(login("ahoy-1722").edited(&first).unwrap(), first);
    }
}
```

`Login::declare` makes a `Login` as a manifest would, `validate` included. The second test is the one that every resource
should have: what `edited` made once, it leaves alone the next time. In a test, `unwrap` is fine. In the resource itself, use
`?`, so that people get a message.

```sh
cargo test -q --manifest-path modules/web/Cargo.toml
```

This compiles everything once more, as tests use other settings, and runs them:

```text
running 2 tests
..
test result: ok. 2 passed; 0 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.02s
```

[`caravel module test web`](modules.md#test-a-module-in-a-container) runs them too, and then applies the examples in a container.

`annette` is there on purpose. Would your code have mixed that login up with `blackbeard`? In `hash`, the colon after the
name prevents that.

The tests are in `login.rs`, so its code has changed. Build it once more:

```sh
caravel module build web
```

Your module is finished, and works in this project. **You do not have to publish anything.** The last step is for a module that
you want to use in several projects or to give to others. If you only want to know how that works, read it without typing
anything.

## Step 14: Publish it (optional)

A module that hosts download has a git repository of its own. Its binaries are not in git, where every version of them
would stay for ever. They are files of a **release**, which GitHub or GitLab builds from your code when you push a tag. This needs a
**public** repository, as hosts download the binaries without a password. If yours cannot be public, or if you have a
[Caravel server](deploying-modules.md#publish-to-a-caravel-server), [Deploying your modules](deploying-modules.md) has other ways.

Start the repository beside the project, and copy the module there:

```sh
cd ~
caravel init caravel-web --module web --yes
cd caravel-web
cp -r ~/members/modules/web/{Cargo.toml,Cargo.lock,.gitignore,src,artifacts,docs} .
caravel lint
```

```text
created caravel-web/Caravel.toml
created caravel-web/.gitattributes
no mistakes found in .
```

You copied everything except `target`, the folder where cargo keeps what it compiled. The new `Caravel.toml` says that this
folder is a module, and that it is called `web`. Now add the files that make GitHub check each change and build the releases. For
GitLab, write `gitlab` instead:

```sh
caravel init --ci github
```

If git does not know you yet, tell it who you are:

```sh
git config --global user.name "Your Name"
git config --global user.email "you@example.com"
```

Create an empty public repository called `caravel-web` on GitHub. Then commit everything, give this version a name with a tag, and
push both:

```sh
git init -q -b main
git add .
git commit -q -m "Add Login"
git tag v1.0.0
git remote add origin <address of the repository>
git push -q origin main v1.0.0
git ls-files
```

```text
.gitattributes
.github/workflows/caravel-release.yml
.github/workflows/caravel.yml
.gitignore
Caravel.toml
Cargo.lock
Cargo.toml
artifacts/description.json
docs/Login.md
src/login.rs
src/main.rs
```

`artifacts/description.json` is in git, as it is text, and has what editors and the documentation need. The binary beside it is not:
`.gitignore` leaves it out.

The tag starts the build, which takes a few minutes. You can follow it under "Actions" on the page of your repository. When it is
done, "Releases" has `v1.0.0` with three files: the binaries `web-linux-aarch64` and `web-linux-x86_64`, and `web-SHA256SUMS`
with the hashes of both.

### Use it in another project

Your module is out in the world. Now change sides: you are a colleague, who runs a web shop and wants only the staff to see its
orders. You have never seen the code of `Login`, and have no Rust. You start a project of your own, and add the module to it:

```sh
cd ~
caravel init shop --bare
cd shop
caravel module add <address of the repository> --tag v1.0.0
```

```text
added web v1.0.0 (3f1c2ab) to Caravel.toml and Caravel.lock
it has binaries for linux-aarch64 and linux-x86_64
use it as caravel.web.Login
```

The code in brackets is the start of the commit, and yours is different. `Caravel.lock` has the whole commit, and the hash of each
binary. A host downloads the one for its own processor, and does not run it if the hash is another. So nobody can exchange a binary
later without you noticing.

The page with the orders is a second website on the same nginx, on port 8081 and with logins of its own. Create `init.cvl` with this:

**`init.cvl`**

```lua,ignore
local cvl = caravel.core

cvl.Package{
  name = "nginx",
}

cvl.File{
  path   = "/opt/shop",
  ensure = "directory",
}
cvl.File{
  path    = "/opt/shop/index.html",
  content = "3 anchors sold today\n",
}

cvl.File{
  path  = "/etc/nginx/shop-logins",
  group = "www-data",
  mode  = "0640",
}
caravel.web.Login{
  path     = "/etc/nginx/shop-logins",
  user     = "mary",
  password = "clew-bay",
}

local conf = cvl.File{
  path    = "/etc/nginx/conf.d/shop.conf",
  content = [[
server {
  listen 8081;
  root /opt/shop;
  auth_basic "Orders";
  auth_basic_user_file /etc/nginx/shop-logins;
}
]],
}

cvl.Service{
  name      = "nginx",
  ensure    = "running",
  reload_if = { conf.changed },
}
```

It is the website of step 1 again, but this time the logins are there from the start. Apply it, and visit the page without a login
and with one:

```sh
caravel apply .
sleep 1
curl -s -o /dev/null -w "%{http_code}\n" http://localhost:8081/
curl -s -u mary:clew-bay http://localhost:8081/
```

```text
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: File /opt/shop (created)
changed: File /opt/shop/index.html (created)
changed: File /etc/nginx/shop-logins (created)
changed: web.Login mary in /etc/nginx/shop-logins (content)
changed: File /etc/nginx/conf.d/shop.conf (created)
changed: Service nginx (reloaded)
7 resources: 1 unchanged, 6 changed
401
3 anchors sold today
```

Mary gets in, and nobody else does. That took one declaration, and the shop did not have to know anything about hashes. This is what
the module is for.

[Deploying your modules](deploying-modules.md) goes on from here: new versions, building a release yourself, and binaries on a web server
of your own.

## What you learned

- A resource in Rust is a struct with the parameters, and a few functions: `name`, `check`, `apply` and
  `state`.
- `check` finds what is different and changes nothing. After an `apply`, it must find nothing.
- `on_change`, `--check`, `--diff` and `changed` work by themselves. For `sensitive`, you add the
  parameter and mark what your own messages could show.
- A method is an `Action` in the handle, and code in `apply_action`.
- Keep the real work in a function from text to text. It is easy to test.
- `caravel module build` compiles the program. To share a module, push a tag, and a release has the binaries.

**A module can do anything on your servers, as root**, and a binary is harder to read than
Luau. Only use modules from people you trust, and build them from their source if you want to be sure.

[Modules](modules.md#writing-a-module-in-rust) has the rest, such as how to run a command safely.

To practice, add a parameter `cost`, the number that is now `8`. A higher one makes hashes slower to
guess, and each page slower to load. Refuse what `bcrypt` does not take, which is anything below 4 or
above 31.

Then add `writes`, so that nobody can purge the folder with the logins by accident:
The [Using and writing modules](modules.md) guide has the code for it, under [Files that a purge would delete](modules.md#files-that-a-purge-would-delete).

When you are done, `docker rm -f web1` on your own computer deletes the container.
