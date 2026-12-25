# Caravel

Configuration management with resources written in Rust and manifests written in
[Luau](https://luau.org). A manifest is a program: resources run immediately, top to
bottom, so you can use loops, conditions and the results of earlier resources.

```lua
for i = 1, 3 do
  caravel.core.File{ path = "/tmp/file" .. i .. ".txt", content = "hello world\n" }
end
```

Caravel is in early development. It manages Linux hosts with apt or dnf and systemd.
