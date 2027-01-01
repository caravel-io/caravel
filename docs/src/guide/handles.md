# Handles

Every declaration gives something back: a **handle**. With it, the rest of your code can find out how the resource is now and whether this run changed it, and can act on it, such
as to restart a service.

```lua
local notes = caravel.core.File{
  path = "/tmp/notes",
}
print(notes.owner, notes.mode, notes.changed)
```

## What a handle has

- **Properties** describe the resource as it is, such as the `owner` of a file or the `version` of a package. The [reference](../reference/file.md) lists those of each resource, under
  Returns.
- **`changed`** is `true` if this run changed the resource. Every resource has it, also those of [modules](modules.md).
- **Methods** do something, such as `restart()` of a [`Service`](../reference/service.md) and `run()` of an [`Exec`](../reference/exec.md). [Reacting to changes](reacting.md)
  explains when to use them.

`changed` is useful for an `if`:

```lua
local nginx = caravel.core.Package{
  name = "nginx",
}
if nginx.changed then
  print("installed " .. tostring(nginx.version))
end
```

A misspelled property is an error, such as `File has no 'chagned'`. A handle cannot be changed by assigning to it either: to change a resource, you declare it with the new value.

Where a parameter needs a text, pass a property and not the handle itself, as in `source = notes.path`.

## Properties are read when you ask for them

A property is always right, also after something else changed it:

```lua
local notes = caravel.core.File{
  path    = "/tmp/notes",
  content = "one\n",
}
print(notes.content) -- one line: one

caravel.core.FileLine{
  path = "/tmp/notes",
  line = "two",
}
print(notes.content) -- two lines: one and two
```

Caravel looks at the system each time. If you need a value several times and it cannot change in between, put it in a variable of your own. Only what an
`Exec` printed is kept, as a command cannot be asked again.

## Handles with `--check`

With `--check`, nothing is changed, so what a resource would change is not known: a text is `(unknown)`, a list is empty, and anything else is `nil`. That includes what could
change along with it, such as the size of a file with its content, and what an earlier resource would change, such as a file in an `Archive`.

## Properties that can be `nil`

The reference says of a property when it is `nil`. In your editor, its type then ends in `?`, as in `version: string?`. One without a
`?` always has a value in a run, so it needs no default. What it is in `caravel lint`, which does not look at the system, is
explained in [Unknown values in `lint` and `validate`](linting.md#unknown-values-in-lint-and-validate).

`content` of a `File` is `nil`, with a warning, if the file is larger than 16 MiB or is not text.

## Read something without managing it

Sometimes you only want to know how something is, without having Caravel look after it. `get` returns the properties of what is already there, and
changes nothing:

```lua
local hosts = caravel.core.File.get{
  path = "/etc/hosts",
}
print(hosts.owner, hosts.modified)

local blackbeard = caravel.core.User.get{
  name = "blackbeard",
}
print(blackbeard.home, blackbeard.shell)
```

It takes only what is needed to find the thing, such as `path` or `name`. If it does not exist, the run stops:

```text
failed: init.cvl:1: File.get: /opt/app/version does not exist
```

With `--check`, that is no error, as an earlier resource may be what makes it. The properties are then not known.

What it returns has no `changed` and no methods such as `restart`, and it is not in the report. The resources that have it say so in the
[reference](../reference/file.md). `Exec` and `FileLine` do not have it.
