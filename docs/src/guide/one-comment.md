# One comment, six places

Every project has this moment: an option gets a new default. Somebody changes the code, and the website, and forgets the manual page. A year later, three texts about the same option say three different things, and the help in your editor
is a fourth.

Caravel has more places than most where a parameter is explained. Here is how many of them are written by hand:

```rust
// src/resource/sysctl.rs
    /// Name of the setting, such as `"vm.swappiness"`. If a part of it has a dot, use slashes
    /// between the parts, as in `"net/ipv4/conf/eth0.100/forwarding"`.
    pub name: String,
```

One. This comment, above the field that it is about.

## Where it ends up

The first place is the website. The [page about `Sysctl`](../reference/sysctl.md) has the comment in its table of parameters. All pages of the reference are made like this, also those about the commands, the settings and the facts.

The second is the manual page, which also works on a server with no browser and no network:

```sh
man caravel-Sysctl
```

The third and the fourth are in your editor. When you hover over a resource, it shows the summary, the parameters with their types, an example, and a link to the page on the website.

While you type, after `caravel.core.Sysctl{`, it offers `name`, with this text beside it.

The fifth is the type checker. The same field is also a type in Luau, so `name = 5` is underlined before you run anything:

```text
export type SysctlParams = {
    --- Name of the setting, such as `"vm.swappiness"`. If a part of it has a dot, use slashes
    --- between the parts, as in `"net/ipv4/conf/eth0.100/forwarding"`.
    name: string,
```

The sixth is the text for AI assistants: `caravel ai skill manifest` prints what an assistant should know to write manifests, with every resource in it.

A seventh is not a text at all. The struct is also what reads your manifest. If you write `nmae`, the message lists the names that exist, and that list comes from the same fields:

```text
error: Sysctl vm.swappiness at c.cvl:1: unknown field `valeu`, expected one of `name`, `ensure`, `value`, `owner`, `group`, `mode`
```

So the docs cannot name a parameter that the program does not know. There is nothing to compare, as they are the same thing.

## How it gets there

Rust throws comments away when it compiles. But `///` is not quite a comment: to the compiler, it is an attribute, and a derive macro can read attributes. Caravel uses [schemars](https://docs.rs/schemars), which turns a struct into a
JSON Schema:

```rust
// src/resource/sysctl.rs
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Sysctl {
```

```text
 /// comment + field
        |
        |  #[derive(JsonSchema)]
        v
   JSON Schema, as data in the program
        |
        +--> Markdown   reference on the website, text for AI
        +--> roff       manual pages
        +--> Luau       types, hover, completion
```

Each arrow at the bottom is a few hundred lines of Rust that walk through the schema. Nobody parses source code, and adding a resource means adding a struct: the rest follows.

Your own modules get all of it too. A [module in Luau](modules.md) has its comments in the type `Params`, and `caravel module build` writes its pages. Your editor shows your `caravel.apache.VirtualHost` exactly like
`caravel.core.File`.

## Text that is tested

A comment can still be wrong. An example with a typo is worse than none, as people copy it. So the docs are part of the tests, and a change that breaks them cannot be committed unnoticed:

| The test asks | So this cannot happen |
|---|---|
| Does everything public have a comment? | A parameter without an explanation |
| Are the generated pages the same as what would be generated now? | A comment that changed, and a website that did not |
| Does every example in Lua pass the checks of a real run? | An example with a misspelled parameter |
| Does each command in the text exist, with its options? | A command that was renamed |
| Is each message in the docs one that the programs can print? | A message that you search for and never find |
| Is every command, option and setting explained somewhere besides the reference? | A feature that nobody hears about |

Even this page is tested. The blocks of Rust above begin with the name of a file, and a test looks for each of their lines in that file, in the same order. If somebody changes the comment about `name`, the test fails until this page shows
the new one.

## Where to look in the code

| File | What is there |
|---|---|
| `src/docs/book.rs` | From the schema to Markdown |
| `src/docs/man.rs` | To manual pages |
| `src/docs/luau.rs` | To types, and what the editor shows |
| `examples/gendocs.rs` | The program that writes all of it |
| `tests/docs.rs`, `tests/agreement.rs` | The questions in the table |
