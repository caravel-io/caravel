# The life of a resource

**Learn:** [Your first manifest](first-manifest.md) · **Use:** [Resources](resources.md) · **Look up:** [`Sysctl`](../reference/sysctl.md)

This page follows one declaration from a line of Lua into Rust, down to the kernel, and back into Lua as a handle. It helps if you
have written a small tool in Rust. You do not need any of this to use Caravel.

The example is `Sysctl`, as it is short and does all that a resource can do:

```lua
local swap = caravel.core.Sysctl{
  name  = "vm.swappiness",
  value = 1,
}

print(swap.changed, swap.value)
```

## The way in one picture

```text
 Lua     the declaration above
            |
            |  a table
            v
 Rust    1. deserialize    the table becomes a struct        a wrong name or type ends here
         2. validate       is it possible at all?            looks at the parameters only
         3. check          what is different on this host?   a list of changes, maybe empty
         4. apply          make these changes                not with --check, nor without changes
         5. record         a line on the screen, an entry in the report
            |
            |  a handle
            v
 Lua     swap.changed   is known already
         swap.value     asks Rust, which looks at the system again
```

The next line of the manifest runs when all of that is done. There is no catalog that is compiled first, as in Puppet: a manifest is a program, and a
declaration is a function call.

## A resource is a struct

This is all that Caravel knows about the parameters of `Sysctl`, with the comments shortened:

```rust
// src/resource/sysctl.rs
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Sysctl {
    pub name: String,
    #[serde(default)]
    pub ensure: Ensure,
    pub value: Option<Setting>,
    pub owner: Option<Owner>,
    pub group: Option<Owner>,
    pub mode: Option<String>,
}
```

The two derives do most of the work:

- **`Deserialize`** turns the Lua table into the struct. Lua tables and JSON objects are the same to [serde](https://serde.rs), so nobody writes code that takes
  parameters out of a table.
- **`JsonSchema`** describes the struct as data, with its comments. The [reference](../reference/sysctl.md), the types for your editor and this website's
  tables are made from that.

What it can do is a trait, `Resource`. This is what every resource has to write itself:

```rust
// src/resource/mod.rs
pub trait Resource: DeserializeOwned + JsonSchema {
    type Handle: Serialize + JsonSchema;
    const TYPE: &'static str;
    const NAMED_BY: &'static [&'static str];
    fn get_with() -> Option<Value>;
    fn name(&self) -> String;
    fn validate(&self) -> Result<()>;
    fn check(&self, ctx: &Context) -> Result<Vec<Change>>;
    fn apply(&self, ctx: &Context, changes: &[Change]) -> Result<()>;
    fn state(&self) -> Result<Self::Handle>;
```

`TYPE` is its name in Lua. `NAMED_BY` says which parameters tell one from another, here `name`. `get_with` is what `caravel.core.Sysctl.get` needs to read a setting without managing it. The trait has more functions, with a default that suits most
resources, such as `writes` for the files that it creates.

## 1. From a table to a struct

When a run begins, Caravel puts a function for each resource into the table `caravel.core`. The call in the manifest ends up here:

```rust
// src/engine/declare.rs
    let mut at = serde_path_to_error::Track::new();
    let given = mlua::serde::Deserializer::new(params);
    let resource = R::deserialize(serde_path_to_error::Deserializer::new(given, &mut at));
```

`R` is the struct. `serde_path_to_error` remembers where in the table something went wrong, so a mistake has the name of the parameter in its message:

```text
error: Sysctl vm.swappiness at d.cvl:1: value: it must be a string or a number
```

`deny_unknown_fields` makes a typing mistake an error. Without it, `valeu = 1` would be ignored in silence:

```text
error: Sysctl vm.swappiness at c.cvl:1: unknown field `valeu`, expected one of `name`, `ensure`, `value`, `owner`, `group`, `mode`
```

Before this step, some things that belong to every resource are taken care of: `on_change` is taken out of the table, a template is filled in, and if a
value is a [secret](secrets.md), the resource is marked as sensitive.

## 2. Validate: is it possible at all?

`validate` refuses what can never be right, such as a name that leads out of `/proc/sys`. It only looks at the parameters and never at the system. So `caravel lint`
can call it on your laptop, for a host that is somewhere else.

Because of this, Caravel can go through the whole manifest before it changes anything. `caravel apply` runs your code twice: first without looking at the system or
changing it, to find mistakes far down, and then for real.

## 3. Check: what is different?

`check` compares the system with the declaration and returns a list of changes. An empty list means that all is as declared. This is the heart of it for the value of a setting:

```rust
// src/resource/sysctl.rs
            let wanted = self.wanted()?;
            if live.as_ref() != Some(&wanted) {
                changes.push(Change::new("value", live, wanted));
            }
```

`live` is what `/proc/sys/vm/swappiness` says. A `Change` is a property with its old and its new value. It ends up on the screen and in the report.

`Sysctl` also has a file in `/etc/sysctl.d`, so that the value is there after a restart. For this it does not write any code of its own. It builds a `File` and asks that one:

```rust
// src/resource/sysctl.rs
        changes.extend(self.file(ctx)?.check_as_item(ctx)?);
```

Many resources are made of others in this way. All that `File` knows about links, modes, SELinux and [taking back a change](history.md) then holds for them too.

## 4. Apply: change only that

What happens with the list is the same for every resource, and is one function in the engine. With `--check`, it stops after the first step:

```rust
// src/engine/run.rs
    let changed = !record.changes.is_empty();
    if changed && ctx.check {
        record.status = Status::WouldChange;
    } else if changed {
        match action {
            Some(action) => resource.apply_action(action, &record.changes)?,
            None => resource.apply(ctx, &record.changes)?,
        }
        record.status = Status::Changed;
    }
```

So `--check` is not a second way through the code that could forget something. It is the same way, and ends earlier.

`apply` of `Sysctl` gives the kernel the value first and writes the file after that. If the kernel refuses the value, nothing wrong gets into the file. If the file cannot be written, the
kernel gets its old value back. Each resource thinks about its own order like this, as only it knows what can go wrong halfway.

## 5. The result

The first run changes two things, and the second one nothing:

```text
$ caravel apply init.cvl
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
changed: Sysctl vm.swappiness (value 10 -> 1; /etc/sysctl.d/zzz-caravel-1-vm.swappiness.conf created)
true	1
1 resource: 1 changed in 20 ms

$ caravel apply init.cvl
applying init.cvl on web1 (Debian 13, caravel 0.9.0)
false	1
1 resource: 1 unchanged, 0 changed in 6 ms
```

The [report](../reference/report.md) has the same as data. If a resource fails, the run stops there, and the resource is in the report with its error. See [Handling failures](failures.md).

## Back in Lua: the handle

The call returns a table, but a nearly empty one. It only holds what the run did, such as `changed`. For every other property, Lua asks Rust at the moment
that your code reads it. In plain Lua, it would look like this:

```text
local handle = setmetatable({ changed = true }, {
  __index = function(_, property)
    return look_at_the_system(property)   -- a function in Rust
  end,
})
```

What Rust answers comes from `state`, which fills in another struct:

```rust
// src/resource/sysctl.rs
        Ok(SysctlHandle {
            name: self.dotted(),
            value: self.live().ok().flatten(),
            path: self.path().display().to_string(),
        })
```

This has two consequences:

- **A property is right also later.** If an `Exec` changes the setting after your declaration, `swap.value` has the new value.
- **It costs nothing if nobody asks**, and a little each time that somebody does. In a loop with thousands of rounds, keep it in a variable.

With `--check`, some properties cannot be known. The value would be 1 after a real run, but nothing was changed. Rather than show the old value as if it were the new one, the handle says
`(unknown)`:

```text
$ caravel apply init.cvl --check
checking init.cvl on web1 (Debian 13, caravel 0.9.0)
would change: Sysctl vm.swappiness (value 10 -> 1; /etc/sysctl.d/zzz-caravel-1-vm.swappiness.conf created)
true	(unknown)
1 resource: 1 would change in 6 ms
```

Some handles have functions too, such as `reload` of a [`Service`](../reference/service.md). Calling one goes through steps 3 to 5 again, with `check_action` and `apply_action` in place of `check` and `apply`.

## Resources from modules

The engine does not know the struct `Sysctl`. It only sees something that can be checked and applied, behind a second trait, `Instance`. So a resource can come from elsewhere:

| Where it is from | What a declaration does |
|---|---|
| Core | Calls the functions above |
| A module in Luau | Checks the parameters against the type `Params` of the module, and calls its function, which declares other resources |
| A module in Rust | Starts the program of the module for each step, and exchanges JSON with it over standard input and output |

A module in Rust is a program and not a library, as Rust has no stable binary interface. A library that was compiled with another version of Rust could do anything, and one that crashes would take Caravel along. The price is
a new process for each step.

## Why it is like this

**Why no catalog?** Puppet first compiles all resources into a graph, sorts it, and then applies it. That lets it find a good order by itself, but you have to state each dependency, and code cannot use what an earlier
resource did. In Caravel the order is the one in the file, and `if swap.changed then` works. The price: Caravel does not know what comes later. It runs your code once without changes for that reason, before the real run.

**Why is `check` apart from `apply`?** It would be shorter to have one function that looks and changes. But then every resource would have to respect `--check` at each step by itself, and forgetting it once would change a system during a dry run.

**What is weak about it?** Between `check` and `apply`, somebody else can change the system. Caravel only makes sure that two of its own runs never overlap. And a check can only guess about what an earlier step
would make: it says "would change" when in doubt.

## Where to look in the code

| File | What is there |
|---|---|
| `src/resource/sysctl.rs` | The resource of this page |
| `src/resource/mod.rs` | The traits `Resource` and `Instance`, and the list of all resources |
| `src/engine/declare.rs` | What a declaration goes through |
| `src/engine/run.rs` | Check, apply and record |
| `src/engine/handle.rs` | Handles |

To add a resource of your own to Caravel, see [How Caravel is put together](https://github.com/caravel-io/caravel/blob/main/docs/dev/ARCHITECTURE.md). For one that is only yours, write [a module](modules.md).
