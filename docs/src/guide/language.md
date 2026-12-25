# The manifest language

Manifests are Luau. You need very little of it to be productive; this is the part you
will use most. New to Lua? Start with [Tutorial 0](lua.md). The
[Luau site](https://luau.org) covers the rest.

## Values and variables

```lua
local port = 8080                -- a number
local name = "web"               -- a string
local debug = false              -- a boolean
local hosts = { "a", "b" }       -- a list
-- a table with named fields
local site = { name = "blog", port = 8081 }
```

Always write `local`. Lists count from 1. "Not equal" is `~=`, and `..` joins strings.

## Strings

```lua
local name, port = "blog", 8081
local plain = "server " .. name
local interpolated = `{name} listens on {port}`
local long = [[
several lines,
with no escapes
]]
```

Backtick strings cannot span lines. For a long template, use `[[ ]]` with
`string.format`:

```lua
local config = string.format([[
name = %s
port = %d
]], "blog", 8081)
```

## Loops and conditions

```lua
local users = { "ada", "grace" }

caravel.core.File{
  path = "/tmp/users",
  ensure = "directory",
}

for _, user in ipairs(users) do
  caravel.core.File{
    path = "/tmp/users/" .. user,
    content = user .. "\n",
  }
end
```

Use `ipairs` for lists: it keeps the order the same on every run, where `pairs` may not.

## Functions

Group resources you reuse:

```lua
local function site(name, port)
  local dir = "/tmp/site-" .. name
  caravel.core.File{
    path = dir,
    ensure = "directory",
  }
  caravel.core.File{
    path = dir .. "/port",
    content = `{port}\n`,
  }
end

site("blog", 8081)
site("docs", 8082)
```

## Caravel is strict

These stop the run, so that typos do not pass silently:

- reading a variable that was never defined (`ensure = present` without quotes);
- an unknown parameter (`contnet = "..."`);
- reading a property a resource does not have (`file.chagned`);
- a `mode` that is not a string: write `"0644"`, not `0644`.

## What is not available

There is no `io` library and no `os.execute`. Change the system through resources, so
that check mode and reports stay truthful.
