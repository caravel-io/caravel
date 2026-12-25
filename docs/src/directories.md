# Caravel directories

A Caravel directory holds code split over several files:

```text
my-config/
  Caravel.toml        optional if init.cvl exists
  init.cvl            default entrypoint
  roles/web.cvl       require("roles/web")
  roles/db/init.cvl   require("roles/db")
  files/motd          source = "files/motd"
```

```sh
caravel apply ./my-config --check
```

The directory is the **base**. It needs a `Caravel.toml` or an `init.cvl`.

`Caravel.toml` accepts only these keys:

```toml
entrypoint = "init.cvl"  # manifest to run, below the base
caravel = ">=0.1"        # Caravel versions that can run this code
```

`require(name)` loads `name.cvl` or `name/init.cvl` from the base, wherever the calling
file is. It runs the file once and returns what the file returned, so a file can return a
table or function. Nothing outside the base can be required, and cycles are errors.

A relative `source` also resolves from the base, not from the file that uses it.

A single file, `caravel apply site.cvl`, uses the folder it is in as its base.
