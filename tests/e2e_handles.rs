//! What a handle says: always what is there when the code asks.

mod common;

use common::Project;

/// Run code that has `F`, `L`, `E` and `G` for the resources, and `OUT` for a folder.
fn project(code: &str) -> Project {
    let head = "local F, L, E, G = caravel.core.File, caravel.core.FileLine, caravel.core.Exec, caravel.core.GitRepo\n";
    Project::new(&[("init.cvl", &format!("{head}{code}"))])
}

#[test]
fn the_content_is_that_of_the_moment() {
    let p = project(
        r#"
local f = F{ path = "OUT/f", content = "version1\n" }
assert(f.content == "version1\n" and f.size == 9)
local before = f.sha256
F{ path = "OUT/f", content = "version 2\n" }
assert(f.content == "version 2\n" and f.size == 10 and f.sha256 ~= before)
assert(f.sha256 == caravel.sha256("version 2\n"))
E{ command = "printf outside > OUT/f; chmod 600 OUT/f" }
assert(f.content == "outside" and f.mode == "0600", f.content)
F{ path = "OUT/f", ensure = "absent" }
assert(f.content == nil and f.ensure == "absent" and f.owner == nil)
"#,
    );
    p.apply().ok();
}

#[test]
fn a_file_says_when_it_changed_and_a_folder_what_is_in_it() {
    let p = project(
        r#"
local dir = F{ path = "OUT/d", ensure = "directory" }
assert(#dir.files == 0 and dir.content == nil)
local f = F{ path = "OUT/d/b", content = "x" }
F{ path = "OUT/d/a" }
assert(table.concat(dir.files, " ") == "a b")
assert(math.abs(os.time() - f.modified) < 100, f.modified)
E{ command = "touch -d @1000 OUT/d/b" }
assert(f.modified == 1000 and f.files == nil)
"#,
    );
    let run = p.apply();
    run.ok();
    assert!(!run.output.contains("warning"), "{}", run.output);
}

#[test]
fn content_that_cannot_be_a_text_is_nil_with_a_warning() {
    let p = project(
        r#"
local f = F{ path = "OUT/f" }
E{ command = "printf '\\377\\376' > OUT/f" }
assert(f.content == nil and f.content == nil)
assert(f.size == 2 and #f.sha256 == 64)
local big = F{ path = "OUT/big" }
E{ command = "head -c 16777217 /dev/zero > OUT/big" }
assert(big.content == nil and #big.sha256 == 64)
"#,
    );
    let run = p.apply();
    run.says("f is nil: it is not text in UTF-8")
        .says("big is nil: it is larger than 16 MiB");
    // Once for each, however often the code asks.
    assert_eq!(run.output.matches("warning").count(), 2, "{}", run.output);
}

#[test]
fn a_line_is_the_one_that_is_there() {
    let p = project(
        r#"
F{ path = "OUT/f", content = "a = 1\nb = 2\n" }
local l = L{ path = "OUT/f", line = "b = 3", match = "^b =" }
assert(l.line == "b = 3")
E{ command = "sed -i 's/b = 3/b = 4/' OUT/f" }
assert(l.line == "b = 4", l.line)
E{ command = "sed -i /b/d OUT/f" }
assert(l.line == nil)
"#,
    );
    p.apply().ok();
}

/// What a command did cannot be read again.
#[test]
fn a_command_says_how_long_it_took() {
    let p = project(
        r#"
local e = E{ command = "sleep 0.3; echo hi" }
assert(e.duration >= 0.3 and e.duration < 30, e.duration)
assert(e.stdout == "hi\n" and e.command == "sleep 0.3; echo hi")
local skipped = E{ command = "true", creates = "/" }
assert(skipped.duration == nil and skipped.exit_code == nil)
"#,
    );
    p.apply().ok();
}

#[test]
fn a_check_does_not_say_what_would_change() {
    let p = project(
        r#"
local same = F{ path = "OUT/same", mode = "0644" }
print("same", same.content, same.mode)
local mode = F{ path = "OUT/mode", mode = "0600" }
print("mode", mode.content, mode.mode)
local line = F{ path = "OUT/line" }
print("before", line.content)
L{ path = "OUT/line", line = "new" }
print("after", line.content, line.size)
local new = F{ path = "OUT/new" }
print("new", new.content, new.path, new.modified)
local dir = F{ path = "OUT/dir", ensure = "directory" }
for _, name in dir.files do print(name) end
"#,
    );
    std::fs::create_dir_all(p.root("out")).unwrap();
    for name in ["same", "mode", "line"] {
        std::fs::write(p.root("out").join(name), "old").unwrap();
    }
    let run = p.check();
    let out = p.out("same");
    assert_eq!(out, "old");
    for said in [
        "same\told\t0644",
        "mode\told\t0600",
        "before\told",
        "after\t(unknown)\tnil",
    ] {
        run.says(said);
    }
    run.says("new\t(unknown)\t").says("/out/new\tnil");
}

/// What a check says is unknown, a manifest decides as it will in the real run.
#[test]
fn a_check_knows_which_files_an_earlier_step_would_change() {
    // The content is what a command prints, which a check does not run.
    let p = project(
        r#"
local e = E{ command = "echo new" }
F{ path = "OUT/made", content = e.stdout }
print("made", F.get{ path = "OUT/made" }.content)
F{ path = "OUT/copy", source = "OUT/made" }
print("other", F.get{ path = "OUT/other" }.content)
"#,
    );
    std::fs::create_dir_all(p.root("out")).unwrap();
    for name in ["made", "copy", "other"] {
        std::fs::write(p.root("out").join(name), "old").unwrap();
    }
    let run = p.check();
    run.says("made\t(unknown)").says("other\told");
    run.says("would change: File").says("3 would change");

    let p = project(
        r#"
caravel.core.Archive{ path = "OUT/app", source = "files/app.tar" }
print("in it", F.get{ path = "OUT/app/f" }.content)
print("other", F.get{ path = "OUT/other" }.content)
"#,
    );
    std::fs::create_dir_all(p.root("out")).unwrap();
    std::fs::write(p.root("out/other"), "old").unwrap();
    let pack = |text: &str| {
        p.write("files/f", text);
        let mut tar = std::process::Command::new("tar");
        tar.args(["-cf", "app.tar", "f"]);
        assert!(
            tar.current_dir(p.root("repo/files"))
                .status()
                .unwrap()
                .success()
        );
    };
    pack("old");
    p.apply().ok();
    p.check().says("in it\told").says("other\told");
    pack("new");
    p.check().says("in it\t(unknown)").says("other\told");
}

#[test]
fn a_checkout_says_its_branch_and_tag() {
    let p = project(
        r#"
local main = G{ path = "OUT/main", source = "file://OUT/remote" }
assert(main.branch == "main" and main.tag == "v1.10.0", main.tag)
local old = G{ path = "OUT/old", source = "file://OUT/remote", ref = "v1.9.0" }
assert(old.branch == nil and old.tag == "v1.9.0", old.tag)
assert(old.commit == main.commit)
"#,
    );
    let repo = p.root("out/remote");
    std::fs::create_dir_all(&repo).unwrap();
    common::git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("f"), "x").unwrap();
    common::git(&repo, &["add", "."]);
    common::git(&repo, &["commit", "-q", "-m", "one"]);
    for tag in ["v1.9.0", "v1.10.0"] {
        common::git(&repo, &["tag", tag]);
    }
    p.apply().ok();
}

/// To Rust, a handle is an empty table, which must not pass for an empty list.
#[test]
fn a_handle_is_no_value() {
    for (code, said) in [
        (
            "F{ path = \"OUT/b\", on_change = f }",
            "on_change takes a function",
        ),
        ("F{ path = f }", "path is what a declaration returned"),
        (
            "E{ command = \"true\", environment = f }",
            "environment is what a declaration returned",
        ),
        (
            "print(caravel.json.encode(f))",
            "the value is what a declaration returned",
        ),
        (
            "print(caravel.yaml.encode({ a = f }))",
            "`a` is what a declaration returned",
        ),
        (
            "caravel.merge({}, f)",
            "number 2 is what a declaration returned",
        ),
        (
            "caravel.merge({ a = f })",
            "`a` is what a declaration returned",
        ),
        (
            "F{ path = \"OUT/b\", template = \"templates/t\", vars = { f = { f } } }",
            "to_json was given what a declaration returned",
        ),
    ] {
        let p = project(&format!("local f = F{{ path = \"OUT/a\" }}\n{code}"));
        p.write("templates/t", "<%= to_json(f) %>");
        p.apply().fails_with(said);
        p.run(&["lint"]).fails_with(said);
    }
}

/// The same for what a module in Luau returns, and for what one is given.
#[test]
fn a_handle_of_a_module_is_no_value_either() {
    let module = r#"
--- Something to back up.
export type Params = {
  --- What.
  paths: { string }?,
  --- More.
  env: { [string]: string }?,
  --- One of these.
  either: (string | { string })?,
  --- Anything.
  file: any,
}
export type Returns = {
  --- Where.
  path: string,
}
return function(p: Params): Returns
  return { path = "/x" }
end
"#;
    for (code, said) in [
        (
            "F{ path = \"OUT/b\", on_change = m }",
            "on_change takes a function",
        ),
        ("F{ path = m }", "path is what a declaration returned"),
        (
            "print(caravel.json.encode(m))",
            "the value is what a declaration returned",
        ),
        ("M{ paths = m }", "paths is what a declaration returned"),
        ("M{ paths = f }", "paths is what a declaration returned"),
        ("M{ env = f }", "env is what a declaration returned"),
        ("M{ either = f }", "either is what a declaration returned"),
        ("M{ paths = { f } }", "paths[1] must be"),
    ] {
        let p = project(&format!(
            "local M = caravel.backup.Backup\nlocal f = F{{ path = \"OUT/a\" }}\nlocal m = M{{}}\nassert(m.path == \"/x\")\n{code}"
        ));
        p.write(
            "Caravel.toml",
            "[dependencies]\nbackup = { path = \"backup\" }\n",
        );
        p.write("backup/Backup.cvl", module);
        p.apply().fails_with(said);
        p.run(&["lint"]).fails_with(said);
        // One that takes anything can have it.
        p.write(
            "init.cvl",
            "caravel.backup.Backup{ file = caravel.core.File{ path = \"OUT/a\" } }\n",
        );
        p.apply().ok();
    }
}

#[test]
fn get_reads_and_manages_nothing() {
    let p = project(
        r#"
E{ command = "printf old > OUT/f; chmod 640 OUT/f" }
local f = F.get{ path = "OUT/f" }
assert(f.content == "old" and f.mode == "0640" and f.path == "OUT/f" and f.ensure == "present")
F{ path = "OUT/f", content = "new" }
assert(f.content == "new")
F{ path = "OUT/f", ensure = "absent" }
assert(f.content == nil and f.ensure == "absent")

assert(caravel.core.User.get{ name = "root" }.uid == 0)
assert(caravel.core.Group.get{ name = "root" }.gid == 0)
local found, why = pcall(F.get, { path = "OUT/none" })
assert(not found and string.find(tostring(why), "OUT/none does not exist", 1, true), why)
"#,
    );
    let run = p.apply();
    run.ok();
    run.says("3 resources: 3 changed");
}

#[test]
fn get_refuses_what_it_cannot_do() {
    for (code, said) in [
        (
            "F.get{ path = \"OUT/none\" }",
            "File.get: OUT/none does not exist",
        ),
        (
            "F.get{ path = \"OUT\" }.changed()",
            "`get` only reads, so what it returns has no 'changed'",
        ),
        ("print(F.get{ path = \"OUT\" }.nothing)", "has no 'nothing'"),
        // Nothing is to be done about it, as nobody wants a checkout there.
        (
            "E{ command = \"mkdir -p OUT/d/sub\" } G.get{ path = \"OUT/d\" }",
            "GitRepo.get: OUT/d is not a git checkout",
        ),
        (
            "caravel.core.User.get{ name = \"no-such-user\" }",
            "no-such-user does not exist",
        ),
    ] {
        let p = project(code);
        p.apply().fails_with(&p.expand(said));
    }
    // These need no look at the system.
    for (code, said) in [
        (
            "F.get{ path = \"OUT\", mode = \"0600\" }",
            "it only reads, so it takes path, and no 'mode'",
        ),
        (
            "F:get{ path = \"OUT\" }",
            "write it as File.get{ ... }, with a dot",
        ),
        ("F.get{}", "path"),
        ("E.get{ command = \"true\" }", "has no 'get'"),
        ("L.get{ path = \"/etc/hosts\" }", "has no 'get'"),
    ] {
        let p = project(code);
        p.apply().fails_with(said);
        p.run(&["lint"]).fails_with(said);
    }
}

/// What is missing in a check may be there in a real run.
#[test]
fn get_in_a_check() {
    let p = project(
        r#"
local none = F.get{ path = "OUT/none" }
print("none", none.content, none.path, none.size)
local f = F.get{ path = "OUT/f" }
print("before", f.content)
L{ path = "OUT/f", line = "more" }
print("after", f.content)
"#,
    );
    std::fs::write(p.root("out/f"), "old").unwrap();
    let run = p.check();
    run.says("none\t(unknown)\t").says("/out/none\tnil");
    run.says("before\told").says("after\t(unknown)");
    p.run(&["lint"]).ok();
}

/// Nobody can say what it is about, so nothing about it is known.
#[test]
fn get_of_something_unknown() {
    let p = project(
        r#"
local e = E{ command = "echo OUT/f", name = "find" }
local f = F.get{ path = e.stdout }
print("found", f.content, f.size)
F{ path = "OUT/x", moed = "0600" }
"#,
    );
    p.run(&["lint"]).fails_with("unknown field `moed`");
    let p = project(
        r#"
local e = E{ command = "printf OUT/f", name = "find" }
local f = F.get{ path = e.stdout }
print("found", f.content, f.size)
"#,
    );
    std::fs::write(p.root("out/f"), "old").unwrap();
    p.check().says("found\t(unknown)\tnil");
    p.apply().says("found\told\t3");
}

/// What comes from a file that an earlier step would change is not what is in that file now.
#[test]
fn a_check_knows_that_a_source_would_change() {
    let p = project(
        r#"
F{ path = "OUT/from", content = "new", mode = "0644" }
local to = F{ path = "OUT/to", source = "OUT/from", mode = "0644" }
local last = F{ path = "OUT/last", source = "OUT/to", mode = "0644" }
print("said", to.changed, to.content, last.changed, last.content)
"#,
    );
    for name in ["from", "to", "last"] {
        std::fs::write(p.root("out").join(name), "old").unwrap();
    }
    let run = p.check();
    run.says("said\ttrue\t(unknown)\ttrue\t(unknown)");
    run.says("3 resources: 3 would change");
    p.apply().says("said\ttrue\tnew\ttrue\tnew");
    p.check().says("said\tfalse\tnew\tfalse\tnew");
    // Who may read the source does not matter.
    p.run(&[
        "apply",
        "-e",
        &p.expand("caravel.core.File{ path = \"OUT/from\", mode = \"0600\" }"),
    ])
    .ok();
    p.check().says("said\tfalse\tnew\tfalse\tnew");
}

#[test]
fn get_of_a_checkout() {
    let p = project(
        r#"
local repo = G.get{ path = "OUT/remote" }
assert(repo.branch == "main" and #repo.commit == 40, repo.branch)
"#,
    );
    let repo = p.root("out/remote");
    std::fs::create_dir_all(&repo).unwrap();
    common::git(&repo, &["init", "-q", "-b", "main"]);
    common::git(&repo, &["commit", "-q", "--allow-empty", "-m", "one"]);
    p.apply().ok();
}

/// Those that have it accept what `get` puts in for their other parameters. A new one has to be added here.
#[test]
fn every_get_is_valid() {
    let names = |kind: &caravel::resource::Kind| match &*kind.name {
        "File" | "Mount" | "Archive" | "GitRepo" | "SelinuxLabel" => "path = \"/srv/x\"",
        "AuthorizedKey" => "user = \"blackbeard\"",
        "SelinuxPort" => "port = 8081",
        "Sysctl" => "name = \"kernel.ostype\"",
        _ => "name = \"blackbeard\"",
    };
    let (with, without): (Vec<_>, Vec<_>) = caravel::docs::resources()
        .into_iter()
        .partition(|kind| kind.get.is_some());
    let without: Vec<_> = without.iter().map(|kind| &*kind.name).collect();
    assert_eq!(without, ["FileLine", "Exec"]);
    for kind in with {
        let code = format!("caravel.core.{}.get{{ {} }}", kind.name, names(&kind));
        project(&code).run(&["lint"]).ok();
    }
}
