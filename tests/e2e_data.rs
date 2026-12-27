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
fn layers_merge_in_lua_and_each_file_runs_once() {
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
    assert_eq!(run.output.matches("loading common").count(), 1);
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

    // Naming it checks more than its syntax.
    p.write("manifests/role/db.cvl", "caravel.core.File{ pth = 1 }");
    let run = p.run(&["validate"]);
    assert!(
        run.ok().output.contains("no manifest was run"),
        "{}",
        run.output
    );
    let run = p.run(&["validate", "manifests/role/web.cvl"]);
    assert_eq!(run.ok().output, "manifests/role/web.cvl is valid\n");
    p.run(&[
        "validate",
        "manifests/role/web.cvl",
        "manifests/role/db.cvl",
    ])
    .fails_with("pth");
    // Only what is wrong is printed, not what was queued.
    p.write(
        "manifests/role/db.cvl",
        "caravel.core.File{ path = \"OUT/x\", on_change = function() end }\nerror(\"no\")",
    );
    let run = p.run(&["validate", "manifests/role/db.cvl"]);
    assert_eq!(
        run.fails_with("db.cvl:2: no").output.lines().count(),
        1,
        "{}",
        run.output
    );
    p.remove("manifests/role/db.cvl");
    // The rest of the project is checked along with one.
    p.write("other.cvl", "local = 1");
    p.run(&["validate", "manifests/role/web.cvl"])
        .fails_with("other.cvl:1");

    p.remove("other.cvl");

    // From any folder, all of the project is checked.
    p.write("init.cvl", "caravel.core.File{ pth = 1 }");
    p.run(&["validate", "data"]).fails_with("pth");
    p.remove("init.cvl");

    // The host's role decides, and naming the roles does without one.
    let init = "require(\"manifests/role/\" .. (facts.role or error(\"no role\")))";
    p.write("init.cvl", init);
    p.run(&["validate"]).fails_with("init.cvl:1: no role");
    p.run(&["validate", "manifests/role/web.cvl"]).ok();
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
        ("[secrets]\nadmin = {}\n", "unknown field `admin`"),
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
    p.run(&["validate", "."]).fails_with("data/");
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
