# The manifest language

Caravel manifests are written in [Luau](https://luau.org), a dialect of
[Lua](https://www.lua.org). This page covers all you need of it for the rest of the book. You
do not have to know any Lua. If you do, read about [strings](#strings), then skip to
[what Caravel does differently](#undefined-variables-and-nil).

## Try the examples

Make a file called `learn.cvl`:

```lua
print("Ahoy!")
```

Run it:

```sh
caravel apply learn.cvl
```

It prints `Ahoy!`, followed by a summary showing that no resources were declared. Nothing
here changes your machine and you do not need root, so edit the file and run it as often as
you like.

## Comments

```lua
-- Two dashes start a comment. It runs to the end of the line.

--[[
  A longer comment
  can span several lines.
]]
```

## Variables

A variable gives a name to a value. Create one with `local`:

```lua
local name = "blog" -- a string (text)
local port = 8080 -- a number
local enabled = true -- a boolean: true or false
local owner = nil -- nil means "no value"

port = port + 1 -- change it later, without `local`
print(name, port) -- blog  8081
```

`port += 1` does the same. Always write `local` when you create a variable.

## Numbers

The usual arithmetic works:

```lua
print(2 + 3 * 4) -- 14
print(10 / 4) -- 2.5
print(10 // 4) -- 2, dividing and rounding down
print(10 % 4) -- 2, the remainder
```

## Strings

Text goes in double or single quotes. `..` joins strings, and `#` gives the length:

```lua
local name = "blog"
print("site-" .. name) -- site-blog
print(#name) -- 4
```

### String interpolation

In a string written with backticks, anything inside `{ }` is replaced by its value:

```lua
local name = "blog"
local port = 8080

print(`{name} listens on port {port}`)
print(`the next port is {port + 1}`)
```

This is usually easier to read than joining with `..`. It only works with backticks: in
`"{name}"` the braces are ordinary characters. To put a real brace in a backtick string,
write `\{`:

```lua
local port = 8080
print(`server \{ listen {port}; }`) -- server { listen 8080; }
```

A value that is not there is a mistake, so `nil` stops the run instead of ending up in a file. Give it
a default with `or`, as in `` `{site.port or 80}` ``. A table is an error too: join a list with
`table.concat(users, ", ")`.

Interpolation comes from Luau; standard Lua does not have it.

### Strings with several lines

`[[ ]]` holds text that spans lines, such as a small configuration file:

```lua
local motd = [[
Welcome aboard.
This host is managed by Caravel.
]]
print(motd)
```

Nothing is replaced inside `[[ ]]`, and backtick strings cannot span lines. For a longer text
with values in it use a [template](templates.md), or `string.format` to keep a short one in the
manifest:

```lua
local config = string.format(
  [[
name = %s
port = %d
]],
  "blog",
  8081
)
```

## Tables

Tables are the one way to group values in Lua. A table can be a list:

```lua
local users = { "blackbeard", "mary", "francis" }

print(users[1]) -- blackbeard: lists count from 1
print(#users) -- 3

table.insert(users, "calico") -- add to the end
```

Or it can hold named values:

```lua
local site = {
  name = "blog",
  port = 8080,
}

print(site.name) -- blog
site.port = 9090 -- change a value
print(site.tls) -- nil: there is no such name
```

And tables can hold other tables:

```lua
local sites = {
  {
    name = "blog",
    port = 8080,
  },
  {
    name = "docs",
    port = 8081,
  },
}

print(sites[2].name) -- docs
```

## Conditions

```lua
local port = 8080

if port < 1024 then
  print("needs root")
elseif port == 8080 then
  print("the usual alternative")
else
  print("something else")
end
```

Compare with `==`, `~=` (not equal), `<`, `>`, `<=` and `>=`. Combine conditions with
`and`, `or` and `not`. Only `false` and `nil` count as false: `0` and `""` are true.

To choose between two values, `if` also fits on one line. This form has no `end`:

```lua
local family = "debian"
local admin_group = if family == "debian" then "sudo" else "wheel"
```

`or` is a handy way to give a default:

```lua
local site = {
  name = "blog",
}
local port = site.port or 8080 -- 8080, as site.port is nil
```

## Loops

Count with a `for` loop:

```lua
for i = 1, 3 do
  print(`worker {i}`)
end
```

Go through a list with `ipairs`, which gives each position and value:

```lua
local users = { "blackbeard", "mary" }

for i, user in ipairs(users) do
  print(i, user)
end
```

Write `_` for something you do not need, as in `for _, user in ipairs(users)`.

For named values use `pairs`. In Caravel it visits them in order of their names, so a
manifest does the same thing on every run. (In plain Lua the order is not fixed.) Use a list
when you want to choose the order yourself:

```lua
local ports = {
  blog = 8080,
  docs = 8081,
}

for name, port in pairs(ports) do
  print(name, port)
end
```

Always use one of the two. A loop without either, `for name, port in ports do`, also works, but
does not promise the order.

## Functions

A function is a piece of code you can run whenever you like:

```lua
local function greet(name)
  return `Ahoy, {name}!`
end

print(greet("Blackbeard")) -- Ahoy, Blackbeard!
```

A function is also a value. `greet` is the function itself; `greet("Blackbeard")` runs it.

When the only argument is a table, you can leave out the parentheses. These two lines do
the same thing:

```lua
local function show(site)
  print(site.name, site.port)
end

show({
  name = "blog",
  port = 8080,
})
show{
  name = "blog",
  port = 8080,
}
```

## Syntax errors

Leave out a quote or an `end` and Caravel tells you the file and line where it got lost,
such as `learn.cvl:7:`. The mistake is on that line or a little above it.

## Resources

A resource such as `File` is a function that takes a table:

```lua
local cvl = caravel.core
local users = { "blackbeard", "mary" }

cvl.File{
  path   = "/tmp/crew",
  ensure = "directory",
}

for _, user in ipairs(users) do
  cvl.File{
    path    = `/tmp/crew/{user}`,
    content = `Welcome, {user}.\n`,
  }
end
```

`caravel.core` is a table, so `local cvl = caravel.core` gives it a shorter name. Preview
what this would do with `caravel apply learn.cvl --check`.

Put resources you want to reuse in a function:

```lua
local function site(name, port)
  local dir = "/tmp/site-" .. name
  caravel.core.File{
    path   = dir,
    ensure = "directory",
  }
  caravel.core.File{
    path    = dir .. "/port",
    content = `{port}\n`,
  }
end

site("blog", 8081)
site("docs", 8082)
```

If you only want the same `owner` or `mode` in many declarations, there is a shorter way:
[`with`](resources.md#defaults).

## Undefined variables and `nil`

These stop the run, so that typos do not pass silently:

- reading a variable that was never defined (`ensure = present` without quotes);
- an unknown parameter (`contnet = "..."`);
- putting `nil` or a table in a [backtick string](#string-interpolation);
- reading a property a resource does not have (`file.chagned`);
- a `mode` that is not a string: write `"0644"`, not `0644`.

## Parts of Lua that are not available

There is no `io` library and no `os.execute`. `require` loads other files of your own
[project](projects.md), not Lua libraries. Change the system through resources, so
that check mode and reports stay truthful. To read a file of the project, or to turn a table into JSON, YAML or
TOML, there are [functions in `caravel`](data.md#json-yaml-and-toml).

## More about Lua

- [Luau syntax](https://luau.org/syntax): what Luau adds to Lua, including interpolation.
- [Lua 5.1 reference manual](https://www.lua.org/manual/5.1/): the version of Lua that
  Luau is based on.
- [Programming in Lua](https://www.lua.org/pil/contents.html): a gentler, book-length
  introduction. The free first edition covers an older Lua, but the basics hold.
