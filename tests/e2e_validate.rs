//! Checking a project before it reaches a host: `validate`, CI and the git hook.

mod common;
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
    assert_eq!(one.ok().output, ". is valid for web1\n");
    let all = p.run(&["validate", "--facts", "facts"]);
    assert_eq!(all.ok().output, ". is valid for db1, web1\n");
    let both = ["facts/web1.json", "facts/db1.json"];
    let both = p.run(&["validate", "--facts", both[0], "--facts", both[1]]);
    assert_eq!(both.ok().output, ". is valid for web1, db1\n");
    let no_run = p.run(&["validate", "--no-run"]);
    assert_eq!(no_run.ok().output, ". is valid\n");

    // Each mistake once, with the hosts that it is about.
    p.write("facts/db2.json", &host("db2", "redhat"));
    p.write("data/db2.cvl", "return {}");
    p.write("facts/web9.json", &host("web9", "debian"));
    let run = p.run(&["validate", "--facts", "facts"]);
    run.fails_with("error: db2: init.cvl:2: undefined variable 'nonsense'\n")
        .says("error: web9: init.cvl:1: require(\"data/web9\")");
    p.write("init.cvl", "nonsense()");
    let run = p.run(&["validate", "--facts", "facts"]);
    let same = "error: db1, db2, web1, web9: init.cvl:1: undefined variable 'nonsense'\n";
    run.fails_with(same);
    assert_eq!(run.output, same);

    p.write("empty/x", "");
    p.run(&["validate", "--facts", "empty"])
        .fails_with("there is no .json file in empty");
    p.run(&["validate", "--facts", "nope"])
        .fails_with("reading nope");

    p.write("init.cvl", "");
    p.run(&["validate"]).ok().says(" (this machine)\n");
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
    p.run(&["validate"]).ok().says(". is valid for ");

    // A profile that no role has yet.
    p.write("manifests/profile/unused.cvl", &wrong("unused"));
    let run = p.run(&["validate"]);
    run.fails_with("manifests/profile/unused.cvl:1: unknown field `contnet`");
    // Naming a role leaves it out.
    p.run(&["validate", "manifests/role/web.cvl"]).ok();
    p.write("manifests/profile/unused.cvl", "");

    // Two roles have this one, and it is also a file of its own. That is one mistake.
    p.write("manifests/profile/web.cvl", &wrong("web"));
    p.write("facts/web1.json", &host("web1", "debian"));
    let run = p.run(&["validate", "--facts", "facts"]);
    run.fails_with("error: web1: File /web at manifests/profile/web.cvl:1: ");
    assert_eq!(run.output.matches("contnet").count(), 1, "{}", run.output);
}

#[test]
fn a_failed_assert_names_its_line() {
    let p = Project::new(&[("init.cvl", "")]);
    for (code, says) in [
        ("assert(false, \"port\")", "error: init.cvl:2: port\n"),
        ("assert(nil)", "error: init.cvl:2: assertion failed!\n"),
        (
            "assert(assert(1, 2) == 1 and select(\"#\", assert(1, 2, 3)) == 3, \"values\")\nassert(false, \"end\")",
            "error: init.cvl:3: end\n",
        ),
        (
            "local ok, why = pcall(assert, false, { a = 1 })\nassert(why.a == 2, \"table\")",
            "error: init.cvl:3: table\n",
        ),
    ] {
        p.write("init.cvl", &format!("\n{code}\n"));
        assert_eq!(p.run(&["validate"]).fails_with(says).output, says);
    }
}

/// What only works after the file that requires it is not a mistake.
#[test]
fn a_file_that_another_one_requires_is_not_judged_alone() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        ("a.cvl", "assert(require(\"state\").ready, \"not ready\")"),
        ("b.cvl", "require(\"state\").ready = true\nrequire(\"a\")"),
        ("state.cvl", "return { ready = false }"),
    ]);
    p.run(&["validate"]).ok();
    p.write("b.cvl", "");
    p.run(&["validate"]).fails_with("not ready");
    // Two files that require each other excuse nothing.
    p.write("a.cvl", "require(\"b\")");
    p.write("b.cvl", "require(\"a\")");
    p.run(&["validate"]).fails_with("is circular");
}

#[test]
fn a_file_for_another_host_is_no_mistake() {
    let app = "local host = require(\"data/\" .. facts.network.hostname)\nassert(host.port == 80, \"port\")\n";
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "manifests/role/app.cvl",
            "require(\"manifests/profile/app\")",
        ),
        ("manifests/profile/app.cvl", app),
        ("data/web1.cvl", "return { port = 80 }"),
        ("facts/web1.json", &host("web1", "debian")),
        ("facts/db1.json", &host("db1", "debian")),
    ]);
    let note = "not checked further, as this may be for another host: manifests/profile/app.cvl:1: require(\"data/db1\")";
    let db1 = ["validate", "--facts", "facts/db1.json"];
    let run = p.run(&db1);
    run.ok().says(". is valid for db1\n").says(note);
    assert_eq!(
        run.output.matches("not checked").count(),
        1,
        "{}",
        run.output
    );
    // One of the hosts has the file.
    let run = p.run(&["validate", "--facts", "facts"]);
    assert_eq!(run.ok().output, ". is valid for db1, web1\n");
    p.write("data/web1.cvl", "return { port = 81 }");
    p.run(&["validate", "--facts", "facts"])
        .fails_with("error: web1: manifests/profile/app.cvl:2: port");

    // Whoever names it says that it is for this host.
    p.run(&[
        "validate",
        "manifests/role/app.cvl",
        "--facts",
        "facts/db1.json",
    ])
    .fails_with("require(\"data/db1\")");
    // So it is with init.cvl, and with a name that is written out.
    p.write("init.cvl", app);
    p.run(&db1)
        .fails_with("error: db1: init.cvl:1: require(\"data/db1\")");
    p.write("init.cvl", "");
    p.write("manifests/profile/app.cvl", "require(\"data/db1\")");
    p.run(&db1)
        .fails_with("profile/app.cvl:1: require(\"data/db1\")");
    // Only the error that ended the run counts.
    let caught = "pcall(require, \"data/\" .. facts.network.hostname)\nerror(\"other\")";
    p.write("manifests/profile/app.cvl", caught);
    p.run(&db1).fails_with("other");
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
        let (_, script) = text.rsplit_once("|\n").unwrap();
        assert!(script.trim_start().starts_with("if "), "{text}");
        let run = sh(&p, script);
        assert_eq!(run.ok().output, ". is valid for db1, web1\n");
        p.write("facts/web9.json", &host("web9", "debian"));
        sh(&p, script).fails_with("error: web9: ");
        p.remove("facts/web9.json");

        // A project without facts uses those of the machine.
        std::fs::rename(p.root("repo/facts"), p.root("away")).unwrap();
        sh(&p, script).fails_with("error: init.cvl:1: require(");
        p.write("init.cvl", "");
        sh(&p, script).ok().says(" (this machine)\n");
        std::fs::rename(p.root("away"), p.root("repo/facts")).unwrap();
        p.write("init.cvl", INIT);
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
    way = run.stdout and "ssh", homes = run.stdout and {}, lead = run.stdout and { name = "anne" },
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
    p.run(&["validate", "."]).ok();
    // The names of parameters are certain all the same.
    p.write(
        "init.cvl",
        "local crew = caravel.crew.Crew{ name = \"deck\" }\ncaravel.core.User{ nme = crew.lead.name }",
    );
    p.run(&["validate", "."]).fails_with("unknown field `nme`");
}

/// Whatever writes a file, a purge of the folder that would delete it is found before a host does it.
#[test]
fn a_purge_that_deletes_what_is_declared_is_not_valid() {
    let key = format!(
        "ssh-ed25519 {} anne",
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
        p.run(&["validate", "."])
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

/// Only with `validate`, which changes nothing, in case it is not refused one day.
#[test]
fn folders_of_the_system_are_never_deleted() {
    let p = Project::new(&[("Caravel.toml", ""), ("files/x/a", "a")]);
    for wrong in [
        r#"path = "/usr", ensure = "absent", force = true"#,
        r#"path = "//etc/", ensure = "absent""#,
        r#"path = "/home", ensure = "link", target = "/srv/home", force = true"#,
        r#"path = "/etc", ensure = "directory", source = "files/x", purge = true"#,
        r#"path = "/", ensure = "absent", force = true"#,
    ] {
        p.write("init.cvl", &format!("caravel.core.File{{ {wrong} }}"));
        p.run(&["validate", "."]).fails_with("holds the system");
    }
    for fine in [
        r#"path = "/usr/local/app", ensure = "absent", force = true"#,
        r#"path = "/etc", ensure = "directory", source = "files/x""#,
        r#"path = "/srv", ensure = "directory", source = "files/x", purge = true"#,
        r#"path = "/opt", ensure = "directory", source = "files/x", purge = true"#,
    ] {
        p.write("init.cvl", &format!("caravel.core.File{{ {fine} }}"));
        p.run(&["validate", "."]).ok();
    }
}
