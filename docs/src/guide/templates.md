# Templates

A template is a text file with gaps that Caravel fills in, using Luau. Use one when a
configuration file needs values, loops or conditions. `File` renders it and puts the result in
place:

```lua,ignore
caravel.core.File{
  path     = "/etc/nginx/conf.d/sites.conf",
  template = "templates/sites.conf.tmpl",
  vars     = {
    sites = {
      {
        name = "blog.example.org",
        port = 8081,
      },
      {
        name = "docs.example.org",
      },
    },
    settings = {
      gzip = "on",
      keepalive_timeout = 65,
    },
  },
}
```

```text
<%# templates/sites.conf.tmpl %>
<% for key, value in pairs(settings) do %>
<%= key %> <%= value %>;
<% end %>
<% for _, site in ipairs(sites) do %>
server {
  listen <%= site.port or 80 %>;
  server_name <%= site.name %>;
}
<% end %>
```

`template`, `source` and `content` are alternatives: use one. Like `source`, a template path
starts at the project's base, or in a [module](modules.md#files-in-a-module) at the module's folder. The
`.tmpl` ending is a convention that `caravel lint` uses to find templates.

## Template tags

| Tag | Does |
|---|---|
| `<%= value %>` | inserts a value |
| `<% code %>` | runs Luau, such as `for` and `if` |
| `<%# note %>` | a comment, left out |
| `<%%` | a literal `<%` |

A `<% %>` or `<%# %>` tag alone on its line leaves no blank line behind. So the dashes of Jinja and ERB, as in `-%>`, are not
needed, and are an error.

## Variables in a template

The names in `vars` are used directly: with `vars = { port = 80 }`, write `<%= port %>`, not `<%= vars.port %>`.

A template also sees `facts` and the basics of Luau: `ipairs`, `pairs`, `next`, `select`, `string`,
`table`, `math`, `tostring`, `tonumber`, `type`, `print`, `error` and `assert`. It cannot read your manifest's
variables: pass what it needs, functions included. Neither a template nor a function it
calls can declare or reload resources.

`to_json(value)` writes a table as JSON with its keys in order, on one line. The
[functions in `caravel`](data.md#json-yaml-and-toml) are not there. If the whole file is JSON, YAML or TOML, you
need no template: use `content` with `caravel.json.encode` or one of the others. For a part of a file,
pass the text in `vars`.

## Errors in templates

A name that is not defined, or a `<%= %>` whose value is `nil`, stops the run and names
the template line, so you never get a half-filled file. A field that is missing from a
table reads as `nil`, which `or` can give a default: `<%= site.port or 80 %>`. Lua drops
`nil` entries from a table, so `vars = { port = nil }` passes no `port` at all.

## Converting from Jinja

| Jinja | Here |
|---|---|
| `{{ port }}` | `<%= port %>` |
| `{{ site.port \| default(80) }}` | `<%= site.port or 80 %>` |
| `{{ port \| default(80) }}` | `<%= port %>`, with the default in the manifest: `vars = { port = data.port or 80 }` |
| `{{ names \| join(", ") }}` | `<%= table.concat(names, ", ") %>` |
| `{{ settings \| to_json }}` | `<%= to_json(settings) %>` |
| `{% if tls %}`, `{% else %}`, `{% endif %}` | `<% if tls then %>`, `<% else %>`, `<% end %>` |
| `{% for site in sites %}`, `{% endfor %}` | `<% for _, site in ipairs(sites) do %>`, `<% end %>` |
| `{# note #}` | `<%# note %>` |
| `{%-`, `-%}` | not needed |

In Luau, only `nil` and `false` count as false, so an empty text or list counts as true: write `if #sites > 0 then`.

Search the result for `{{` and `{%`. What is left over is ordinary text to Caravel, and is copied into the file without an error.

## Order of loops

`pairs`, and any loop over `vars`, visits table keys in order, so a file's contents depend only
on your values and not on how you built the table. A rendered file changes, and counts as
changed, only when its text does. Lists keep their order.

## Secrets in templates

Pass decrypted values in `vars` like any other. The file is then treated as `sensitive`:
no diff is shown. Set `mode` too, such as `"0600"`, as every user can read a new file otherwise.

## Check templates

`--check --diff` shows what a template would change. Add `validate` to have the program
that reads the file approve it first. `caravel lint` checks the syntax of
every `.tmpl` file.
