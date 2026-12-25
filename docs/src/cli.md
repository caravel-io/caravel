# Command line

```text
caravel apply <path> [--check] [--diff] [--report FILE]
caravel project init [dir]           create Caravel.toml and init.cvl
caravel project validate <path>      check code without touching the system
caravel facts [name]                 show facts, such as os.id [--output json]
caravel editor types [--docs]        type definitions for editors
caravel ai skill                     instructions for AI assistants
```

`apply`, `facts` and `project validate` read custom facts from `/etc/caravel/facts.d`;
`--facts-dir` or `CARAVEL_FACTS_DIR` changes that. `caravel facts --help` explains how to
write them.

`project validate` checks that every `.cvl` file parses, then runs the entrypoint checking
each declaration's parameters. It follows only the branches this machine's facts lead to,
and resource properties are `nil`, so code that computes with them can fail here yet work
under `apply`.
