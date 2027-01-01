//! Whole runs: several resources, check mode, failures, and the report.

mod common;
use std::fs;

use common::Project;

const TREE: &str = r#"
local File = caravel.core.File
File{ path = "OUT/app", ensure = "directory", mode = "0750" }
File{ path = "OUT/app/conf", content = "a = 1\n" }
File{ path = "OUT/current", ensure = "link", target = "OUT/app/conf" }
File{ path = "OUT/stale", ensure = "absent" }
caravel.core.Exec{ command = "echo built > OUT/app/stamp", creates = "OUT/app/stamp" }
"#;

#[test]
fn check_predicts_what_apply_does_and_a_second_run_is_quiet() {
    let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", TREE)]);
    std::fs::write(p.root("out/stale"), "old").unwrap();
    assert_eq!(p.check().ok().counts(), (0, 0, 5, 0, 0));
    assert!(p.out_exists("stale") && !p.out_exists("app"));
    assert_eq!(p.apply().ok().counts(), (0, 5, 0, 0, 0));
    assert_eq!(p.apply().ok().counts(), (5, 0, 0, 0, 0));
    assert_eq!(p.check().ok().counts(), (5, 0, 0, 0, 0));
    assert!(!p.out_exists("stale"));
    assert_eq!(p.out("current"), "a = 1\n");
    assert_eq!(p.out_mode("app"), 0o750);

    // Drift is put right.
    std::fs::write(p.root("out/app/conf"), "tampered").unwrap();
    assert_eq!(p.apply().ok().counts(), (4, 1, 0, 0, 0));
    assert_eq!(p.out("app/conf"), "a = 1\n");
}

#[test]
fn validate_only_looks() {
    let run = |command: &str| {
        let code = format!(
            "caravel.core.File{{ path = \"OUT/f\", content = \"new\\n\", mode = \"0600\", validate = [[{command}]] }}"
        );
        let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", &code)]);
        fs::write(p.root("out/f"), "old\n").unwrap();
        (p.apply(), p)
    };
    for command in [
        "chmod 777 %s",
        "echo more >> %s",
        "rm %s; ln -s /etc/hostname %s",
        "sed -i s/new/bad/ %s",
        "cp %s %s.2; mv %s.2 %s",
        "rm %s",
    ] {
        let (ran, p) = run(command);
        ran.fails_with("validate changed the file");
        assert_eq!(p.out("f"), "old\n", "{command}");
        assert_eq!(fs::read_dir(p.root("out")).unwrap().count(), 1, "{command}");
    }
    let (ran, p) = run("grep new %s && test -r %s");
    ran.ok();
    assert_eq!(p.out("f"), "new\n");
    // Also a program that is executed.
    let script = "caravel.core.File{ path = \"OUT/f\", content = \"#!/bin/sh\\ntrue\\n\", mode = \"0755\", validate = \"%s\" }";
    let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", script)]);
    p.apply().ok();
}

#[test]
fn a_check_says_what_is_wrong_with_a_folder_that_is_there() {
    let code = "caravel.core.File{ path = \"OUT/a\" }\n\
                caravel.core.File{ path = \"OUT/to\", ensure = \"directory\", source = \"SOURCE\" }";
    let with = |source: &str| {
        let code = code.replace("SOURCE", source);
        Project::new(&[
            ("Caravel.toml", ""),
            ("init.cvl", &code),
            ("files/app/x.age", "x"),
        ])
    };
    with("files/app").check().fails_with("is encrypted");
    // This one may come from the step before.
    with("OUT/none").check().ok();
}

#[test]
fn a_failure_stops_the_run_and_skips_queued_work() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
caravel.core.File{ path = "OUT/a", on_change = function() caravel.core.Exec{ command = "touch OUT/reloaded" } end }
caravel.core.Exec{ command = "exit 7" }
caravel.core.File{ path = "OUT/never" }
"#,
        ),
    ]);
    let run = p.apply();
    run.fails_with("failed: Exec ");
    assert_eq!(run.counts(), (0, 1, 0, 1, 1));
    assert_eq!(run.report["status"], "failed");
    assert!(run.report["error"].as_str().unwrap().contains("init.cvl:3"));
    assert!(p.out_exists("a") && !p.out_exists("never") && !p.out_exists("reloaded"));
}

#[test]
fn a_mistake_in_a_manifest_is_one_line_with_its_place() {
    for (code, message) in [
        ("local x = present", "undefined variable 'present'"),
        (
            "local t = {}\nprint(t.a.b)",
            "attempt to index nil with 'b'",
        ),
        ("print(facts.os.idd)", "facts.os has no 'idd'"),
        ("caravel.apche.X{}", "there is no module 'apche'"),
        ("error('no port')", "no port"),
    ] {
        let p = Project::new(&[("Caravel.toml", ""), ("init.cvl", code)]);
        let line = code.lines().count();
        let run = p.apply();
        run.fails_with(&format!("failed: init.cvl:{line}: {message}"));
        let error = run.report["error"].as_str().unwrap();
        assert!(!error.contains('\n'), "{error}");
    }
}

#[test]
fn the_report_describes_the_run() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"caravel.core.File{ path = "OUT/f", content = "x" }"#,
        ),
    ]);
    let report = p.apply().ok().report.clone();
    assert_eq!(report["schema_version"], 1);
    assert_eq!(report["mode"], "apply");
    assert_eq!(report["status"], "changed");
    assert_eq!(report["resources"][0]["type"], "File");
    assert_eq!(report["resources"][0]["line"], 1);
    assert_eq!(report["resources"][0]["changes"][1]["property"], "content");
    assert!(report["facts"]["os"]["id"].is_string());
    assert!(report["manifest"].as_str().unwrap().ends_with("init.cvl"));
}

#[test]
fn a_new_project_works_from_the_first_command() {
    let p = Project::new(&[]);
    p.run(&["init", "fresh", "--example"]).ok();
    p.run(&["lint", "fresh"]).ok();
    let check = p.run(&["apply", "fresh/manifests/role/example.cvl", "--check"]);
    assert_eq!(check.ok().counts().3, 0);
    assert!(p.root("repo/fresh/data/common.cvl").is_file());
}

#[test]
fn exec_options_through_a_real_run() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
local Exec = caravel.core.Exec
local r = Exec{ command = "echo $GREETING; exit 3", environment = { GREETING = "ahoy" }, returns = { 3 } }
assert(r.exit_code == 3 and r.stdout == "ahoy\n")
Exec{ command = "test -f OUT/flag || { touch OUT/flag; exit 1; }", tries = 2 }
Exec{ command = "false", onlyif = "test -e OUT/nothing" }
Exec{ command = "pwd > OUT/cwd", cwd = "OUT" }
"#,
        ),
    ]);
    assert_eq!(p.apply().ok().counts(), (1, 3, 0, 0, 0));
    assert!(p.out("cwd").trim().ends_with("out"));

    p.write(
        "init.cvl",
        r#"caravel.core.Exec{ command = "sleep 30", timeout = 1 }"#,
    );
    p.apply().fails_with("timed out");
}

#[test]
fn pcall_cannot_hide_a_failed_resource() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
pcall(function() caravel.core.File{ path = "relative" } end)
caravel.core.File{ path = "OUT/after" }
"#,
        ),
    ]);
    p.apply().fails_with("must be absolute");
    assert!(!p.out_exists("after"));
}

#[test]
fn several_fact_directories_and_an_executable_fact() {
    use std::os::unix::fs::PermissionsExt;
    let p = Project::new(&[(
        "init.cvl",
        r#"caravel.core.File{ path = "OUT/f", content = `{facts.role} {facts.rack}` }"#,
    )]);
    p.fact("role.yaml", "role: base\n");
    let script = p.root("facts.d/rack.sh");
    std::fs::write(&script, "#!/bin/sh\necho 'rack: r12'\n").unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::create_dir(p.root("more")).unwrap();
    std::fs::write(p.root("more/role.yaml"), "role: override\n").unwrap();

    p.apply().ok();
    assert_eq!(p.out("f"), "base r12");

    let out = std::process::Command::new(env!("CARGO_BIN_EXE_caravel"))
        .args(["facts", "role", "--facts-dir"])
        .arg(p.root("facts.d"))
        .arg("--facts-dir")
        .arg(p.root("more"))
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "override\n");
}

#[test]
fn mistakes_in_parameters_are_in_plain_words() {
    let p = Project::new(&[]);
    for (code, message) in [
        (
            "caravel.core.File{ path = \"/x\", contnet = \"\" }",
            "error: File /x at init.cvl:1: unknown field `contnet`, expected one of ",
        ),
        (
            "caravel.core.File{ path = \"/x\", mode = 644 }",
            "File /x at init.cvl:1: mode: invalid type: integer `644`, expected a string",
        ),
        (
            "caravel.core.Package{ name = nil }",
            "Package at init.cvl:1: missing field `name`",
        ),
        (
            "caravel.core.Package{ name = {} }",
            "name must not be an empty list",
        ),
        (
            "caravel.core.AuthorizedKey{ user = \"kim\", key = { ann = \"x\" }, exact = true }",
            "key must be a list, as in key = { \"a\", \"b\" }, without names or nil in it",
        ),
        (
            "caravel.core.PackageRepo{ name = \"r\", url = \"https://e.org\", key = \"files/k\", key_fingerprint = \"ab\" }",
            "key_fingerprint must be a full fingerprint",
        ),
        (
            "caravel.core.PackageRepo{ name = \"r\", url = \"https://e.org\", key = \"files/k\", key_fingerprint = { \"ab\" } }",
            "key_fingerprint must be a full fingerprint",
        ),
        (
            "caravel.core.PackageRepo{ name = \"r\", url = \"https://e.org\", key = \"files/k\", key_fingerprint = {} }",
            "key_fingerprint must not be empty",
        ),
        (
            "caravel.core.PackageRepo{ name = \"r\", url = \"https://e.org\", key = \"files/k\", key_fingerprint = { a = \"ab\" } }",
            "key_fingerprint must be a list",
        ),
        ("caravel.core.Package{ name = 5 }", "name must be a list"),
        (
            "caravel.core.Package{ name = { \"a\", nil, \"b\" } }",
            "name must be a list",
        ),
        (
            "caravel.core.AuthorizedKey{ user = \"kim\" }",
            "missing field `key`",
        ),
    ] {
        p.write("init.cvl", code);
        p.run(&["lint", "init.cvl"]).fails_with(message);
    }
}

#[test]
fn keys_that_come_and_go_are_counted() {
    let me = nix::unistd::User::from_uid(nix::unistd::Uid::effective());
    let me = me.unwrap().unwrap().name;
    // Made-up keys, whole enough to be taken for real ones.
    let key = |n: char| {
        format!(
            "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{}",
            n.to_string().repeat(43)
        )
    };
    let p = Project::new(&[]);
    let keys = |list: &[String], more: &str| {
        let list: Vec<String> = list.iter().map(|k| format!("{k:?}")).collect();
        let list = list.join(", ");
        p.write(
            "init.cvl",
            &format!("caravel.core.AuthorizedKey{{ user = {me:?}, path = \"OUT/keys\", key = {{ {list} }}, {more} }}"),
        );
        p.run(&["apply", "init.cvl"])
    };
    let line = |what: &str| format!("changed: AuthorizedKey {me} ({what})\n");
    let (a, b, c) = (key('A'), key('B'), key('C'));
    keys(&[a], "").ok().says(&line("created"));
    keys(&[b.clone(), c.clone()], "")
        .ok()
        .says(&line("2 added"));
    let run = keys(&[c, key('D')], "exact = true");
    run.ok().says(&line("1 added, 2 removed"));
    let changes = run.report["resources"][0]["changes"].as_array().unwrap();
    assert_eq!(changes[0]["property"], "content");
    assert_eq!(changes[2]["new"], 2);
    keys(&[key('D') + " new comment"], "")
        .ok()
        .says(&line("content"));
}

/// As in the real run, in which the user is there by then.
#[test]
fn check_says_that_the_keys_of_a_new_user_are_created() {
    let key = format!("ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAI{}", "A".repeat(43));
    let p = Project::new(&[(
        "init.cvl",
        &format!(
            "caravel.core.Exec{{ command = \"true\" }}\n\
             caravel.core.AuthorizedKey{{ user = \"not-there-yet\", key = \"{key} a@b\" }}"
        ),
    )]);
    p.run(&["apply", "init.cvl", "--check"])
        .ok()
        .says("would change: AuthorizedKey not-there-yet: a@b (created)\n");
}

/// They could change what other lines on a terminal seem to say.
#[test]
fn control_characters_are_written_out() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"
print("\27[2Jprinted")
caravel.core.Exec{ name = "named\27[1A", command = "true" }
caravel.core.File{ path = "OUT/old", content = "new\n" }
caravel.core.Exec{ name = "last", command = "printf 'said\\033[8m\\rx' >&2; false" }
"#,
        ),
    ]);
    fs::write(p.root("out/old"), "old\u{1b}]0;title\u{7}\n").unwrap();
    let run = p.run(&["apply", ".", "--diff"]);
    run.fails_with("said\\u{1b}[8m\\rx")
        .says("\\u{1b}[2Jprinted")
        .says("named\\u{1b}[1A")
        .says("-old\\u{1b}]0;title\\u{7}");
    let odd = |c: char| c.is_control() && c != '\n';
    assert!(!run.output.contains(odd), "{:?}", run.output);
}

#[test]
fn the_umask_of_the_user_does_not_matter() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            r#"caravel.core.Exec{ command = "touch OUT/f; mkdir OUT/d" }"#,
        ),
    ]);
    for mask in ["000", "077"] {
        let apply = p.command_as("admin", &["apply", "."]);
        let mut shell = std::process::Command::new("sh");
        shell.args(["-c", &format!("umask {mask}; exec \"$@\""), "sh"]);
        shell.arg(apply.get_program()).args(apply.get_args());
        shell
            .current_dir(p.root("repo"))
            .env("HOME", p.home("admin"));
        p.finished(shell.output().unwrap()).ok();
        assert_eq!((p.out_mode("f"), p.out_mode("d")), (0o644, 0o755), "{mask}");
        fs::remove_file(p.root("out/f")).unwrap();
        fs::remove_dir(p.root("out/d")).unwrap();
    }
}

/// Before the first resource, so that nobody waits without knowing that Caravel runs.
#[test]
fn a_run_begins_by_saying_what_it_does_and_where() {
    let p = Project::new(&[
        ("Caravel.toml", "manifest = \"hosts/web.cvl\""),
        (
            "hosts/web.cvl",
            "print('from the code')\ncaravel.core.File{ path = \"OUT/f\" }",
        ),
    ]);
    for (args, doing) in [
        (&["apply", ".", "--check"][..], "checking"),
        (&["apply", "hosts/web.cvl"], "applying"),
    ] {
        let run = p.run(args);
        let lines: Vec<&str> = run.ok().output.lines().collect();
        let host = run.report["hostname"].as_str().unwrap();
        let start = format!("{doing} hosts/web.cvl on {host} (");
        let end = format!(" {}, caravel {})", version(&run), env!("CARGO_PKG_VERSION"));
        assert!(lines[0].starts_with(&start), "{}", run.output);
        assert!(lines[0].ends_with(&end), "{}", run.output);
        assert_eq!(lines[1], "from the code");
    }
    // A mistake that is found before the first change comes after it too.
    p.write("hosts/web.cvl", "caravel.core.File{ pth = \"/x\" }");
    let run = p.apply();
    run.fails_with("unknown field `pth`");
    assert!(run.output.starts_with("applying "), "{}", run.output);
    let json = p.command_as("admin", &["apply", ".", "--output", "json"]);
    let json = p.finished({ json }.output().unwrap());
    assert!(!json.output.contains("applying"), "{}", json.output);
}

fn version(run: &common::Run) -> &str {
    run.report["facts"]["os"]["version"].as_str().unwrap()
}

#[test]
fn code_from_the_command_line_runs_in_the_project() {
    let p = Project::new(&[
        ("Caravel.toml", "[dependencies]\nmotd = { path = \"motd\" }"),
        (
            "motd/Motd.cvl",
            "--- A message.\nexport type Params = {\n  --- What it says.\n  text: string,\n}\n\
             return function(p: Params)\n  caravel.core.File{ path = \"OUT/motd\", content = p.text }\nend",
        ),
        ("data/site.cvl", "return { text = \"ahoy\" }"),
        ("files/a", "a file\n"),
        ("sub/x", ""),
    ]);
    let motd = "caravel.motd.Motd{ text = require(\"data/site\").text }";
    let copy = p.expand("caravel.core.File{ path = \"OUT/a\", source = \"files/a\" }");
    let code = format!("{motd}\n{copy}");
    // Also from a folder further down.
    let run = |args: &[&str], folder: &str| {
        let mut command = p.command_as("admin", args);
        command.current_dir(p.root("repo").join(folder));
        p.finished(command.output().unwrap())
    };
    let checked = run(&["apply", "--check", "-e", &code], "");
    checked.ok().says("checking code from -e on ");
    assert_eq!(checked.counts().2, 2, "{}", checked.output);
    assert!(!p.out_exists("a"));
    let applied = run(&["apply", "--execute", &code], "sub");
    applied.ok().says("applying code from -e on ");
    assert_eq!(
        (p.out("motd"), p.out("a")),
        ("ahoy".into(), "a file\n".into())
    );
    assert_eq!(applied.report["manifest"], "-e");
    assert_eq!(applied.report["resources"][1]["file"], "-e");
    assert_eq!(applied.report["resources"][1]["line"], 2);

    // Mistakes say where they are, those of Luau and those of Caravel.
    for (code, error) in [
        ("\nlocal = 1", "-e:2: "),
        ("\nprint(oops)", "-e:2: undefined variable 'oops'"),
        (
            "\ncaravel.core.File{ pth = 1 }",
            "at -e:2: unknown field `pth`",
        ),
        ("\nerror('no')", "-e:2: no"),
    ] {
        run(&["apply", "-e", code], "").fails_with(error);
    }
    run(&["apply", ".", "-e", "print(1)"], "").fails_with("cannot be used with");
    run(&["apply"], "").fails_with("<PATH|--execute <CODE>>");

    // Without a project, it only has what comes with Caravel, and paths start at the folder.
    std::fs::rename(p.root("repo/Caravel.toml"), p.root("away")).unwrap();
    run(&["apply", "-e", motd], "").fails_with("there is no module 'motd'");
    let run = run(&["apply", "-e", &copy], "");
    assert_eq!(run.ok().counts().0, 1, "{}", run.output);
}

/// Before a run, only what is wrong for certain counts once the code has used a property that is not known
/// yet. A text in it that looks like such a mistake is none.
#[test]
fn only_certain_mistakes_stop_a_run_before_it_begins() {
    let p = Project::new(&[
        ("Caravel.toml", "[dependencies]\nm = { path = \"m\" }"),
        (
            "m/M.cvl",
            "--- One.\nexport type Params = {\n  --- A name.\n  name: string,\n}\nreturn function(p: Params)\n  if p.name == \"typo\" then caravel.core.Fil{} end\nend\n",
        ),
    ]);
    let begin =
        "local f = caravel.core.File{ path = \"OUT/f\", content = \"x\" }\nlocal o = f.owner\n";
    let run = |code: &str| {
        let _ = std::fs::remove_file(p.root("out/f"));
        p.write("init.cvl", &format!("{begin}{code}"));
        p.apply()
    };
    for (certain, said) in [
        (
            "caravel.core.File{ path = \"/x\", nme = 1 }",
            "unknown field `nme`",
        ),
        (
            "caravel.core.File{ path = \"/x\", sensitive = true, nme = 1 }",
            "details hidden",
        ),
        (
            "caravel.core.Service{ name = \"x\", sensitive = true }",
            "it does not take `sensitive`",
        ),
        ("caravel.core.Fil{}", "caravel.core has no 'Fil'"),
        ("caravel.m.M{ nam = 1 }", "unknown field `nam`"),
        (
            "caravel.m.M{ name = \"typo\" }",
            "caravel.core has no 'Fil'",
        ),
    ] {
        run(certain).fails_with(said);
        assert!(!p.out_exists("f"), "{certain}");
    }
    for unsure in [
        "error(\"unknown field `x`\")",
        "caravel.core.File{ path = \"unknown field `x`\" }",
        "caravel.core.Exec{ command = \"true\", timeout = \"caravel.core has no 'x'\" }",
    ] {
        assert!(!run(unsure).success);
        assert!(p.out_exists("f"), "{unsure}");
    }
}
