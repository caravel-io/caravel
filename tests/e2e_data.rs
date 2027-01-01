//! Loading data with plain Lua: require, facts, merging, and project layout.

mod common;
use common::Project;

#[test]
fn custom_facts_choose_the_data_a_host_gets() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
local common = require("data/common")
local role = assert(facts.role, "role is not set")
local data = require("data/roles/" .. role)
caravel.core.File{ path = "OUT/motd", content = `{common.greeting} {data.name} on port {data.port}` }
"#,
        ),
        ("data/common.cvl", r#"return { greeting = "ahoy" }"#),
        (
            "data/roles/web.cvl",
            r#"return { name = "web", port = 80 }"#,
        ),
        (
            "data/roles/db.cvl",
            r#"return { name = "db", port = 5432 }"#,
        ),
    ]);
    p.apply().fails_with("role is not set");

    p.fact("role.yaml", "role: web\n");
    p.apply().ok();
    assert_eq!(p.out("motd"), "ahoy web on port 80");

    p.fact("role.yaml", "role: db\n");
    assert_eq!(p.apply().ok().counts(), (0, 1, 0, 0, 0));
    assert_eq!(p.out("motd"), "ahoy db on port 5432");

    p.fact("role.yaml", "role: mail\n");
    p.apply().fails_with("require(\"data/roles/mail\")");
}

#[test]
fn layers_merge_in_lua() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "lib/merge.cvl",
            r#"
return function(base, override)
  local out = table.clone(base)
  for key, value in pairs(override) do out[key] = value end
  return out
end
"#,
        ),
        (
            "data/common.cvl",
            r#"print("loading common"); return { port = 80, owner = "ops", tags = { "a", "b" } }"#,
        ),
        (
            "init.cvl",
            r#"
local merge = require("lib/merge")
local settings = merge(require("data/common"), { port = 8080 })
assert(require("data/common").port == 80, "the original is untouched")
caravel.core.File{ path = "OUT/s", content = `{settings.port} {settings.owner} {#settings.tags}` }
"#,
        ),
    ]);
    let run = p.apply();
    run.ok();
    assert_eq!(p.out("s"), "8080 ops 2");
    // A file in `data/` runs for each `require`.
    assert_eq!(run.output.matches("loading common").count(), 2);
}

#[test]
fn a_folder_module_and_sources_resolve_from_the_base() {
    let p = Project::new(&[
        ("Caravel.toml", "manifest = \"site/main.cvl\"\n"),
        ("site/main.cvl", r#"require("roles/web")"#),
        (
            "roles/web/init.cvl",
            r#"
caravel.core.File{ path = "OUT/copied", source = "files/motd" }
caravel.core.File{ path = "OUT/built", template = "templates/motd.tmpl", vars = { who = "web" } }
"#,
        ),
        ("files/motd", "from the base\n"),
        ("templates/motd.tmpl", "hello <%= who %>\n"),
    ]);
    let run = p.apply();
    run.ok();
    assert_eq!(p.out("copied"), "from the base\n");
    assert_eq!(p.out("built"), "hello web\n");
    assert_eq!(run.report["resources"][0]["file"], "roles/web/init.cvl");
}

#[test]
fn a_single_manifest_uses_its_own_folder_as_base() {
    let p = Project::new(&[
        (
            "one/site.cvl",
            r#"local d = require("values"); caravel.core.File{ path = "OUT/v", content = d.v }"#,
        ),
        ("one/values.cvl", r#"return { v = "beside it" }"#),
    ]);
    p.run(&["apply", "one/site.cvl"]).ok();
    assert_eq!(p.out("v"), "beside it");
}

/// A manifest for each role, made of profiles, and no init.cvl.
#[test]
fn a_manifest_further_down_uses_the_paths_of_its_project() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "manifests/role/web.cvl",
            "require(\"manifests/profile/motd\")",
        ),
        (
            "manifests/profile/motd.cvl",
            r#"
local data = require("data/web")
caravel.core.File{ path = "OUT/motd", source = "files/motd" }
caravel.core.File{ path = "OUT/port", content = data.port }
"#,
        ),
        ("data/web.cvl", "return { port = \"80\" }"),
        ("files/motd", "hello\n"),
    ]);
    let run = p.run(&["apply", "manifests/role/web.cvl"]);
    run.ok();
    assert_eq!(
        (p.out("motd"), p.out("port")),
        ("hello\n".into(), "80".into())
    );
    assert_eq!(
        run.report["resources"][0]["file"],
        "manifests/profile/motd.cvl"
    );
    p.run(&["apply", "."])
        .fails_with("there is no init.cvl in .; name a manifest");
    p.run(&["apply", "manifests/role"])
        .fails_with("no init.cvl in manifests/role");

    // Every file is run, and those that are named alone.
    p.write("manifests/role/db.cvl", "caravel.core.File{ pth = 1 }");
    let run = p.run(&["lint"]);
    run.fails_with("manifests/role/db.cvl:1: ")
        .says("unknown field `pth`");
    let run = p.run(&["lint", "manifests/role/web.cvl"]);
    run.ok()
        .says("no mistakes found in manifests/role/web.cvl\n");
    p.run(&[
        "validate",
        "manifests/role/web.cvl",
        "manifests/role/db.cvl",
    ])
    .fails_with("pth");
    // Only what is wrong is printed, not what was queued.
    p.write(
        "manifests/role/db.cvl",
        "caravel.core.File{ path = \"OUT/x\", on_change = function() end }\nno()",
    );
    let run = p.run(&["lint", "manifests/role/db.cvl"]);
    assert_eq!(
        run.fails_with("db.cvl:2: undefined variable 'no'")
            .output
            .lines()
            .count(),
        1,
        "{}",
        run.output
    );
    p.remove("manifests/role/db.cvl");
    // The rest of the project is checked along with one.
    p.write("other.cvl", "local = 1");
    p.run(&["lint", "manifests/role/web.cvl"])
        .fails_with("other.cvl:1");

    p.remove("other.cvl");

    // From any folder, all of the project is checked.
    p.write("init.cvl", "caravel.core.File{ pth = 1 }");
    p.run(&["lint", "data"]).fails_with("pth");
    p.remove("init.cvl");

    // The host's role decides, and naming the roles does without one.
    let init = "require(\"manifests/role/\" .. (facts.role or error(\"no role\")))";
    p.write("init.cvl", init);
    p.run(&["lint"]).ok();
    p.run(&["lint", "manifests/role/web.cvl"]).ok();
    p.remove("init.cvl");

    // A folder with its own init.cvl can be applied from there too.
    p.write("hosts/web1/init.cvl", "require(\"manifests/role/web\")");
    p.run(&["apply", "hosts/web1"]).ok();
}

#[test]
fn caravel_toml_mistakes_stop_the_run_before_it_starts() {
    let p = Project::new(&[("init.cvl", r#"caravel.core.File{ path = "OUT/never" }"#)]);
    for (config, message) in [
        ("caravel = \">=99\"\n", "needs caravel >=99"),
        ("entrypont = \"init.cvl\"\n", "unknown field `entrypont`"),
        ("manifest = \"nope.cvl\"\n", "nope.cvl"),
        ("[secrets]\n", "unknown field `secrets`"),
    ] {
        p.write("Caravel.toml", config);
        p.apply().fails_with(message);
        assert!(!p.out_exists("never"));
    }
}

#[test]
fn facts_command_agrees_with_the_manifest() {
    let p = Project::new(&[(
        "init.cvl",
        r#"caravel.core.File{ path = "OUT/os", content = `{facts.os.id}:{facts.team.name}` }"#,
    )]);
    p.fact("team.json", r#"{ "team": { "name": "deck" } }"#);
    p.apply().ok();
    let id = p.run(&["facts", "os.id"]);
    id.ok();
    let id = id.output.lines().last().unwrap().to_string();
    assert_eq!(p.out("os"), format!("{id}:deck"));
    let name = p.run(&["facts", "team.name"]);
    assert_eq!(name.ok().output.lines().last().unwrap(), "deck");
}

/// Code for a server, checked on another machine with that server's facts.
#[test]
fn validating_with_the_facts_of_another_host() {
    let p = Project::new(&[
        ("data/far-away.cvl", "return { port = 80 }"),
        (
            "init.cvl",
            r#"
local data = require("data/" .. facts.network.hostname)
if facts.os.id == "plan9" and facts.pp_role == "web" then
  caravel.core.File{ path = "/etc/port", contnt = data.port }
end
"#,
        ),
    ]);
    // That there is no data for this machine is no mistake.
    p.run(&["lint", "."]).ok();
    let with = |facts: &str| {
        p.write("facts.json", facts);
        p.run(&["validate", ".", "--facts", "facts.json"])
    };
    let web =
        r#"{ "network": { "hostname": "far-away" }, "os": { "id": "plan9" }, "pp_role": "web" }"#;
    // Reaches the branch for that host, and finds the mistake in it.
    with(web).fails_with("contnt");
    with(&web.replace("\"web\"", "\"db\"")).ok();
    // A fact that was removed from the file is not quietly empty.
    with(r#"{ "network": { "hostname": "far-away" }, "os": {} }"#)
        .fails_with("facts.os has no 'id'");
    with("os: debian").fails_with("caravel facts --output json");

    // What `caravel facts` prints is accepted as it is.
    let real = p.run(&["facts", "--output", "json"]);
    let start = real.ok().output.find('{').unwrap();
    let end = real.output.rfind("\n}").unwrap() + 2;
    p.write(
        "init.cvl",
        "assert(facts.network.hostname and facts.os.id ~= \"\")",
    );
    with(&real.output[start..end]).ok();
}

#[test]
fn a_facts_file_may_have_facts_without_a_value() {
    let p = Project::new(&[(
        "init.cvl",
        "assert(facts.network.hostname == nil and facts.mounts['/nope'] == nil)
assert(facts.network.interfaces.nope == nil and facts.network.interfaces.eth0.mac == nil)",
    )]);
    p.write(
        "facts.json",
        r#"{ "network": { "hostname": null, "interfaces": { "eth0": { "mac": null } } },
             "mounts": {}, "os": { "id": "x", "family": null } }"#,
    );
    p.run(&["validate", ".", "--facts", "facts.json"]).ok();
}

/// Everywhere that code runs, with the line that the text is on.
#[test]
fn a_missing_value_in_text_is_an_error() {
    let file = "caravel.core.File{\n  path = \"OUT/f\",\n  content = `port = {host.port}\\ntimeout = {host.timeout}\\n`,\n}";
    let init = format!("local host = require(\"data/host\")\n{file}");
    let p = Project::new(&[
        ("Caravel.toml", "[dependencies]\nm = { path = \"m\" }\n"),
        ("init.cvl", &init),
        ("data/host.cvl", "return { port = 80 }"),
        (
            "m/A.cvl",
            "export type Params = { name: string, port: number? }\n\nreturn function(p: Params)\n  caravel.core.File{ path = `OUT/{p.name}`, content = `{p.port}:x` }\nend",
        ),
    ]);
    let missing = "init.cvl:4: a value in this text is nil: `timeout = {nil}`";
    p.run(&["lint"]).fails_with(missing);
    p.check().fails_with(missing);
    p.apply().fails_with(missing);
    assert!(!p.out_exists("f"));

    let gives = |code: &str, message: &str| {
        p.write("init.cvl", code);
        p.run(&["lint"]).fails_with(message);
        p.apply().fails_with(message);
    };
    gives(
        "caravel.m.A{ name = \"x\" }",
        "m/A.cvl:4: a value in this text is nil: `{nil}:x`",
    );
    p.write(
        "data/host.cvl",
        "local base\nreturn { url = `https://{base}/` }",
    );
    gives(
        "require(\"data/host\")",
        "data/host.cvl:2: a value in this text is nil: `https://{nil}/`",
    );
    p.write("t.tmpl", "one\n<%= `x{y.z}` %>\n");
    gives(
        "caravel.core.File{ path = \"OUT/f\", template = \"t.tmpl\", vars = { y = {} } }",
        "t.tmpl:2: a value in this text is nil: `x{nil}`",
    );
    // A table would show its address, which differs on every run.
    gives("print(`a {1} b{ {} }`)", "is a table: `... b{table}`");
    gives(
        "print(`{print}`)",
        "a value in this text is a function: `{function}`",
    );
    // Its own mistakes still name the line.
    gives(
        "print(string.format(\"%d\", \"x\"))",
        "init.cvl:1: invalid argument #2",
    );

    p.write(
        "init.cvl",
        "local odd = \"%* 100%\"\nprint(`{false} {odd} 5% {1.5} {tostring(nil)}`)\nprint(string.format(\"%5.1f%% %s\", 2, odd))",
    );
    p.apply()
        .ok()
        .says("false %* 100% 5% 1.5 nil\n  2.0% %* 100%\n");
}

/// A check goes on past what only a real run knows, and says so.
#[test]
fn a_value_that_a_check_cannot_know_is_no_mistake() {
    let code = |more: &str| {
        format!(
            "local a = caravel.core.File{{ path = \"OUT/a\", content = \"x\" }}\n{more}\n\
             caravel.core.File{{ path = \"OUT/z\", content = \"z\" }}"
        )
    };
    let p = Project::new(&[]);
    for more in [
        "caravel.core.File{ path = \"OUT/b\", content = 'mode ' .. a.mode }",
        "caravel.core.File{ path = \"OUT/b\", content = `mode {a.mode}` }",
        // It is no valid mode, which must not count.
        "caravel.core.File{ path = \"OUT/b\", content = 'mode 0644', mode = a.mode }",
        // Neither the command nor what guards it may run.
        "caravel.core.Exec{ command = \"printf 'mode %s' \" .. a.mode .. \" >OUT/b\", unless = \"touch OUT/guard; false\" }",
    ] {
        p.write("init.cvl", &code(more));
        let check = p.run(&["apply", "init.cvl", "--check"]);
        assert_eq!(check.ok().counts().2, 3, "{}", check.output);
        assert!(
            check.output.contains("(depends on an earlier change)"),
            "{}",
            check.output
        );
        assert!(!p.root("out/guard").exists() && !p.root("out/b").exists());
        p.run(&["apply", "init.cvl"]).ok();
        assert_eq!(p.out("b"), "mode 0644");
        for file in ["a", "b", "z", "guard"] {
            let _ = std::fs::remove_file(p.root("out").join(file));
        }
    }
    // A number stays nil, as one that was made up would look like a real one. So this fails, and says that it need not be a mistake.
    p.write("init.cvl", &code("print(1 + a.size)"));
    let check = p.run(&["apply", "init.cvl", "--check"]);
    if !check.output.contains("has no 'size'") {
        check.fails_with("a value that a check cannot know yet");
    }
    // What is there already is known.
    p.write("init.cvl", &code("print('it is ' .. a.mode)"));
    p.run(&["apply", "init.cvl"]).ok();
    p.run(&["apply", "init.cvl", "--check"])
        .ok()
        .says("it is 0644");
}

/// Something else may make a file elsewhere on the machine, but not one in the project.
#[test]
fn what_is_taken_from_the_project_must_be_there() {
    let p = Project::new(&[
        ("Caravel.toml", "[dependencies]\nm = { path = \"m\" }\n"),
        ("init.cvl", ""),
        (
            "m/Page.cvl",
            "--- ```lua\n--- caravel.m.Page{ page = \"files/yours\" }\n--- ```\nexport type Params = { page: Path? }\n\nreturn function(p: Params)\n  caravel.core.File{ path = \"OUT/page\", source = p.page }\nend",
        ),
    ]);
    p.run(&["module", "build", "m"]).ok();
    // The example is for the projects of others, which have the file.
    p.run(&["lint"]).ok();

    // In check mode, the first could supply what the second needs.
    let change = "caravel.core.File{ path = \"OUT/a\" }\n";
    for code in [
        "caravel.core.File{ path = \"OUT/b\", source = \"files/x\" }",
        "caravel.core.File{ path = \"OUT/b\", source = \"files/x\", ensure = \"directory\" }",
        "caravel.core.Archive{ path = \"/opt/b\", source = \"files/x\" }",
        "caravel.core.PackageRepo{ name = \"b\", url = \"https://example.org\", key = \"files/x\", suites = { \"x\" }, components = { \"y\" } }",
        "caravel.m.Page{ page = \"files/x\" }",
    ] {
        p.write("init.cvl", &format!("{change}{code}"));
        p.run(&["lint"])
            .fails_with(" at init.cvl:2: ")
            .says("there is no files/x in ");
        p.check().fails_with("there is no files/x in ");
    }
    p.write("files/x", "the page");
    p.run(&["lint"]).ok();
    p.apply().ok();
    assert_eq!(p.out("page"), "the page");

    p.write(
        "init.cvl",
        "caravel.core.Exec{ command = \"echo built > OUT/built\", creates = \"OUT/built\" }\ncaravel.core.File{ path = \"OUT/c\", source = \"OUT/built\" }\ncaravel.m.Page{ page = \"OUT/built\" }",
    );
    p.run(&["lint"]).ok();
    p.check().ok();
    p.apply().ok();
    assert_eq!(p.out("c"), "built\n");
}

#[test]
fn a_file_in_data_only_holds_values() {
    let file = r#"caravel.core.File{ path = "OUT/x", content = "x" }"#;
    let p = Project::new(&[
        (
            "Caravel.toml",
            "[dependencies]\nmotd = { path = \"modules/motd\" }",
        ),
        ("init.cvl", r#"require("data/web")"#),
        ("data/web.cvl", file),
        (
            "modules/motd/Banner.cvl",
            "export type Params = { name: string }\nreturn function(p: Params) require(\"data/x\") end",
        ),
        ("modules/motd/data/x.cvl", file),
    ]);
    let refused = "files in data/ only hold values";
    p.apply().fails_with(refused);
    p.run(&["lint", "."]).fails_with(refused);
    // The resource of a module, and a function that code elsewhere calls.
    p.write("data/web.cvl", r#"caravel.motd.Banner{ name = "x" }"#);
    p.apply().fails_with(refused);
    p.write("data/web.cvl", &format!("return function() {file} end"));
    p.write("init.cvl", r#"require("data/web")()"#);
    p.apply().fails_with(refused);
    // The data of a module.
    p.write("init.cvl", r#"caravel.motd.Banner{ name = "x" }"#);
    p.apply().fails_with(refused);
    assert!(!p.root("out/x").exists());
    p.write("modules/motd/data/x.cvl", "return {}");
    p.apply().ok();
}

#[test]
fn each_require_of_a_data_file_is_a_new_table() {
    let p = Project::new(&[
        (
            "Caravel.toml",
            "[dependencies]\nmotd = { path = \"modules/motd\" }",
        ),
        (
            "init.cvl",
            r#"local a = require("data/web")
            a.port, a.inner.port, a.common.port = 2, 2, 2
            local b, c = require("data/web"), require("data/common")
            print("data", b.port, b.inner.port, b.common.port, c.port)
            require("lib/state").n = 2
            print("lib", require("lib/state").n)
            caravel.motd.Banner{ name = "x" }
            caravel.motd.Banner{ name = "y" }"#,
        ),
        (
            "data/web.cvl",
            r#"return { port = 1, inner = { port = 1 }, common = require("data/common") }"#,
        ),
        ("data/common.cvl", "return { port = 1 }"),
        // Anything else runs once.
        ("lib/state.cvl", "print(\"state runs\") return { n = 1 }"),
        (
            "modules/motd/Banner.cvl",
            r#"export type Params = { name: string }
            return function(p: Params)
              local d = require("data/x")
              d.n += 1
              print("module", d.n)
            end"#,
        ),
        ("modules/motd/data/x.cvl", "return { n = 1 }"),
    ]);
    let run = p.apply();
    run.ok().says("data\t1\t1\t1\t1").says("lib\t2");
    assert_eq!(run.output.matches("state runs").count(), 1);
    assert_eq!(run.output.matches("module\t2").count(), 2, "{}", run.output);
    p.write("data/common.cvl", "return require(\"data/web\")");
    p.apply().fails_with("circular");
}

#[test]
fn a_loop_over_data_in_a_template_is_in_order() {
    let keys = ["z", "a", "m", "b", "q", "k", "x", "c"];
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "t.tmpl",
            "<% for k in d do %><%= k %><% end %> <% for k in d.deep do %><%= k %><% end %>",
        ),
        (
            "init.cvl",
            r#"caravel.core.File{ path = "OUT/x", template = "t.tmpl", vars = { d = require("data/web") } }"#,
        ),
    ]);
    let entries = keys.map(|key| format!("{key} = 1")).join(", ");
    p.write(
        "data/web.cvl",
        &format!("return {{ {entries}, deep = {{ {entries} }} }}"),
    );
    p.apply().ok();
    assert_eq!(p.out("x"), "abcdeepkmqxz abckmqxz");
}
