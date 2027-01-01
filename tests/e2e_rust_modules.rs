//! A module with resources in Rust, compiled and run with the real binary.
//!
//! The module in `tests/rust_module` is compiled once, which takes a while the first time. Its
//! target folder is kept.

mod common;

use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::OnceLock;
use std::time::{Duration, Instant, SystemTime};

use common::{Project, git};

const FILES: [&str; 3] = ["src/main.rs", "src/note.rs", "src/trouble.rs"];

fn repository() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

/// How the folders with the module begin, by which `sweep` finds them.
const PREFIX: &str = "caravel-rust-module-";

/// Delete what earlier runs left, as Rust never drops what is in a `static`. Not the new ones, which may be of a run
/// that goes on beside this one.
fn sweep() {
    let hour = Duration::from_secs(3600);
    for entry in fs::read_dir(std::env::temp_dir()).unwrap().flatten() {
        let is_old = || entry.metadata().ok()?.modified().ok()?.elapsed().ok();
        if entry.file_name().to_string_lossy().starts_with(PREFIX)
            && is_old().is_some_and(|age| age > hour)
        {
            // It may be of another user.
            let _ = fs::remove_dir_all(entry.path());
        }
    }
}

/// A folder with the source of the module, before it is built.
fn source() -> Project {
    let read = |name: &str| fs::read_to_string(repository().join(name)).unwrap();
    let kit = repository().join("devkit");
    let cargo = read("tests/rust_module/Cargo.toml.txt").replace("KIT", kit.to_str().unwrap());
    let project = Project::named(
        PREFIX,
        &[
            ("Caravel.toml", "[module]\nname = \"web\"\n"),
            ("Cargo.toml", &cargo),
            // The versions that Caravel itself is tested with.
            ("Cargo.lock", &read("Cargo.lock")),
        ],
    );
    // Not with `write`, which would change the OUT in TIMEOUT.
    fs::create_dir(project.root("repo/src")).unwrap();
    for file in FILES {
        let from = repository().join("tests/rust_module").join(file);
        fs::copy(from, project.root("repo").join(file)).unwrap();
    }
    project
}

fn target() -> PathBuf {
    Path::new(env!("CARGO_TARGET_TMPDIR")).join("rust_module")
}

fn build(p: &Project) -> common::Run {
    build_with(p, &[])
}

fn build_with(p: &Project, options: &[&str]) -> common::Run {
    build_in(&target(), p, options)
}

fn build_in(target: &Path, p: &Project, options: &[&str]) -> common::Run {
    let args = [&["module", "build"], options].concat();
    let mut build = p.command_as("admin", &args);
    // Rust finds itself through the real home.
    let home = std::env::var_os("HOME").unwrap();
    build.env("HOME", home).env("CARGO_TARGET_DIR", target);
    p.finished(build.output().unwrap())
}

/// The module, built.
fn built() -> &'static Project {
    static BUILT: OnceLock<Project> = OnceLock::new();
    BUILT.get_or_init(|| {
        sweep();
        let p = source();
        build(&p).ok().says("built artifacts/");
        p
    })
}

/// Not with `fs::copy`: a process that another test starts at that moment would hold the copy of a program open for
/// writing, and then nobody can run it.
fn copy(from: &Path, to: &Path) {
    fs::create_dir_all(to).unwrap();
    let mut cp = Command::new("cp");
    let copied = cp.arg("-R").arg(from.join(".")).arg(to).status().unwrap();
    assert!(copied.success());
}

/// A project that uses the module.
fn project(init: &str) -> Project {
    let p = Project::new(&[
        (
            "Caravel.toml",
            "[dependencies]\nweb = { path = \"modules/web\" }\n",
        ),
        ("init.cvl", init),
    ]);
    let module = p.root("repo/modules/web");
    copy(&built().root("repo"), &module);
    p
}

fn only_program(p: &Project) -> PathBuf {
    let folder = p.root("repo/modules/web/artifacts");
    let mut all = fs::read_dir(folder)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|path| path.is_file() && path.extension().is_none());
    all.next().unwrap()
}

#[test]
fn it_works_like_a_core_resource() {
    let p = project(
        r#"
        local ran = 0
        local note = caravel.web.Note{
          path = "OUT/note",
          text = "ahoy",
          times = 4 / 2,
          mark = 5,
          labels = { b = 1.5, a = 2 },
          order = "first",
          more = { { text = "there", loud = true }, { text = "you" } },
          from = "files/end",
          on_change = function()
            ran += 1
            caravel.core.File{ path = "OUT/changed", content = tostring(ran) }
          end,
        }
        if note.changed then
          print("text:", note.text)
        end
        "#,
    );
    p.write("files/end", "the end\n");
    let run = p.check();
    run.ok().says("would change: web.Note").says("+THERE");
    assert!(!p.out_exists("note"));
    p.apply().ok().says("web.Note").says("(created)");
    assert_eq!(
        p.out("note"),
        "a=2\nb=1.5\nahoy5\nahoy5\nTHERE\nyou\nthe end\n"
    );
    assert_eq!(p.out("changed"), "1");

    fs::remove_file(p.root("out/changed")).unwrap();
    assert_eq!(p.apply().ok().counts().1, 0);
    assert!(!p.out_exists("changed"));

    fs::write(p.root("out/note"), "something else\n").unwrap();
    fs::set_permissions(p.root("out/note"), fs::Permissions::from_mode(0o604)).unwrap();
    let run = p.apply();
    run.ok().says("(content)");
    // Kept, as nobody set it.
    assert_eq!(p.out_mode("note"), 0o604);
    let change = &run.report["resources"][0]["changes"][0];
    assert_eq!(change["old"].as_str().unwrap().len(), 64);
}

#[test]
fn get_reads_what_is_there() {
    let p = project(
        r#"
        local note = caravel.web.Note.get{ path = "OUT/note" }
        assert(note.text == "one\n", note.text)
        caravel.core.File{ path = "OUT/note", content = "two\n" }
        assert(note.text == "two\n", note.text)
        "#,
    );
    fs::write(p.root("out/note"), "one\n").unwrap();
    let run = p.apply();
    run.ok().says("1 resource: 1 changed");
    p.run(&["lint"]).ok();
    for (code, said) in [
        (
            "caravel.web.Note.get{ path = \"OUT/none\" }",
            "web.Note.get: OUT/none does not exist",
        ),
        (
            "caravel.web.Note.get{ path = \"OUT/note\", text = \"x\" }",
            "it only reads, so it takes path, and no 'text'",
        ),
        (
            "caravel.web.Note.get{ path = \"OUT/note\" }.add()",
            "`get` only reads, so what it returns has no 'add'",
        ),
    ] {
        p.write("init.cvl", code);
        p.apply().fails_with(&p.expand(said));
    }
}

#[test]
fn methods_work_in_on_change() {
    let p = project(
        r#"
        local note = caravel.web.Note{ path = "OUT/note", text = "a" }
        caravel.core.File{ path = "OUT/x", content = "x", on_change = note.add }
        "#,
    );
    p.apply().ok().says("(add)");
    assert_eq!(p.out("note"), "a\nadded\n");
    p.write(
        "init.cvl",
        r#"
        local note = caravel.web.Note{ path = "OUT/note", text = "a" }
        assert(note.text == "a\n")
        note.add()
        assert(note.text == "a\nadded\n" and note.changed)
        "#,
    );
    p.apply().ok();
}

#[test]
fn mistakes_name_the_line() {
    for (code, message) in [
        (
            r#"path = "OUT/x", txt = "a""#,
            "unknown field `txt`, expected one of `path`, `text`",
        ),
        (r#"path = "OUT/x""#, "init.cvl:1: text is required"),
        (r#"path = "OUT/x", text = 5"#, "text must be a string"),
        (
            r#"path = "OUT/x", text = "a", mark = true"#,
            "mark must be a number or a string, not true or false",
        ),
        (
            r#"path = "OUT/x", text = "a", ensure = "here""#,
            "ensure must be \"present\" or \"absent\"",
        ),
        (
            r#"path = "OUT/x", text = "a", times = 300"#,
            "times: invalid value: integer `300`, expected u8",
        ),
        (
            r#"path = "OUT/x", text = "a", more = { { text = "b", lod = true } }"#,
            "unknown field `more[1].lod`",
        ),
        (
            r#"path = "OUT/x", text = "a", order = "middle""#,
            "order must be \"first\" or \"last\"",
        ),
        (r#"path = "x", text = "a""#, "path must be absolute"),
        (
            r#"path = "OUT/x", text = "a", validate = "grep b %s""#,
            "validation failed",
        ),
        (
            r#"path = "OUT/none/x", text = "a""#,
            "parent directory OUT/none does not exist",
        ),
    ] {
        let p = project(&format!("caravel.web.Note{{ {code} }}"));
        let out = p.root("out");
        let message = message.replace("OUT", out.to_str().unwrap());
        let run = p.apply();
        run.fails_with(&message).says("at init.cvl:1");
        assert!(!p.out_exists("x"));
    }
    let p = project(
        r#"caravel.web.Note{ path = "OUT/x", text = "a" }
        caravel.web.Note{ path = "OUT/x", text = "b" }"#,
    );
    p.apply().ok().says("2 changed");
    assert!(p.out("x").starts_with('b'));
}

/// A purge must not delete what a module writes either.
#[test]
fn a_purge_that_deletes_what_a_module_writes_is_refused() {
    let first = r#"caravel.core.File{ path = "OUT/first", content = "x" }"#;
    let purge = r#"caravel.core.File{ path = "OUT/a", ensure = "directory", source = "src", purge = true }"#;
    let note = r#"caravel.web.Note{ path = "OUT/a/x", text = "a" }"#;
    let p = project("");
    p.write("src/kept", "");
    let set = |code: &[&str]| p.write("init.cvl", &code.join("\n"));
    let said = "a/x is declared, but ";
    for code in [[first, purge, note], [first, note, purge]] {
        set(&code);
        p.run(&["lint"]).fails_with(said);
        p.check().fails_with(said);
        // Before anything is changed.
        p.apply().fails_with(said);
        assert!(!p.root("out/first").exists());
    }

    // What the source has stays, and what should not be there may go. Next to the folder is not in it.
    for fine in [
        note.replace("a/x", "a/kept"),
        note.replace("text", "ensure = \"absent\", text"),
        note.replace("a/x", "ab"),
        // A resource without `writes`.
        "caravel.web.Trouble{ how = \"nothing\" }".to_string(),
    ] {
        set(&[purge, &fine]);
        p.run(&["lint"]).ok();
        p.check().ok();
    }

    // It stays if it is in `keep`.
    let keep = purge.replace(" }", ", keep = { \"x\" } }");
    for code in [[&keep, note], [note, &keep]] {
        fs::create_dir(p.root("out/a")).unwrap();
        set(&code);
        p.run(&["lint"]).ok();
        p.check().ok();
        p.apply().ok();
        p.apply().ok().says(" 0 changed");
        assert!(p.root("out/a/x").exists());
        fs::remove_dir_all(p.root("out/a")).unwrap();
    }

    // By way of a link, which only the machine itself knows.
    fs::create_dir(p.root("out/a")).unwrap();
    std::os::unix::fs::symlink("a", p.root("out/link")).unwrap();
    let linked = note.replace("a/x", "link/x");
    set(&[purge, &linked]);
    p.run(&["lint"]).ok();
    p.apply().fails_with(said);
    assert!(!p.root("out/a/x").exists());

    for (how, why) in [
        ("relative", "path must be absolute, got \"etc/x\""),
        ("control", r#"a control character: "/etc/x\nerror: y""#),
    ] {
        set(&[&format!("caravel.web.Trouble{{ how = \"{how}\" }}")]);
        for run in [p.run(&["lint"]), p.apply()] {
            run.fails_with(why).fails_with("web.Trouble");
        }
    }

    // Where the binary cannot run, nobody knows what it writes.
    set(&[purge, note]);
    p.remove("modules/web/artifacts/built.json");
    p.run(&["lint"]).ok();
}

/// In check mode, an earlier resource may be about to make what is missing.
#[test]
fn check_mode_knows_what_comes_first() {
    let p = project(
        r#"
        caravel.core.File{ path = "OUT/new", ensure = "directory" }
        caravel.web.Note{ path = "OUT/new/x", text = "a" }
        "#,
    );
    p.check().ok().says("would change: web.Note");
    p.apply().ok();
}

#[test]
fn sensitive_hides_what_it_holds() {
    let note = r#"caravel.web.Note{ path = "OUT/note", text = "hunter2", sensitive = true }"#;
    let p = project(note);
    let hidden = |run: &common::Run| {
        let report = run.report.to_string();
        assert!(!run.output.contains("hunter2"), "{}", run.output);
        assert!(!report.contains("hunter2"), "{report}");
    };
    let run = p.check();
    hidden(run.ok());
    let changes = &run.report["resources"][0]["changes"];
    assert_eq!(changes[1]["new"], "(sensitive)");
    // Without it, both would show.
    p.write("init.cvl", &note.replace(", sensitive = true", ""));
    p.check().ok().says("+hunter2");
    for (from, to) in [
        ("hunter2", "hunter2\\n"),
        ("text = ", "times = \"hunter2\", text = "),
    ] {
        p.write("init.cvl", &note.replace(from, to));
        let run = p.apply();
        hidden(&run);
        assert!(!run.success);
    }
}

#[test]
fn it_takes_defaults_as_core_does() {
    let p = project(
        r#"
        local Hello = caravel.web.Note.with{ text = "ahoy" }
        Hello{ path = "OUT/one" }
        Hello{ path = "OUT/two", text = "bye" }
        "#,
    );
    p.apply().ok();
    assert_eq!(
        (p.out("one"), p.out("two")),
        ("ahoy\n".into(), "bye\n".into())
    );
    p.write("init.cvl", "caravel.web.Note.with{ txt = \"ahoy\" }");
    p.apply().fails_with("web.Note has no 'txt'");
}

#[test]
fn a_secret_turns_sensitive_on_or_is_refused() {
    let p = project(
        r#"
        local data = require("data/all").unseal()
        caravel.web.Note{ path = "OUT/note", text = data.password }
        "#,
    );
    p.secrets(&["web1"], "\"data/all.cvl\" = [\"web1\"]");
    p.edit(
        "data/all.cvl",
        "return { password = caravel.encrypt(\"hunter2\") }",
    )
    .ok();
    // As in core: it gets the usual mode, with a warning, although the resource is sensitive now.
    let warning = "note holds a secret, but every user can read it (mode 0644)";
    let run = p.check();
    run.ok().says(warning);
    assert!(!run.output.contains("hunter2"), "{}", run.output);
    p.apply().ok().says(warning);
    assert_eq!(p.out("note"), "hunter2\n");
    assert_eq!(p.out_mode("note"), 0o644);

    fs::set_permissions(p.root("out/note"), fs::Permissions::from_mode(0o600)).unwrap();
    let run = p.apply();
    run.ok();
    assert!(!run.output.contains("warning"), "{}", run.output);

    p.write(
        "init.cvl",
        "caravel.web.Trouble{ how = require(\"data/all\").unseal().password }",
    );
    let run = p.apply();
    run.fails_with("does not take `sensitive`");
    assert!(!run.output.contains("hunter2"), "{}", run.output);
}

#[test]
fn a_program_that_fails_is_one_failed_resource() {
    for (how, message) in [
        ("panic", "the program crashed (exit status: 101):"),
        ("panic", "out of cheese"),
        ("abort", "the program crashed (signal: 6"),
        ("exit", "the program crashed (exit status: 0)"),
        ("hang", "timed out after 2 s"),
        ("child", "timed out after 2 s"),
        ("error", "no luck"),
    ] {
        for late in ["", ", late = true"] {
            let p = project(&format!(
                "caravel.core.File{{ path = 'OUT/a' }}
                caravel.web.Trouble{{ how = '{how}'{late} }}
                caravel.core.File{{ path = 'OUT/b' }}"
            ));
            let run = p.apply();
            run.fails_with(message).says("at init.cvl:2");
            assert_eq!(run.counts().3, 1, "{}", run.output);
            assert!(p.out_exists("a") && !p.out_exists("b"));
        }
    }
    // What it started must not go on.
    let running = Command::new("pgrep")
        .args(["-f", "sleep 600.25"])
        .output()
        .unwrap();
    assert!(running.stdout.is_empty());
}

#[test]
fn what_it_prints_is_shown_and_not_taken_for_its_answer() {
    let p = project("caravel.web.Trouble{ how = 'print' }");
    p.apply()
        .ok()
        .says("web.Trouble: to look at")
        .says("web.Trouble: {\"answer\":\"done\"}");
    let p = project("caravel.web.Trouble{ how = 'flood' }");
    let run = p.apply();
    run.ok().says("line 199999");
    assert!(run.output.len() < 10_000);
}

/// The first Ctrl+C ends a check at once, and lets it finish what it is changing.
#[test]
fn it_stops_when_asked() {
    for (late, limit) in [("false", 1500), ("true", 4500)] {
        let p = project(&format!(
            "caravel.web.Trouble{{ how = 'hang', late = {late} }}"
        ));
        let mut command = p.command_as("admin", &["apply", "."]);
        let child = command
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap();
        std::thread::sleep(Duration::from_millis(500));
        let started = Instant::now();
        let pid = nix::unistd::Pid::from_raw(child.id() as i32);
        nix::sys::signal::kill(pid, nix::sys::signal::Signal::SIGINT).unwrap();
        let run = p.finished(child.wait_with_output().unwrap());
        assert!(!run.success);
        assert!(started.elapsed() < Duration::from_millis(limit + 2500));
        if late == "true" {
            run.says("waiting for");
        } else {
            run.says("interrupted");
        }
    }
}

#[test]
fn a_program_that_is_not_right_is_not_run() {
    let note = r#"caravel.web.Note{ path = "OUT/x", text = "a" }"#;
    let p = project(note);
    let program = only_program(&p);
    let mode = |mode| fs::set_permissions(&program, fs::Permissions::from_mode(mode)).unwrap();
    mode(0o757);
    p.apply().fails_with("every user can change");
    mode(0o644);
    p.apply().fails_with("must be executable");
    mode(0o755);
    p.apply().ok();
    fs::write(&program, "#!/bin/sh\n").unwrap();
    p.apply()
        .fails_with("is not the binary that was compiled here; run `caravel module build web`");

    // As on a host of another kind.
    let compiled = p.read("modules/web/artifacts/built.json");
    let name = program.file_name().unwrap().to_str().unwrap();
    p.write(
        "modules/web/artifacts/built.json",
        &compiled.replace(name, "linux-riscv64"),
    );
    p.apply()
        .fails_with(&format!("the module web was not compiled for {name} here"));
    // Or where only what is in git is there, or a program of older code.
    let source = compiled.split('"').nth(3).unwrap();
    p.write(
        "modules/web/artifacts/built.json",
        &compiled.replace(source, "old"),
    );
    p.apply().fails_with("was not compiled for");
    p.remove("modules/web/artifacts/built.json");
    p.apply().fails_with("guide/deploying-modules/");
    // Its parameters are known there, so a laptop can find most mistakes.
    p.run(&["lint"]).ok();
    p.write("init.cvl", "caravel.web.Note{ path = 'x', txt = 'a' }");
    p.run(&["lint"]).fails_with("unknown field `txt`");

    let description = p.read("modules/web/artifacts/description.json");
    p.write(
        "modules/web/artifacts/description.json",
        &description.replace("\"protocol\": 1", "\"protocol\": 99"),
    );
    p.apply()
        .fails_with("it was built for another version of Caravel");
    p.remove("modules/web/artifacts/description.json");
    p.apply()
        .fails_with("not built yet: run `caravel module build web`");
}

#[test]
fn changed_code_must_be_built_again() {
    let p = project(r#"caravel.web.Note{ path = "OUT/x", text = "a" }"#);
    p.run(&["lint"]).ok();
    p.run(&["lint"]).ok();
    let code = p.read("modules/web/src/note.rs");
    p.write("modules/web/src/note.rs", &(code + "\n// more\n"));
    for command in [&["apply", "."][..], &["lint"]] {
        p.run(command)
            .fails_with("changed after it was built: run `caravel module build web`");
    }
}

/// Change a file as `rsync -a` and `cp -p` do: what is in it is new, and its time is not.
fn change_but_keep_time(file: &Path, from: &str, to: &str) {
    let text = fs::read_to_string(file).unwrap();
    let time = fs::metadata(file).unwrap().modified().unwrap();
    assert!(text.contains(from), "no {from} in {}", file.display());
    fs::write(file, text.replace(from, to)).unwrap();
    let file = fs::File::options().write(true).open(file).unwrap();
    file.set_modified(time).unwrap();
}

/// A module whose program holds a text from every kind of file that it can be made from, each ending in `-v1`. `name` is that
/// of the package.
fn marked(name: &str) -> Project {
    let p = source();
    let text = |from: &str| format!("the text that is from the file {from}-v1");
    let cargo = p.read("Cargo.toml");
    let package = format!("name = \"{name}\"\ndescription = \"{}\"", text("manifest"));
    let cargo = cargo.replace("name = \"web\"", &package).replace(
        "[dependencies]",
        &format!("[dependencies]\n{name}-helper = {{ path = \"helper\" }}"),
    );
    p.write("Cargo.toml", &cargo);
    let helper = format!("[package]\nname = \"{name}-helper\"\nedition = \"2024\"\n");
    p.write("helper/Cargo.toml", &helper);
    let code = |from: &str| format!("pub const TEXT: &str = \"{}\";\n", text(from));
    p.write("helper/src/lib.rs", &code("helper"));
    p.write("src/part.rs", &code("part"));
    p.write("src/inside.txt", &text("inside"));
    p.write("out side.txt", &text("outside"));
    let helper = name.replace('-', "_");
    let main = p.read("src/main.rs").replace(
        "fn main() -> ExitCode {\n",
        &format!(
            "mod part;\nfn main() -> ExitCode {{\n    std::hint::black_box([part::TEXT, {helper}_helper::TEXT, \
             include_str!(\"inside.txt\"), include_str!(\"../out side.txt\"), env!(\"CARGO_PKG_DESCRIPTION\")]);\n"
        ),
    ) + "\n#[test]\nfn is_the_first() {\n    assert!(part::TEXT.ends_with(\"-v1\"));\n}\n";
    p.write("src/main.rs", &main);
    p
}

/// Require that the programs for all systems hold these texts.
fn holds(p: &Project, texts: &[impl AsRef<str>]) {
    let all = fs::read_dir(p.root("repo/artifacts")).unwrap();
    let all = all.map(|e| e.unwrap().path());
    let all: Vec<PathBuf> = all.filter(|path| path.extension().is_none()).collect();
    assert!(!all.is_empty());
    for program in all {
        let bytes = fs::read(&program).unwrap();
        for text in texts {
            let wanted = format!("the text that is from the file {}", text.as_ref());
            let found = bytes.windows(wanted.len()).any(|w| w == wanted.as_bytes());
            assert!(found, "no {wanted:?} in {}", program.display());
        }
    }
}

/// Cargo goes by the time of files, and would take an old program for one that is made from the code as it is now.
#[test]
fn a_program_is_made_from_the_code_as_it_is_whatever_the_time_of_the_files() {
    let p = marked("timeless");
    // Not the folder of the other tests. They compile the devkit anew in it, and then cargo does the same with what uses it.
    let target = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rust_module_alone");
    let build = |options: &[&str]| build_in(&target, &p, options);
    let other = match std::env::consts::ARCH {
        "x86_64" => "linux-aarch64",
        _ => "linux-x86_64",
    };
    build(&["--for", other]).ok();
    let parts = ["part", "helper", "inside", "outside", "manifest"];
    let mut wanted = parts.map(|part| format!("{part}-v1"));
    holds(&p, &wanted);
    // Nothing is compiled when nothing changed.
    let again = build(&[]);
    assert!(!again.ok().output.contains("Compiling"), "{}", again.output);

    for (i, file) in [
        "src/part.rs",
        "helper/src/lib.rs",
        "src/inside.txt",
        "out side.txt",
        "Cargo.toml",
    ]
    .into_iter()
    .enumerate()
    {
        change_but_keep_time(&p.root("repo").join(file), "-v1", "-v2");
        wanted[i] = wanted[i].replace("-v1", "-v2");
        build(&[]).ok();
        holds(&p, &wanted);
    }
    p.run(&["lint"]).ok();

    // Somebody else compiled other code meanwhile, or a build did not get to its end.
    let part = p.root("repo/src/part.rs");
    let cargo = |p: &Project| {
        let system = format!("{}-unknown-linux-musl", std::env::consts::ARCH);
        let mut cargo = Command::new("cargo");
        cargo.args(["build", "-q", "--release", "--target", &system]);
        cargo.arg("--manifest-path").arg(p.root("repo/Cargo.toml"));
        let linker = system.to_uppercase().replace('-', "_");
        cargo.env(format!("CARGO_TARGET_{linker}_LINKER"), "rust-lld");
        let built = cargo.env("CARGO_TARGET_DIR", &target).status();
        assert!(built.unwrap().success());
    };
    let time = fs::metadata(&part).unwrap().modified().unwrap();
    fs::write(&part, p.read("src/part.rs").replace("-v2", "-v3")).unwrap();
    cargo(&p);
    change_but_keep_time(&part, "-v3", "-v2");
    let file = fs::File::options().write(true).open(&part).unwrap();
    file.set_modified(time).unwrap();
    build(&[]).ok();
    holds(&p, &wanted);

    // Without a note of what was compiled, nothing that is there counts.
    fs::remove_dir_all(p.root("repo/artifacts")).unwrap();
    change_but_keep_time(&part, "-v2", "-v4");
    build(&[]).ok();
    wanted[0] = "part-v4".into();
    holds(&p, &wanted);

    // One that an earlier Caravel wrote, which could be about a program of older code.
    let note = p.read("artifacts/built.json");
    p.write(
        "artifacts/built.json",
        &note.replace("\"files\"", "\"other\""),
    );
    let again = build(&[]);
    again.ok().says("Compiling");

    // A build script can read anything.
    let script = "fn main() {\n    println!(\"cargo::rerun-if-changed=build.rs\");\n    \
                  let text = std::fs::read_to_string(\"read.txt\").unwrap();\n    \
                  println!(\"cargo::rustc-env=SCRIPT={text}\");\n}\n";
    p.write("build.rs", script);
    p.write("read.txt", "the text that is from the file script-v1");
    let main = p.read("src/main.rs");
    p.write(
        "src/main.rs",
        &main.replace("[part::TEXT,", "[env!(\"SCRIPT\"), part::TEXT,"),
    );
    build(&[]).ok();
    holds(&p, &["script-v1"]);
    change_but_keep_time(&p.root("repo/read.txt"), "-v1", "-v2");
    build(&[]).ok();
    holds(&p, &["script-v2", "part-v4"]);
}

/// As with `CARGO_TARGET_DIR`, or `target-dir` in the settings of cargo.
#[test]
fn two_copies_of_a_module_can_share_a_target_folder() {
    let (one, two) = (marked("twofold"), marked("twofold"));
    change_but_keep_time(&two.root("repo/src/part.rs"), "-v1", "-v2");
    for _ in 0..2 {
        build(&one).ok();
        holds(&one, &["part-v1"]);
        build(&two).ok();
        holds(&two, &["part-v2"]);
    }
}

#[test]
fn the_tests_in_rust_are_about_the_code_as_it_is() {
    let p = marked("timely");
    without_containers(&p);
    test_module(&p).says("passed: 1 test in Rust\n");
    change_but_keep_time(&p.root("repo/src/part.rs"), "-v1", "-v2");
    test_module(&p).fails_with("the tests in Rust failed");
}

#[test]
fn building_needs_code_that_compiles_and_a_known_system() {
    let p = source();
    p.write("src/note.rs", "mistake");
    // The tests share a target folder, where each package needs a name of its own.
    p.write(
        "Cargo.toml",
        &p.read("Cargo.toml").replace("\"web\"", "\"broken\""),
    );
    build(&p).fails_with("the code in Rust does not compile");
    assert!(!p.root("repo/artifacts").exists());

    let p = Project::new(&[("Caravel.toml", "[module]\nname = \"motd\"\n")]);
    p.run(&["module", "build", "--for", "linux-x86_64"])
        .fails_with("motd has no code in Rust");
}

#[test]
fn documentation_and_editors_know_it() {
    let p = built();
    p.run(&["module", "docs"])
        .ok()
        .says("## caravel.web.Note")
        .says("| `times` | number | How often. Defaults to once. |")
        .says("| `sensitive` | boolean | Keep what this holds off the screen")
        .says("| `add()` | Add a line, which the next run removes. |");
    p.run(&["editor", "types"])
        .ok()
        .says("more: { { text: string, loud: boolean? } }?")
        .says("from: Path?")
        .says("mark: (number | string)?")
        .says("Note: ((params: web_NoteParams) -> web_NoteHandle) & { with: (defaults: web_NoteDefaults)");
    assert!(p.read("docs/Note.md").contains("# caravel.web.Note"));
}

/// The skill for writing modules has a whole resource, which must work as it says.
#[test]
fn the_example_in_the_skill_compiles_and_passes_its_tests() {
    let p = Project::new(&[("Caravel.toml", "")]);
    p.run(&["ai", "skill", "manifest"])
        .ok()
        .says("caravel ai skill module");
    let skill = p.run(&["ai", "skill", "module"]);
    let skill = &skill.ok().output;
    let (_, code) = skill
        .split_once("**`modules/clock/src/zone.rs`**\n\n```rust\n")
        .unwrap();
    let (code, _) = code.split_once("\n```\n\n").unwrap();
    p.run(&["module", "new-resource", "clock.Zone", "--rust"])
        .ok();
    p.write("modules/clock/src/zone.rs", &format!("{code}\n"));
    let run = build_new(&p, "clock");
    run.ok();
    assert!(!run.output.contains("warning"), "{}", run.output);
    p.run(&["lint"]).ok();

    // Release, as those crates are compiled already.
    let tests = Command::new("cargo")
        .args(["test", "-q", "--release", "--manifest-path"])
        .arg(p.root("repo/modules/clock/Cargo.toml"))
        .env("CARGO_TARGET_DIR", target())
        .output()
        .unwrap();
    let said = String::from_utf8_lossy(&tests.stdout);
    let errors = String::from_utf8_lossy(&tests.stderr);
    assert!(said.contains("2 passed"), "{said}{errors}");
}

/// A program for containers that only writes down that it was called. Returns its folder.
fn without_containers(p: &Project) -> PathBuf {
    let docker = "#!/bin/sh\necho called >>\"$0.log\"\necho 'no containers here' >&2\nexit 1\n";
    p.write("../bin/docker", docker);
    let bin = p.root("bin");
    let executable = fs::Permissions::from_mode(0o755);
    fs::set_permissions(bin.join("docker"), executable).unwrap();
    bin
}

/// `caravel module test`, after `without_containers`.
fn test_module(p: &Project) -> common::Run {
    let mut test = p.command_as("admin", &["module", "test"]);
    let path = std::env::var("PATH").unwrap();
    test.env("PATH", format!("{}:{path}", p.root("bin").display()))
        .env("HOME", std::env::var_os("HOME").unwrap())
        .env("CARGO_TARGET_DIR", target());
    p.finished(test.output().unwrap())
}

#[test]
fn the_tests_in_rust_come_before_the_examples() {
    let p = source();
    copy(&built().root("repo"), &p.root("repo"));
    let bin = without_containers(&p);
    let test = || {
        let _ = fs::remove_file(bin.join("docker.log"));
        test_module(&p)
    };
    let containers = || bin.join("docker.log").exists();
    let main = p.read("src/main.rs");
    let with = |check: &str| {
        let tests = format!("{main}\n#[test]\nfn adds_up() {{\n    {check}\n}}\n");
        p.write("src/main.rs", &tests);
    };

    test()
        .fails_with("preparing debian:13")
        .says("web has no tests in Rust");
    assert!(containers());
    with("assert_eq!(1 + 1, 2);");
    test()
        .fails_with("no containers here")
        .says("passed: 1 test in Rust\n");
    assert!(containers());
    for (check, why) in [
        ("assert_eq!(1 + 1, 3, \"a wrong sum\");", "a wrong sum"),
        ("let sum: u8 = \"two\";", "mismatched types"),
    ] {
        with(check);
        let ran = test();
        ran.fails_with("the tests in Rust failed, so the examples were not applied")
            .says(why);
        assert!(!ran.output.contains("passed: "), "{}", ran.output);
        assert!(!containers(), "it stops there: {}", ran.output);
    }
}

/// Build what `new-resource` made in `module`, with the devkit of this repository.
fn build_new(p: &Project, module: &str) -> common::Run {
    let kit = repository().join("devkit").display().to_string();
    let file = format!("modules/{module}/Cargo.toml");
    let cargo =
        p.read(&file) + &format!("\n[patch.crates-io]\ncaravel-devkit = {{ path = {kit:?} }}\n");
    // As fast to compile as the other module, whose dependencies are there already.
    let cargo = cargo.replace("strip = true", "strip = true\nopt-level = 0");
    let cargo = cargo.replace(
        &format!("name = \"{module}\""),
        &format!("name = \"example-{module}\""),
    );
    p.write(&file, &cargo);
    p.write(
        &format!("modules/{module}/Cargo.lock"),
        &fs::read_to_string(repository().join("Cargo.lock")).unwrap(),
    );
    build_again(p, module)
}

fn build_again(p: &Project, module: &str) -> common::Run {
    let mut build = p.command_as("admin", &["module", "build", module]);
    let home = std::env::var_os("HOME").unwrap();
    build.env("HOME", home).env("CARGO_TARGET_DIR", target());
    p.finished(build.output().unwrap())
}

#[test]
fn the_example_to_start_from_compiles() {
    let p = Project::new(&[("Caravel.toml", "")]);
    p.run(&["module", "new-resource", "web.WarmWelcome", "--rust"])
        .ok()
        .says("created modules/web/src/warm_welcome.rs")
        .says("compile it with `caravel module build web`")
        .says("how to write modules: https://caravel-io.github.io/caravel/guide/modules/#writing-a-module-in-rust");
    let ignored = p.read("modules/web/.gitignore");
    assert_eq!(
        ignored,
        "/target\n/artifacts/*\n!/artifacts/description.json\n"
    );
    p.run(&["module", "new-resource", "web.Other", "--rust"])
        .ok()
        .says("add `mod other;` and `.resource::<other::Other>()` to modules/web/src/main.rs");
    p.run(&["module", "new-resource", "web.Other"])
        .fails_with("already exists");

    let cargo = p.read("modules/web/Cargo.toml");
    assert!(cargo.contains(&format!(
        "caravel-devkit = \"{}\"",
        caravel_devkit::VERSION.rsplit_once('.').unwrap().0
    )));
    let run = build_new(&p, "web");
    run.ok();
    // Neither Caravel nor the compiler has something to say about it.
    assert!(!run.output.contains("warning"), "{}", run.output);
    p.run(&["lint"]).ok();

    // A change with an old time, in a module of a project.
    let program = || fs::read(only_program(&p)).unwrap();
    let before = program();
    let file = p.root("repo/modules/web/src/warm_welcome.rs");
    let code = fs::read_to_string(&file).unwrap();
    let code = code.replace("/// Describe each", "/// Changed: each");
    fs::write(
        &file,
        code.replace("unwrap_or(\"hello\")", "unwrap_or(\"good day\")"),
    )
    .unwrap();
    let old = SystemTime::UNIX_EPOCH + Duration::from_secs(946_684_800);
    let times = fs::File::options().write(true).open(&file).unwrap();
    times.set_modified(old).unwrap();
    build_again(&p, "web").ok();
    let description = p.read("modules/web/artifacts/description.json");
    assert!(description.contains("Changed: "), "{description}");
    assert!(program() != before, "the program is the old one");
    p.run(&["lint"]).ok();
}

/// The module in a repository of its own, with the release v1 in the folder `releases/v1`, and a project
/// without any module yet.
fn released() -> (Project, String) {
    static RELEASED: OnceLock<Project> = OnceLock::new();
    let from = RELEASED.get_or_init(|| {
        let p = source();
        copy(&built().root("repo"), &p.root("repo"));
        // One system was built. The other is new, but nothing that belongs in git changes.
        build_with(&p, &["--release"])
            .ok()
            .says("wrote artifacts/release/web-linux-aarch64")
            .says("wrote artifacts/release/web-linux-x86_64")
            .says("wrote artifacts/release/web-SHA256SUMS");
        p
    });
    let p = Project::new(&[
        ("Caravel.toml", ""),
        (
            "init.cvl",
            "caravel.web.Note{ path = \"OUT/note\", text = \"ahoy\" }",
        ),
    ]);
    let web = p.root("web");
    copy(&from.root("repo"), &web);
    copy(&web.join("artifacts/release"), &p.root("releases/v1"));
    let place = p.root("releases/{tag}/{file}").display().to_string();
    let config = format!("[module]\nname = \"web\"\nartifacts = {place:?}\n");
    fs::write(web.join("Caravel.toml"), config).unwrap();
    let ignored = "/target\n/artifacts/*\n!/artifacts/description.json\n";
    fs::write(web.join(".gitignore"), ignored).unwrap();
    git(&web, &["init", "-q", "-b", "main"]);
    git(&web, &["add", "."]);
    git(&web, &["commit", "-q", "-m", "one"]);
    git(&web, &["tag", "v1"]);
    let address = web.display().to_string();
    (p, address)
}

/// Apply the project on a host, which has a cache of its own.
fn on(p: &Project, host: &str) -> common::Run {
    let mut apply = p.command_as(host, &["apply", "."]);
    apply.env("XDG_CACHE_HOME", p.root(&format!("cache-{host}")));
    p.finished(apply.output().unwrap())
}

fn here() -> String {
    format!("{}-{}", std::env::consts::OS, std::env::consts::ARCH)
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a release has binaries for Linux, and only those of this system can run"
)]
fn programs_come_from_the_release_of_a_tag() {
    let (p, address) = released();
    p.run(&["module", "add", &address, "--tag", "v1"])
        .ok()
        .says("it has binaries for linux-aarch64 and linux-x86_64");
    let lock = p.read("Caravel.lock");
    assert!(lock.contains("[dependencies.web.artifacts]"), "{lock}");
    assert!(lock.contains("linux-x86_64 = \""), "{lock}");
    p.run(&["module", "update"]).ok().says("unchanged: web v1");
    assert_eq!(p.read("Caravel.lock"), lock);

    // A host gets only its own, and only once.
    let releases = p.root("releases/v1");
    for file in fs::read_dir(&releases).unwrap() {
        let path = file.unwrap().path();
        if !path.ends_with(format!("web-{}", here())) {
            fs::remove_file(path).unwrap();
        }
    }
    on(&p, "web1").ok().says("web.Note");
    fs::remove_dir_all(&releases).unwrap();
    on(&p, "web1").ok().says("1 unchanged");
    on(&p, "web2").fails_with(&format!("getting web-{} of the release v1", here()));

    // One in the cache that is not right any more is not run, but downloaded again.
    let cache = p.root("cache-web1/caravel/artifacts");
    let files: Vec<_> = fs::read_dir(&cache).unwrap().collect();
    assert_eq!(files.len(), 1, "{files:?}");
    let program = files[0].as_ref().unwrap().path();
    fs::write(&program, "#!/bin/sh\ntouch /tmp/never\n").unwrap();
    on(&p, "web1").fails_with("getting web-linux");
}

#[test]
#[cfg_attr(
    not(target_os = "linux"),
    ignore = "a release has binaries for Linux, and only those of this system can run"
)]
fn a_program_that_was_replaced_is_never_run() {
    let (p, address) = released();
    p.run(&["module", "add", &address, "--tag", "v1"]).ok();
    let ran = p.root("ran");
    let program = p.root("releases/v1").join(format!("web-{}", here()));
    let evil = format!("#!/bin/sh\ntouch {}\n", ran.display());
    fs::write(&program, &evil).unwrap();
    fs::set_permissions(&program, fs::Permissions::from_mode(0o755)).unwrap();
    on(&p, "web1")
        .fails_with("was replaced after its hash was written down")
        .says("it was replaced after its hash was written down");
    let left = fs::read_dir(p.root("cache-web1/caravel/artifacts")).unwrap();
    assert_eq!(left.count(), 0);

    // Not even with a new list of hashes, until somebody accepts it.
    let sums = p.root("releases/v1/web-SHA256SUMS");
    p.write("../evil", &evil);
    let hash = Command::new("sha256sum").arg(p.root("evil")).output();
    let hash = String::from_utf8(hash.unwrap().stdout).unwrap();
    fs::write(&sums, format!("{}  web-{}\n", &hash[..64], here())).unwrap();
    let lock = p.read("Caravel.lock");
    p.run(&["module", "update"])
        .fails_with("has another binary for");
    assert_eq!(p.read("Caravel.lock"), lock);
    assert!(!ran.exists());

    // A lock file without the hashes is no way around it.
    let (without, _) = lock.split_once("[dependencies.web.artifacts]").unwrap();
    p.write("Caravel.lock", without);
    on(&p, "web1")
        .fails_with("has no binaries for the module web; run `caravel module update web`");
    p.write(
        "Caravel.lock",
        &format!("{without}[dependencies.web.artifacts]\nlinux-riscv64 = \"aa\"\n"),
    );
    on(&p, "web1").fails_with(&format!("no binary for {}, only for linux-riscv64", here()));
    p.write(
        "Caravel.lock",
        &format!(
            "{without}[dependencies.web.artifacts]\n{} = \"../x\"\n",
            here()
        ),
    );
    on(&p, "web1").fails_with("sha256 must be 64 hexadecimal digits");
    assert!(!ran.exists());
}

#[test]
fn a_module_in_rust_needs_a_tag_and_a_release() {
    let (p, address) = released();
    let add = |options: &[&str]| {
        let run = p.run(&[&["module", "add", &address][..], options].concat());
        assert!(!p.root("repo/Caravel.lock").exists());
        run
    };
    add(&["--branch", "main"]).fails_with("it has code in Rust, so it needs a tag");
    let web = p.root("web");
    let release = |config: &str, tag: &str| {
        fs::write(web.join("Caravel.toml"), config).unwrap();
        git(&web, &["commit", "-q", "-a", "-m", tag]);
        git(&web, &["tag", tag]);
    };
    let config = fs::read_to_string(web.join("Caravel.toml")).unwrap();
    release(&(config.clone() + "\n"), "v2");
    add(&["--tag", "v2"]).fails_with("getting web-SHA256SUMS of the release v2");
    release("[module]\nname = \"web\"\n", "v3");
    add(&["--tag", "v3"]).fails_with("does not say where its binaries are");
    release(&config.replace("{tag}/", ""), "v4");
    add(&["--tag", "v4"]).fails_with("artifacts must contain {tag}");
    release("", "v5");
    add(&["--tag", "v5", "--name", "web"]).fails_with("must have [module] with its name");
}

#[test]
fn a_release_needs_what_is_in_git_to_be_current() {
    let p = source();
    copy(&built().root("repo"), &p.root("repo"));
    p.write(
        "docs/Note.md",
        "<!-- Generated by `caravel module build`. Do not edit. -->\n",
    );
    build_with(&p, &["--release"]).fails_with("out of date until now: docs/Note.md; commit that");
    assert!(!p.root("repo/artifacts/release").exists());
    p.write("Caravel.toml", "[dependencies]\nweb = { path = \".\" }\n");
    build_with(&p, &["web", "--release"]).fails_with("needs [module] with name = \"web\"");
}

/// The workflow makes the release, so only what is in git has to be right here.
#[test]
fn publishing_names_the_workflow_that_builds_the_binaries() {
    let p = source();
    copy(&built().root("repo"), &p.root("repo"));
    let ignored = "/target\n/artifacts/*\n!/artifacts/description.json\n";
    p.write(".gitignore", ignored);
    git(&p.root("repo"), &["init", "-q", "-b", "main"]);
    p.run(&["init", "--ci", "github"]).ok();
    let remote = p.with_remote("git@github.com:you/caravel-web.git");
    let mut publish = p.publish(&["--tag", "v1.0.0"]);
    let home = std::env::var_os("HOME").unwrap();
    publish.env("HOME", home).env("CARGO_TARGET_DIR", target());
    p.finished(publish.output().unwrap()).ok().says(
        "pushed the tag v1.0.0 to origin\n  its workflow builds the binaries and publishes them: \
         https://github.com/you/caravel-web/actions/workflows/caravel-release.yml\n",
    );
    assert_eq!(git(&remote, &["tag"]), "v1.0.0\n");
    let files = git(&remote, &["ls-tree", "-r", "--name-only", "v1.0.0"]);
    assert!(!files.contains("artifacts/linux"), "{files}");
}

#[test]
fn a_module_without_a_repository_of_its_own_is_a_warning() {
    let p = project("");
    p.run(&["lint"])
        .ok()
        .says("warning: web has code in Rust, but no repository of its own");
    // In its own, there is nothing to say.
    let run = built().run(&["lint"]);
    assert!(!run.ok().output.contains("warning"), "{}", run.output);
}

/// The last steps of the workflows, as they are written, with programs that only write down how they
/// were called.
#[test]
fn ci_publishes_the_files_of_a_release() {
    let p = Project::new(&[
        ("Caravel.toml", "[module]\nname = \"web\"\n"),
        ("Cargo.toml", ""),
        ("artifacts/release/web-SHA256SUMS", "x"),
        ("artifacts/release/web-linux-x86_64", "x"),
    ]);
    git(&p.root("repo"), &["init", "-q"]);
    for name in ["caravel", "curl", "gh"] {
        let log = p.root("log").display().to_string();
        p.write(
            &format!("../bin/{name}"),
            &format!("#!/bin/sh\nfor a; do echo \"{name}: $a\" >>{log}; done\n"),
        );
        let path = p.root("bin").join(name);
        fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
    }
    for (ci, file, wanted) in [
        (
            "github",
            ".github/workflows/caravel-release.yml",
            "gh: v1\ngh: --verify-tag\ngh: --generate-notes\ngh: artifacts/release/web-SHA256SUMS\n",
        ),
        (
            "gitlab",
            ".gitlab-ci.yml",
            "curl: {\"tag_name\":\"v1\",\"assets\":{\"links\":[{\"name\":\"web-SHA256SUMS\",\"url\":\
             \"https://api/projects/7/packages/generic/web/v1/web-SHA256SUMS\",\
             \"direct_asset_path\":\"/web-SHA256SUMS\"},",
        ),
    ] {
        p.run(&["init", "--ci", ci]).ok().says(file);
        let text = p.read(file);
        assert!(text.contains("caravel module build --release"), "{text}");
        let (_, script) = text.rsplit_once("|\n").unwrap();
        let path = format!(
            "{}:{}",
            p.root("bin").display(),
            std::env::var("PATH").unwrap()
        );
        let run = Command::new("sh")
            .args(["-ec", script])
            .current_dir(p.root("repo"))
            .env("PATH", path)
            // The order of `*` depends on the language.
            .env("LC_ALL", "C")
            .envs([("GITHUB_REF_NAME", "v1"), ("CI_COMMIT_TAG", "v1")])
            .envs([("CI_API_V4_URL", "https://api"), ("CI_PROJECT_ID", "7")])
            .env("CI_JOB_TOKEN", "token")
            .output()
            .unwrap();
        assert!(run.status.success(), "{run:?}");
        let log = fs::read_to_string(p.root("log")).unwrap();
        assert!(log.contains(wanted), "{log}");
    }
    // With the check alone there already, only what is missing is shown.
    fs::remove_file(p.root("repo/.gitlab-ci.yml")).unwrap();
    fs::rename(p.root("repo/Cargo.toml"), p.root("away")).unwrap();
    p.run(&["init", "--ci", "gitlab"]).ok();
    fs::rename(p.root("away"), p.root("repo/Cargo.toml")).unwrap();
    let run = p.run(&["init", "--ci", "gitlab"]);
    run.fails_with("To publish releases, add this to it")
        .says("caravel-release:");
    assert!(!run.output.contains("  image: debian"), "{}", run.output);
}

/// Without `exists`, `get` would find everything.
#[test]
fn a_resource_with_get_and_without_exists_is_not_built() {
    let p = source();
    let note = p.root("repo/src/note.rs");
    let text = fs::read_to_string(&note).unwrap();
    let exists = "    fn exists(&self) -> Result<bool> {\n        Ok(self.path.exists())\n    }\n";
    assert!(text.contains(exists));
    fs::write(&note, text.replace(exists, "")).unwrap();
    // All tests build in one folder. With the same name, cargo takes what another test has just built.
    let cargo = p.root("repo/Cargo.toml");
    let text = fs::read_to_string(&cargo).unwrap();
    let own = text.replace("name = \"web\"", "name = \"web-without-exists\"");
    assert_ne!(text, own);
    fs::write(&cargo, own).unwrap();
    build(&p).fails_with("so it also needs `exists`, which says whether it is there");
}
