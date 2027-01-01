//! `caravel.json`, `caravel.merge` and the other functions for data.

mod common;

use common::Project;
use sha2::Digest as _;

/// Run a manifest that is only code.
fn run(code: &str) -> common::Run {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        ("init.cvl", code),
        (
            "data/users.yaml",
            "blackbeard:\n  shell: /bin/zsh\n  groups: [wheel, dev]\n",
        ),
    ]);
    p.apply()
}

fn holds(code: &str) {
    run(code).ok();
}

#[test]
fn data_goes_in_and_out() {
    holds(
        r#"
local users = caravel.yaml.decode(caravel.read("data/users.yaml"))
assert(users.blackbeard.shell == "/bin/zsh" and #users.blackbeard.groups == 2)

local text = caravel.json.encode({ port = 80, half = 0.5, hosts = { "b", "a" }, on = true })
assert(text == '{\n  "half": 0.5,\n  "hosts": [\n    "b",\n    "a"\n  ],\n  "on": true,\n  "port": 80\n}\n', text)
-- An empty list stays one, also in a copy.
local empty = caravel.json.decode('{"a": [], "b": {}, "c": null}')
assert(empty.c == nil)
assert(caravel.json.encode(caravel.merge(empty)) == '{\n  "a": [],\n  "b": {}\n}\n')

local toml = caravel.toml.decode('day = 2026-12-27\n[a]\nb = 1\n')
assert(toml.day == "2026-12-27" and toml.a.b == 1)
assert(caravel.toml.encode({ z = 1, a = { b = "x" } }) == 'z = 1\n\n[a]\nb = "x"\n')

assert(caravel.base64.encode("hello") == "aGVsbG8=")
assert(caravel.base64.decode("aGVs\nbG8=\n") == "hello")
assert(caravel.sha256("") == "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855")
"#,
    );
}

#[test]
fn merging_leaves_the_originals_alone() {
    holds(
        r#"
local common = { ntp = "pool", ssh = { port = 22, users = { "blackbeard", "calico" } } }
local host = { ssh = { port = 2222, users = { "kim" } }, extra = { x = 1 } }
local all = caravel.merge(common, host)
assert(all.ntp == "pool" and all.ssh.port == 2222)
assert(#all.ssh.users == 1 and all.ssh.users[1] == "kim")
all.extra.x = 2
all.ssh.users[1] = "eve"
assert(common.ssh.port == 22 and host.extra.x == 1 and host.ssh.users[1] == "kim")
-- A host that has nothing of its own.
assert(caravel.merge(nil, common, host.none).ntp == "pool")
"#,
    );
}

#[test]
fn mistakes_name_the_line_and_the_place() {
    for (code, message) in [
        (
            "caravel.json.encode({ a = { print } })",
            "init.cvl:1: caravel.json.encode: `a[1]` is a function",
        ),
        (
            "caravel.json.encode({ 1, x = 2 })",
            "the value is a list, but has names or gaps too",
        ),
        (
            "local t = {}; t.t = t; caravel.yaml.encode(t)",
            "a table holds itself",
        ),
        (
            "local t = {}; t.t = t; caravel.merge(t)",
            "a table holds itself",
        ),
        (
            "caravel.toml.encode({ 1 })",
            "TOML needs a table with names",
        ),
        ("caravel.json.decode('{')", "this is not valid JSON: "),
        ("caravel.json.decode('[1, null]')", "a list with null"),
        ("caravel.base64.decode('?')", "not valid base64"),
        (
            "caravel.merge({}, 3)",
            "takes tables, but number 2 is a number",
        ),
        (
            "caravel.read('data/none.yaml')",
            "init.cvl:1: caravel.read(\"data/none.yaml\"): ",
        ),
        (
            "caravel.read('/etc/passwd')",
            "for what is on the machine, use a fact",
        ),
        ("caravel.read('../x')", "must be a path below"),
    ] {
        run(code).fails_with(message);
    }
}

#[test]
fn what_is_made_from_a_secret_is_one() {
    let p = Project::new(&[]);
    p.secrets(&["web1"], "");
    let plain = "pa\\\"ss";
    p.edit(
        "data/web1.cvl",
        &format!("return {{ db = caravel.encrypt(\"{plain}word\") }}"),
    )
    .ok();
    for made in [
        "caravel.json.encode({ user = \"blackbeard\", password = db })",
        "caravel.yaml.encode({ password = db })",
        "caravel.toml.encode({ password = db })",
        "\"x = \" .. caravel.base64.encode(\"blackbeard:\" .. db)",
        "caravel.sha256(db)",
        "caravel.json.decode(caravel.json.encode({ a = db })).a",
    ] {
        p.write(
            "init.cvl",
            &format!("local db = require(\"data/web1\").unseal().db\nlocal made = {made}\nprint(\"it is \" .. made)\ncaravel.core.File{{ path = \"OUT/f\", content = made .. \"\\n\" }}"),
        );
        let _ = std::fs::remove_file(p.root("out/f"));
        let run = p.run_as("web1", &["apply", ".", "--diff"]);
        run.ok().says("it is ").says("(secret)");
        assert!(!run.output.contains("word"), "{made}: {}", run.output);
        run.says("holds a secret, but every user can read it (mode 0644)");
        // Neither what was made nor its hash, from which a short secret can be guessed.
        let made_of_it = p.out("f");
        let hash = hex::encode(sha2::Sha256::digest(&made_of_it));
        let report = run.report.to_string();
        assert!(report.contains("(sensitive)"), "{made}: {report}");
        for hidden in [made_of_it.trim(), &hash, "word"] {
            assert!(
                !report.contains(hidden) && !run.output.contains(hidden),
                "{made}: {report}"
            );
        }
    }
}

#[test]
fn a_number_in_a_secret_document_is_a_secret() {
    let p = Project::new(&[]);
    p.secrets(&["web1"], "");
    let code = "return { account = caravel.encrypt('{\"pin\": 987654}') }";
    p.edit("data/web1.cvl", code).ok();
    p.write(
        "init.cvl",
        "local account = caravel.json.decode(require(\"data/web1\").unseal().account)\n\
         print(\"it is \" .. account.pin)\n\
         caravel.core.File{ path = \"OUT/f\", content = `pin={account.pin}\\n` }",
    );
    let run = p.run_as("web1", &["apply", ".", "--diff"]);
    run.ok().says("it is (secret)");
    assert!(!run.output.contains("987654"), "{}", run.output);
    let report = run.report.to_string();
    assert!(
        report.contains("(sensitive)") && !report.contains("987654"),
        "{report}"
    );
    assert!(!report.contains(&hex::encode(sha2::Sha256::digest(p.out("f")))));
}

#[test]
fn a_resource_cannot_be_changed_by_assigning_to_it() {
    let p = Project::new(&[]);
    for change in ["f.path = \"x\"", "f.new = 1", "f.changed = true"] {
        p.write(
            "init.cvl",
            &format!(
                "local f = caravel.core.File{{ path = \"OUT/f\", content = \"x\" }}\n{change}"
            ),
        );
        p.run(&["apply", "."])
            .fails_with("init.cvl:2: this cannot be changed by assigning to it");
    }
    // Its own actions still can.
    p.write(
        "init.cvl",
        "local e = caravel.core.Exec{ command = \"echo again\", on_demand = true }\ne.run()\nprint(e.stdout, e.changed)",
    );
    p.run(&["apply", "."]).ok().says("again");
}
