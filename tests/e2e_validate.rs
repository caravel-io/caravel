//! Checking a project before it reaches a host: `validate`, CI and the git hook.

mod common;
use std::fs;
use std::os::unix::fs::symlink;
use std::process::Command;

use common::{Project, Run};

const INIT: &str = "local host = require(\"data/\" .. facts.network.hostname)\nif facts.os.family == \"redhat\" then nonsense() end\n";

fn host(name: &str, family: &str) -> String {
    format!(
        "{{ \"network\": {{ \"hostname\": \"{name}\" }}, \"os\": {{ \"family\": \"{family}\" }} }}"
    )
}

/// A project that only works on `web1` and `db1`.
fn project() -> Project {
    Project::new(&[
        ("Caravel.toml", ""),
        ("init.cvl", INIT),
        ("data/web1.cvl", "return {}"),
        ("data/db1.cvl", "return {}"),
        ("facts/web1.json", &host("web1", "debian")),
        ("facts/db1.json", &host("db1", "debian")),
        ("facts/README.md", "not facts"),
    ])
}

/// Run a script as CI and git do, with this `caravel`.
fn sh(p: &Project, script: &str) -> Run {
    let program = std::path::Path::new(env!("CARGO_BIN_EXE_caravel"));
    let path = std::env::var("PATH").unwrap();
    let path = format!("{}:{path}", program.parent().unwrap().display());
    let mut sh = Command::new("sh");
    let sh = sh.args(["-ec", script]).current_dir(p.root("repo"));
    let sh = sh
        .env("PATH", path)
        .env("HOME", p.home("admin"))
        .env("GIT_CONFIG_SYSTEM", "/dev/null");
    p.finished(sh.output().unwrap())
}

#[test]
fn one_check_covers_several_hosts() {
    let p = project();
    let one = p.run(&["validate", "--facts", "facts/web1.json"]);
    assert_eq!(one.ok().output, "validating repo for web1\nweb1 is valid\n");
    let all = p.run(&["validate", "--facts", "facts"]);
    all.ok()
        .says("validating repo for 2 hosts\n2 hosts are valid in ");
    let all = p.run(&["validate", "--facts", "facts", "--verbose"]);
    all.ok()
        .says("for 2 hosts\ndb1: init.cvl\nweb1: init.cvl\n2 hosts are valid");
    let both = ["facts/web1.json", "facts/db1.json"];
    let both = p.run(&["validate", "--facts", both[0], "--facts", both[1]]);
    both.ok().says("2 hosts are valid");
    p.run(&["lint"]).ok();

    // Each mistake once, with the hosts that it is about.
    p.write("facts/db2.json", &host("db2", "redhat"));
    p.write("data/db2.cvl", "return {}");
    p.write("facts/web9.json", &host("web9", "debian"));
    let run = p.run(&["validate", "--facts", "facts"]);
    run.fails_with("error: db2: init.cvl:2: undefined variable 'nonsense'\n")
        .says("error: web9: init.cvl:1: require(\"data/web9\")");
    run.says("failed: 2 of 4 hosts, 2 errors in ");
    p.write("init.cvl", "error(\"no\")");
    let run = p.run(&["validate", "--facts", "facts"]);
    run.fails_with("error: db1, db2, web1, web9: init.cvl:1: no\n")
        .says("failed: 4 of 4 hosts, 1 error in ");
    // What is wrong everywhere is found before anything is said about a host.
    p.write("init.cvl", "nonsense()");
    let run = p.run(&["validate", "--facts", "facts"]);
    let same = "error: init.cvl:1: undefined variable 'nonsense'\n";
    assert_eq!(run.fails_with(same).output, same);

    // Mistakes of many hosts do not fill the screen.
    p.write("init.cvl", INIT);
    for n in 10..40 {
        p.write(
            &format!("many/web{n}.json"),
            &host(&format!("web{n}"), "debian"),
        );
    }
    let run = p.run(&["validate", "--facts", "many"]);
    run.fails_with("and 10 more errors\nfailed: 30 of 30 hosts, 30 errors in ");
    assert_eq!(run.output.matches("error: ").count(), 20);

    p.write("empty/x", "");
    p.run(&["validate", "--facts", "empty"])
        .fails_with("there is no .json file in empty");
    p.run(&["validate", "--facts", "nope"])
        .fails_with("reading nope");

    p.write("init.cvl", "");
    assert_eq!(p.run(&["lint"]).ok().output, "no mistakes found in .\n");
}

#[test]
fn every_file_of_a_project_is_run() {
    let wrong = |name: &str| format!("caravel.core.File{{ path = \"/{name}\", contnet = \"\" }}\n");
    let p = Project::new(&[
        (
            "Caravel.toml",
            "[events]\nalways = [\"manifests/event.cvl\"]\n[dependencies]\nmotd = { path = \"modules/motd\" }\n",
        ),
        // Whose folder must not be run: a resource needs parameters.
        (
            "modules/motd/Text.cvl",
            "--- A text.\ntype Params = {\n  --- The text.\n  text: string,\n}\nreturn function(p: Params) end\n",
        ),
        ("modules/motd/helper.cvl", "error(\"a helper was run\")"),
        // Another project, whose paths start elsewhere.
        ("other/Caravel.toml", ""),
        ("other/init.cvl", "require(\"only/there\")"),
        ("other/only/there.cvl", ""),
        ("manifests/event.cvl", "assert(caravel.failure == nil)"),
        (
            "manifests/role/web.cvl",
            "require(\"manifests/profile/web\")",
        ),
        (
            "manifests/role/db.cvl",
            "require(\"manifests/profile/web\")",
        ),
        ("manifests/profile/web.cvl", ""),
        ("manifests/profile/unused.cvl", ""),
        ("data/common.cvl", "return { port = 80 }"),
    ]);
    p.run(&["module", "build", "motd"]).ok();
    p.run(&["lint"]).ok().says("no mistakes found in .\n");

    // A profile that no role has yet.
    p.write("manifests/profile/unused.cvl", &wrong("unused"));
    let run = p.run(&["lint"]);
    run.fails_with("manifests/profile/unused.cvl:1: unknown field `contnet`");
    // Naming a role leaves it out.
    p.run(&["lint", "manifests/role/web.cvl"]).ok();
    p.write("manifests/profile/unused.cvl", "");

    // Two roles have this one, and it is also a file of its own. That is one mistake.
    p.write("manifests/profile/web.cvl", &wrong("web"));
    p.write("facts/web1.json", &host("web1", "debian"));
    let run = p.run(&["validate", "--facts", "facts"]);
    run.fails_with("error: File /web at manifests/profile/web.cvl:1: ");
    assert_eq!(run.output.matches("contnet").count(), 1, "{}", run.output);
}

#[test]
fn a_failed_assert_names_its_line() {
    let p = Project::new(&[("init.cvl", "")]);
    for (code, says) in [
        ("assert(false, \"port\")", "failed: init.cvl:2: port\n"),
        ("assert(nil)", "failed: init.cvl:2: assertion failed!\n"),
        (
            "assert(assert(1, 2) == 1 and select(\"#\", assert(1, 2, 3)) == 3, \"values\")\nassert(false, \"end\")",
            "failed: init.cvl:3: end\n",
        ),
        (
            "local ok, why = pcall(assert, false, { a = 1 })\nassert(why.a == 2, \"table\")",
            "failed: init.cvl:3: table\n",
        ),
    ] {
        p.write("init.cvl", &format!("\n{code}\n"));
        let run = p.run(&["apply", ".", "--check"]);
        run.fails_with(says);
    }
}

/// What only works after the file that requires it is not a mistake.
#[test]
fn a_file_that_another_one_requires_is_not_judged_alone() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "a.cvl",
            "caravel.core.File{ path = require(\"state\").path }",
        ),
        ("b.cvl", "require(\"state\").path = \"/a\"\nrequire(\"a\")"),
        ("state.cvl", "return {}"),
    ]);
    p.run(&["lint"]).ok();
    p.write("b.cvl", "");
    p.run(&["lint"]).fails_with("a.cvl:1: missing field `path`");
    // Two files that require each other excuse nothing.
    p.write("a.cvl", "require(\"b\")");
    p.write("b.cvl", "require(\"a\")");
    p.run(&["lint"]).fails_with("is circular");
}

/// Without the facts of a host, only what is wrong on every host is a mistake.
#[test]
fn what_depends_on_the_host_is_no_mistake() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        ("data/common.cvl", "return { port = 80 }"),
    ]);
    let name = "facts.network.hostname .. \"-x\"";
    let data = format!("local data = require(\"data/\" .. {name})\nlocal cvl = caravel.core\n");
    for code in [
        "cvl.File{ path = \"/a\", content = `port {data.port}, {data.a.b}`, mode = data.mode }",
        "cvl.File{ path = data.path .. \"/x\", ensure = data.ensure, content = data.text }",
        "for _, site in ipairs(data.sites) do cvl.File{ path = site.path } end",
        "for _, site in data.sites do cvl.File{ path = site.path } end",
        "cvl.Package{ name = data.packages }",
        "local n = data.port + 1\nif data.port > 80 then nothing() end",
        "assert(data.port == 80, \"port\")",
        "error(\"only for Red Hat\")",
        "local all = caravel.merge(require(\"data/common\"), data)\ncvl.File{ path = all.path }",
        "local sites = { a = { path = \"/a\" } }\ncvl.File{ path = (sites[data.site] or {}).path }",
        "cvl.File{ path = \"/a\", source = \"files/\" .. facts.network.hostname }",
        "cvl.File{ path = \"/a\", template = `templates/{facts.network.hostname}.tmpl` }",
        "local text = caravel.json.decode(caravel.read(`data/{facts.network.hostname}.json`))\ncvl.File{ path = text.path }",
    ] {
        p.write("web.cvl", &format!("{data}{code}\n"));
        assert_eq!(
            p.run(&["lint"]).ok().output,
            "no mistakes found in .\n",
            "{code}"
        );
        // Also if it is named, and in the main manifest.
        p.run(&["lint", "web.cvl"]).ok();
        p.write("init.cvl", "require(\"web\")");
        p.run(&["lint"]).ok();
        p.write("init.cvl", "");
    }
    for (code, says) in [
        (
            "cvl.File{ path = \"/a\", contnet = data.text }",
            "unknown field `contnet`",
        ),
        (
            "cvl.File{ path = \"/a\", content = data.text }\ncvl.File{ path = \"/b\", purge = \"x\" }",
            "purge",
        ),
        ("cvl.Fiel{ path = \"/a\" }", "did you mean 'File'?"),
        ("print(dta)", "undefined variable 'dta'"),
        ("require(\"data/web9\")", "no data/web9.cvl"),
        ("caravel.read(\"data/web9.json\")", "data/web9.json"),
        (
            "cvl.File{ path = \"/a\", source = \"files/a\" }",
            "there is no files/a",
        ),
        (
            "cvl.File{ path = \"/a\", template = \"templates/a.tmpl\" }",
            "templates/a.tmpl",
        ),
    ] {
        p.write("web.cvl", &format!("{data}{code}\n"));
        let run = p.run(&["lint"]);
        assert!(run.output.contains(says), "{code}: {}", run.output);
        run.fails_with(says);
    }
}

/// With its facts, what a host applies has to work there.
#[test]
fn a_host_is_checked_with_the_manifest_of_its_agent() {
    let facts = |name: &str, role: &str| {
        format!(
            "{{ \"network\": {{ \"hostname\": \"{name}\" }}, \"caravel\": {{ \"version\": \"0.8.0\", \"manifest\": \"manifests/role/{role}.cvl\" }} }}"
        )
    };
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "manifests/role/web.cvl",
            "require(\"manifests/profile/web\")",
        ),
        ("manifests/role/db.cvl", ""),
        (
            "manifests/profile/web.cvl",
            "local data = require(\"data/\" .. facts.network.hostname)\nassert(data.port == 80, \"port\")\n",
        ),
        ("data/web1.cvl", "return { port = 80 }"),
        ("facts/web1.json", &facts("web1", "web")),
        // It has no data, and does not need any.
        ("facts/db1.json", &facts("db1", "db")),
    ]);
    let check = ["validate", "--facts", "facts"];
    p.run(&check).ok().says("2 hosts are valid");

    p.write("facts/web2.json", &facts("web2", "web"));
    let run = p.run(&check);
    run.fails_with(
        "error: web2: manifests/profile/web.cvl:1: require(\"data/web2\"): no data/web2.cvl",
    );
    assert_eq!(run.output.matches("error: ").count(), 1, "{}", run.output);
    p.write("data/web2.cvl", "return { port = 81 }");
    p.run(&check)
        .fails_with("error: web2: manifests/profile/web.cvl:2: port\n");
    p.write("data/web2.cvl", "return { port = 80 }");

    // The role was renamed.
    p.write("facts/web2.json", &facts("web2", "www"));
    p.run(&check).fails_with(
        "error: web2: its agent applies manifests/role/www.cvl, which is not in this project\n",
    );
    // Whoever names a manifest means that one.
    p.run(&["validate", "manifests/role/db.cvl", "--facts", "facts"])
        .ok();
    p.run(&[
        "validate",
        "manifests/role/web.cvl",
        "--facts",
        "facts/db1.json",
    ])
    .fails_with("require(\"data/db1\")");
}

/// Whose facts it uses when nobody says so: this host's, if its agent applies something of the project.
#[test]
fn a_host_is_checked_with_its_own_facts() {
    let p = Project::new(&[
        ("Caravel.toml", "[server]\nhost = \"127.0.0.1\"\nport = 1\n"),
        ("manifests/role/web.cvl", "error(\"web\")"),
        ("manifests/role/db.cvl", ""),
    ]);
    let set = |manifest: &str| p.write("config.toml", &format!("manifest = {manifest:?}\n"));
    let check = ["validate", "--config", "config.toml"];
    // Its agent applies code from elsewhere, so this is somebody's laptop, and the server is asked.
    set("/srv/other/init.cvl");
    let run = p.run(&check);
    run.fails_with("access token");
    set(p.root("repo/manifests/role/web.cvl").to_str().unwrap());
    p.run(&check)
        .fails_with("manifests/role/web.cvl:1: web\n")
        .says("validating repo for ");
    set(p.root("repo/manifests/role/db.cvl").to_str().unwrap());
    p.run(&check).ok().says(" is valid\n");
    // Naming hosts is about the server all the same.
    p.run(&["validate", "--config", "config.toml", "--hosts", "web*"])
        .fails_with("access token");
    p.run(&["validate", "--port", "7"]).fails_with("--server");

    // Without a server either, there has to be something to check.
    p.write("Caravel.toml", "");
    p.run(&["validate"])
        .fails_with("nothing to check: ")
        .says("`caravel lint`");
    p.run(&["validate", "manifests/role/db.cvl"])
        .ok()
        .says("validating manifests/role/db.cvl for ");
    p.run(&["validate", "--hosts", "web1"])
        .fails_with("there is no [server] in Caravel.toml");
    p.write("Caravel.toml", "[server]\nhost = \"a:7\"\n");
    p.run(&["lint"])
        .fails_with("[server] in Caravel.toml: `host` must");
}

/// The last step of both workflows, as it is written.
#[test]
fn ci_checks_for_the_hosts_in_the_project() {
    let p = project();
    for (ci, file) in [
        ("github", ".github/workflows/caravel.yml"),
        ("gitlab", ".gitlab-ci.yml"),
    ] {
        p.run(&["init", "--ci", ci]).ok();
        let text = p.read(file);
        let (_, last) = text.rsplit_once("|\n").unwrap();
        // The step after it begins with a dash.
        let (script, format) = last.split_once("- ").unwrap();
        let (_, format) = format.rsplit_once("caravel fmt").unwrap();
        let format = format!("caravel fmt{format}");
        assert!(script.trim_start().starts_with("if "), "{text}");
        let run = sh(&p, script);
        run.ok().says("2 hosts are valid");
        p.write("facts/web9.json", &host("web9", "debian"));
        sh(&p, script).fails_with("error: web9: ");
        p.remove("facts/web9.json");

        // Without facts, it finds what is wrong on every host.
        std::fs::rename(p.root("repo/facts"), p.root("away")).unwrap();
        assert_eq!(sh(&p, script).ok().output, "no mistakes found in .\n");
        p.write("init.cvl", "nonsense()");
        sh(&p, script).fails_with("undefined variable 'nonsense'");
        std::fs::rename(p.root("away"), p.root("repo/facts")).unwrap();
        p.write("init.cvl", INIT);

        sh(&p, &format).fails_with("not formatted: init.cvl");
        p.run(&["fmt"]).ok();
        sh(&p, &format).ok();
    }
}

#[test]
fn the_hook_warns_about_files_that_are_not_in_git() {
    // At the top of the repository, and in a folder.
    for folder in ["", "it's here/"] {
        let p = Project::new(&[(&format!("{folder}Caravel.toml"), "")]);
        let init = format!("{folder}init.cvl");
        p.write(&init, "");
        let dir = if folder.is_empty() { "." } else { folder };
        sh(&p, "git init -q").ok();
        p.run(&["init", "--hook", dir]).ok();
        let commit = "git -c user.name=t -c user.email=t@example.org commit -m x";
        let first = sh(&p, &format!("git add . && {commit}"));
        assert!(!first.ok().output.contains("not in git"));

        p.write(&init, "require(\"data/common\")");
        for new in ["data/common.cvl", "files/a b", "notes.txt", "ignored.cvl"] {
            p.write(&format!("{folder}{new}"), "");
        }
        p.write(".gitignore", "ignored*\n");
        let warning = format!(
            "caravel: these files are not in git, so your hosts will not get them:\n  {folder}data/common.cvl\n  {folder}files/a b\n"
        );
        let run = sh(&p, &format!("{commit} -a"));
        run.ok().says(&warning);
        assert!(!run.output.contains("notes") && !run.output.contains("ignored"));
        let run = sh(&p, &format!("git add . && {commit}"));
        assert!(!run.ok().output.contains("not in git"), "{}", run.output);
    }
}

/// Properties that a resource always has can be used without a default, although nothing looks at the
/// system. Those that it may not have are `nil`, as they can be in a run.
#[test]
fn properties_that_are_always_there_have_a_value() {
    let module = r#"--- A group of people.
export type Params = {
  --- Its name.
  name: string,
  --- How they get in.
  way: ("ssh" | "console")?,
}
export type Returns = {
  --- Its name.
  name: string,
  --- Who is in it.
  users: { string },
  --- How many.
  count: number,
  --- Whether it is open.
  open: boolean,
  --- How they get in.
  way: "ssh" | "console",
  --- By name.
  homes: { [string]: string },
  --- The lead.
  lead: { name: string, phone: string? },
  --- A note.
  note: string?,
}
return function(p: Params)
  local run = caravel.core.Exec{ command = "true" }
  return {
    name = p.name, users = run.stdout and {}, count = run.stdout and 1, open = run.stdout and true,
    way = run.stdout and "ssh", homes = run.stdout and {}, lead = run.stdout and { name = "blackbeard" },
  }
end
"#;
    let init = r#"
local crew = caravel.crew.Crew{ name = "deck" }
for _, user in crew.users do error("nobody is known: " .. user) end
for _, home in crew.homes do error("no home is known: " .. home) end
assert(crew.name == "deck", crew.name)
assert(crew.count + 1 > 0 and crew.open == false and crew.note == nil)
assert(crew.lead.phone == nil)
-- What is made from it may be invalid only because it is not known.
caravel.core.User{ name = crew.lead.name }
caravel.core.File{ path = "/home/" .. crew.lead.name, content = `lead: {crew.lead.name}\n` }
caravel.crew.Crew{ name = "more", way = crew.way }
local conf = caravel.core.File{ path = "OUT/conf" }
caravel.core.File{ path = conf.path .. ".bak", content = conf.path }
assert(conf.owner == nil)
local mount = caravel.core.Mount{ path = "/mnt/x", source = "/dev/x", type = "ext4" }
assert(mount.mounted == false)
"#;
    let p = Project::new(&[
        ("Caravel.toml", "[dependencies]\ncrew = { path = \"crew\" }"),
        ("crew/Crew.cvl", module),
        ("init.cvl", init),
    ]);
    p.run(&["module", "build", "crew"]).ok();
    p.run(&["lint", "."]).ok();
    // The names of parameters are certain all the same.
    p.write(
        "init.cvl",
        "local crew = caravel.crew.Crew{ name = \"deck\" }\ncaravel.core.User{ nme = crew.lead.name }",
    );
    p.run(&["lint", "."]).fails_with("unknown field `nme`");
}

/// Whatever writes a file, a purge of the folder that would delete it is found before a host does it.
#[test]
fn a_purge_that_deletes_what_is_declared_is_not_valid() {
    let key = format!(
        "ssh-ed25519 {} blackbeard",
        "AAAAC3NzaC1lZDI1NTE5AAAAIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f"
    );
    let key =
        format!("AuthorizedKey{{ user = \"root\", path = \"/srv/keys/root\", key = \"{key}\" }}");
    let cases = [
        (
            "/srv/a",
            "/srv/a/b/f",
            r#"File{ path = "/srv/a/b/f", content = "x" }"#,
        ),
        ("/srv/a", "/srv/a/f", r#"File{ path = "/srv//a/./f" }"#),
        (
            "/srv/a",
            "/srv/a/l",
            r#"File{ path = "/srv/a/l", ensure = "link", target = "/x" }"#,
        ),
        (
            "/srv/a",
            "/srv/a/f",
            r#"FileLine{ path = "/srv/a/f", line = "x" }"#,
        ),
        ("/srv/keys", "/srv/keys/root", &key),
        (
            "/etc/cron.d",
            "/etc/cron.d/job",
            r#"Cron{ name = "job", command = "true", schedule = "0 3 * * *" }"#,
        ),
        (
            "/etc/systemd",
            "/etc/systemd/system/job.service",
            r#"Timer{ name = "job", command = "true", schedule = "daily" }"#,
        ),
        (
            "/etc/sysctl.d",
            "/etc/sysctl.d/zzz-caravel-1-vm.swappiness.conf",
            r#"Sysctl{ name = "vm.swappiness", value = 10 }"#,
        ),
        (
            "/srv/t",
            "/srv/t/tool",
            r#"Archive{ path = "/srv/t/tool", source = "https://example.org/tool.tar.gz" }"#,
        ),
        (
            "/srv/t",
            "/srv/t/app",
            r#"GitRepo{ path = "/srv/t/app", source = "https://example.org/app.git" }"#,
        ),
    ];
    let p = Project::new(&[("Caravel.toml", ""), ("src/kept", "")]);
    let valid = |code: &[&str]| {
        p.write("init.cvl", &code.join("\n"));
        p.run(&["lint", "."])
    };
    for (folder, path, what) in cases {
        let what = format!("caravel.core.{what}");
        let purge = format!(
            r#"caravel.core.File{{ path = "{folder}", ensure = "directory", source = "src", purge = true }}"#
        );
        valid(&[&what]).ok();
        let said = format!("{path} is declared, but {folder} is purged at init.cvl:");
        valid(&[&what, &purge]).fails_with(&format!("{said}2 "));
        valid(&[&purge, &what]).fails_with(&format!("{said}1 "));
        // One that stops at the edge of the folder, and one that keeps what its source does not have.
        valid(&[&purge.replace(folder, &format!("{folder}x")), &what]).ok();
        valid(&[&purge.replace(", purge = true", ""), &what]).ok();
        // With the file in `keep`, and then with a name that only begins like it.
        let keep = |path: &str| purge.replace(" }", &format!(", keep = {{ \"{path}\" }} }}"));
        // A Timer writes two files there.
        let all = if folder == "/etc/systemd" {
            "system"
        } else {
            path
        };
        for purge in [keep(all), keep(all).replace("source = \"src\", ", "")] {
            valid(&[&what, &purge]).ok();
            valid(&[&purge, &what]).ok();
        }
        valid(&[&keep(&format!("{path}x")), &what]).fails_with(&format!("{said}1 "));
    }

    let purge = r#"caravel.core.File{ path = "/srv/a", ensure = "directory", source = "src", purge = true }"#;
    // What the source has stays, and what should not be there may be deleted.
    for fine in [
        r#"caravel.core.File{ path = "/srv/a/kept", mode = "0600" }"#,
        r#"caravel.core.FileLine{ path = "/srv/a/kept", line = "x" }"#,
        r#"caravel.core.File{ path = "/srv/a/old", ensure = "absent" }"#,
        r#"caravel.core.File{ path = "/srv/a", mode = "0700", ensure = "directory" }"#,
    ] {
        valid(&[purge, fine]).ok();
        valid(&[fine, purge]).ok();
    }
}

/// Only with `--check`, for the same reason as below.
#[test]
fn a_purge_through_a_link_spares_the_system() {
    let p = Project::new(&[("Caravel.toml", ""), ("files/x/a", "a")]);
    let link = |name: &str, to: &str| symlink(to, p.root("out").join(name)).unwrap();
    link("all", "/");
    link("lib", "/var/lib");
    let purge = |path: &str| {
        let code = format!(
            r#"caravel.core.File{{ path = "{path}", ensure = "directory", source = "files/x", purge = true }}"#
        );
        p.write("init.cvl", &code);
        p.run(&["apply", ".", "--check"])
    };
    for system in ["OUT/lib", "OUT/all/var/lib"] {
        purge(system).fails_with("which holds the system");
    }
    for system in ["OUT/lib", "OUT/all/var/lib"] {
        let code = format!(
            r#"caravel.core.File{{ path = "{system}", ensure = "directory", purge = true, keep = {{}} }}"#
        );
        p.write("init.cvl", &code);
        p.run(&["apply", ".", "--check"])
            .fails_with("which holds the system");
    }
    // Any other link is fine, but not if what is declared is in it under another name.
    fs::create_dir(p.root("out/real")).unwrap();
    fs::write(p.root("out/real/old"), "").unwrap();
    link("mine", p.expand("OUT/real").as_str());
    purge("OUT/mine").ok().says("old removed");
    let both = r#"caravel.core.File{ path = "OUT/real/b", content = "" }"#;
    p.write("init.cvl", &format!("{both}\n{}", p.read("init.cvl")));
    p.run(&["apply", ".", "--check"]).fails_with("is purged");
}

/// Only with `validate`, which changes nothing, in case it is not refused one day.
#[test]
fn folders_of_the_system_are_never_deleted() {
    let p = Project::new(&[("Caravel.toml", ""), ("files/x/a", "a")]);
    for wrong in [
        r#"path = "/usr", ensure = "absent", force = true"#,
        r#"path = "//etc/", ensure = "absent""#,
        r#"path = "/home", ensure = "link", target = "/srv/home", force = true"#,
        r#"path = "/etc", ensure = "directory", source = "files/x", purge = true"#,
        r#"path = "/etc", ensure = "directory", purge = true, keep = { "hosts" }"#,
        r#"path = "//var/./lib/", ensure = "directory", purge = true, keep = {}"#,
        r#"path = "/", ensure = "absent", force = true"#,
    ] {
        p.write("init.cvl", &format!("caravel.core.File{{ {wrong} }}"));
        p.run(&["lint", "."]).fails_with("holds the system");
    }
    for fine in [
        r#"path = "/usr/local/app", ensure = "absent", force = true"#,
        r#"path = "/etc", ensure = "directory", source = "files/x""#,
        r#"path = "/srv", ensure = "directory", source = "files/x", purge = true"#,
        r#"path = "/opt", ensure = "directory", source = "files/x", purge = true"#,
    ] {
        p.write("init.cvl", &format!("caravel.core.File{{ {fine} }}"));
        p.run(&["lint", "."]).ok();
    }
}

/// A mistake in `keep` is one everywhere, also without the machine that it is for.
#[test]
fn keep_is_checked_without_the_host() {
    let p = Project::new(&[("Caravel.toml", ""), ("src/a", ""), ("src/sub/b", "")]);
    let lint = |more: &str| {
        let code = format!(
            "local x = caravel.core.AuthorizedKey{{ user = \"mary\", key = \"ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIJeEbVeOcqJwzDYGmO6wkrU9qPgPqeBQZbpzNO8Z5Hnl\" }}\n\
             caravel.core.File{{ path = \"/srv/a\", ensure = \"directory\", purge = true, {more} }}\n\
             caravel.core.File{{ path = \"/srv/a/mine\", content = \"\" }}"
        );
        p.write("init.cvl", &code);
        p.run(&["lint"])
    };
    lint("source = \"src\", keep = { \"mine\", \"sub/b\" }").fails_with("which its source has too");
    lint("keep = { \"mine\", \"/srv/b\" }").fails_with("which is not in /srv/a");
    lint("source = \"src\", keep = { \"mine\" }").ok();
    lint("keep = { \"other\" }").fails_with("neither its source nor its keep has that file");
    // Nobody can tell what is in the list, so nothing is said about what is not: `x.path` is `nil` here.
    lint("keep = { x.path }").ok();
    lint("source = \"src\", keep = { x.path }").ok();
    // Without the list, all is known.
    lint("source = \"src\", mode = x.path").fails_with("neither its source");
}
