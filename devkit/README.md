# caravel-devkit

Write modules for [Caravel](https://github.com/caravel-io/caravel), a configuration management tool, in Rust. A module adds resources
that a manifest uses like the built-in ones:

```lua
caravel.web.Login{
  path = "/etc/issue",
}
```

Start with a new resource, which has a comment on every part:

```sh
mkdir web && cd web
caravel init --module web
caravel module new-resource Login --rust
caravel module build web
```

- [Write a module in Rust](https://caravel-io.github.io/caravel/guide/tutorial-rust-module/), a tutorial
- [Modules](https://caravel-io.github.io/caravel/guide/modules/), with everything that they can do
- [The documentation of the crate](https://docs.rs/caravel-devkit)

Most modules need no Rust: one in Luau combines the resources that are there. Rust is for what those cannot do.
