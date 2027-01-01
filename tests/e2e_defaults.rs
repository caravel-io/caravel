//! Resources with defaults, made with `with`.

mod common;

use std::fs;

use common::Project;

fn project(manifest: &str) -> Project {
    Project::new(&[("Caravel.toml", ""), ("init.cvl", manifest)])
}

#[test]
fn a_declaration_wins_over_the_defaults() {
    let p = project(
        r#"
local Private = caravel.core.File.with{ mode = "0600", content = "default" }
Private{ path = "OUT/a" }
local b = Private{ path = "OUT/b", content = "own", mode = "0640" }
print(b.mode)

-- `with` adds to the defaults, and leaves the first ones as they are.
local Script = Private.with{ mode = "0700" }
Script{ path = "OUT/c" }
Private{ path = "OUT/d" }
caravel.core.File{ path = "OUT/plain" }
"#,
    );
    p.apply().ok().says("0640");
    assert_eq!((p.out("a").as_str(), p.out_mode("a")), ("default", 0o600));
    assert_eq!((p.out("b").as_str(), p.out_mode("b")), ("own", 0o640));
    assert_eq!((p.out("c").as_str(), p.out_mode("c")), ("default", 0o700));
    assert_eq!(p.out_mode("d"), 0o600);
    assert_eq!((p.out("plain").as_str(), p.out_mode("plain")), ("", 0o644));
    p.apply().ok().says("5 unchanged");
}

#[test]
fn tables_and_on_change_are_replaced() {
    let p = project(
        r#"
local function note(name)
  return function() caravel.core.Exec{ command = "echo " .. name .. " >> OUT/log" } end
end
local environment = { A = "1", B = "2" }
local Run = caravel.core.Exec.with{ environment = environment, on_change = note("default") }
environment.A = "changed later"
Run{ command = 'echo "$A$B" > OUT/one' }
Run{ command = 'echo "$A$B" > OUT/two', environment = { B = "3" }, on_change = note("own") }
"#,
    );
    p.apply().ok();
    // A table that is a default is still the manifest's own.
    assert_eq!(p.out("one"), "changed later2\n");
    assert_eq!(p.out("two"), "3\n");
    assert_eq!(p.out("log"), "default\nown\n");
}

#[test]
fn keep_is_replaced_and_not_added_to() {
    let p = project(
        r#"
local Clean = caravel.core.File.with{ ensure = "directory", purge = true, keep = { "a" } }
Clean{ path = "OUT/one" }
Clean{ path = "OUT/two", keep = { "b" } }
"#,
    );
    for name in ["one/a", "one/b", "two/a", "two/b"] {
        fs::create_dir_all(p.root("out").join(name)).unwrap();
    }
    p.apply().ok();
    let there = ["one/a", "one/b", "two/a", "two/b"].map(|name| p.out_exists(name));
    assert_eq!(there, [true, false, false, true]);
}

#[test]
fn mistakes_have_the_line_they_are_on() {
    for (code, message) in [
        // Where the defaults are, if that is where the mistake is.
        (
            "local F = File.with{ ownr = 'x' }",
            "init.cvl:2: File has no 'ownr'; it has path, ",
        ),
        (
            "local F = File.with{ mode = 644 }",
            "init.cvl:2: mode must be a string, not a number",
        ),
        (
            "local F = File.with{ purge = 'yes' }",
            "init.cvl:2: purge must be true or false",
        ),
        (
            "local F = File.with{ 'x' }",
            "init.cvl:2: File.with takes names and values",
        ),
        (
            "local F = File.with()",
            "init.cvl:2: write the defaults as in File.with{ ... }",
        ),
        ("local F = File:with{ mode = '0600' }", "with a dot"),
        ("local F = File.wiht{}", "init.cvl:2: File has no 'wiht'"),
        // The declaration otherwise.
        (
            "local F = File.with{ ensure = 'gone' }\nF{ path = 'OUT/x' }",
            " at init.cvl:3: ensure: unknown variant `gone`",
        ),
        (
            "local F = File.with{ content = 'x' }\nF{}",
            "File at init.cvl:3: missing field `path`",
        ),
        (
            "local F = File.with{ mode = '0600' }\nF('/x')",
            "init.cvl:3: it takes a table",
        ),
        // Nothing is the same as no parameters.
        (
            "local F = File.with{ mode = '0600' }\nF(nil)",
            "File at init.cvl:3: missing field `path`",
        ),
        (
            "File.mode = '0600'",
            "init.cvl:2: File cannot be changed; for a default, use `local File = File.with{ mode = ... }`",
        ),
    ] {
        let p = project(&format!("local File = caravel.core.File\n{code}"));
        p.apply().fails_with(message);
    }
}

#[test]
fn modules_have_them_too() {
    let p = Project::new(&[
        ("Caravel.toml", "[dependencies]\nmotd = { path = \"modules/motd\" }\n"),
        (
            "modules/motd/Banner.cvl",
            "export type Params = {
  --- Where.
  name: string,
  --- What to say.
  text: string,
  --- How loud.
  loud: boolean?,
}
return function(p: Params)
  caravel.core.File{ path = \"OUT/\" .. p.name, content = p.text .. (if p.loud then \"!\" else \"\") }
end",
        ),
        (
            "init.cvl",
            "local Loud = caravel.motd.Banner.with{ loud = true, text = \"ahoy\" }
Loud{ name = \"a\" }
Loud{ name = \"b\", loud = false }",
        ),
    ]);
    p.run(&["lint"]).ok();
    p.apply().ok();
    assert_eq!((p.out("a"), p.out("b")), ("ahoy!".into(), "ahoy".into()));
    p.write("init.cvl", "\ncaravel.motd.Banner.with{ txt = 1 }");
    p.apply()
        .fails_with("init.cvl:2: motd.Banner has no 'txt'; it has name, text, loud, on_change");
    p.write(
        "init.cvl",
        "\ncaravel.motd.Banner.with{ loud = true }{ name = 'a' }",
    );
    p.apply().fails_with("motd.Banner a at init.cvl:2: ");
}

#[test]
fn a_secret_among_the_defaults_is_hidden() {
    let p = Project::new(&[]);
    p.secrets(&["web1"], "\"data/s.cvl\" = [\"web1\"]");
    p.edit(
        "data/s.cvl",
        r#"return { pw = caravel.encrypt("hunter22") }"#,
    )
    .ok();
    p.write(
        "init.cvl",
        r#"
local F = caravel.core.File.with{ content = require("data/s").unseal().pw, mode = "0640" }
F{ path = "OUT/a" }
"#,
    );
    p.apply().ok();
    assert_eq!((p.out("a").as_str(), p.out_mode("a")), ("hunter22", 0o640));
    let run = p.run(&["apply", ".", "--output", "json"]);
    assert!(!run.ok().output.contains("hunter22"));
    p.write(
        "init.cvl",
        r#"caravel.core.File.with{ purge = require("data/s").unseal().pw }"#,
    );
    let run = p.apply();
    run.fails_with("purge must be true or false");
    assert!(!run.output.contains("hunter22"), "{}", run.output);
}
