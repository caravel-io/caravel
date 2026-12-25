# The Caravel Book

Caravel configures computers from code. You describe how a host should be, in a
**manifest**, and `caravel apply` makes it so.

```lua
caravel.core.Package{ name = "nginx" }
caravel.core.Service{ name = "nginx", ensure = "running", enable = true }
```

Manifests are written in [Luau](https://luau.org), a small and fast dialect of Lua. The
resources they declare, such as files, packages and services, are written in Rust. A
manifest is a real program: it runs top to bottom, each resource takes effect as it is
reached, and you can use loops, conditions and the results of earlier steps.

## Where Caravel is today

Caravel is in early development.

| Works | Not built yet |
|---|---|
| `File`, `Exec`, `Package` and `Service` | The scheduled agent |
| Single manifests and code directories | Server and inventory |
| Check mode, diffs and run reports | Your own modules |
| Built-in and custom facts | Commands across many hosts |
| Encrypted values and files | |
| Editor support for Neovim | |

`Package` and `Service` manage Linux hosts with apt or dnf, and systemd. `File`, `Exec`
and facts also work on macOS.

## How to read this book

New to Caravel? Read from [Installation](guide/installation.md) through the
[tutorial](guide/tutorial.md), then dip into the later chapters as you need them. The
**Reference** at the end lists every command, resource, fact and file format; it is
generated from the source code.
