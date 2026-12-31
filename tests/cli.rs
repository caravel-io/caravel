//! The command tree, run as a user would.

use std::fs;
use std::io::Write;
use std::process::{Command, Output};

use tempfile::TempDir;

fn caravel(dir: &TempDir, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_caravel"))
        .args(args)
        .current_dir(dir.path())
        .env("XDG_STATE_HOME", dir.path())
        .output()
        .unwrap()
}

fn stdout(output: &Output) -> String {
    assert!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8_lossy(&output.stdout).into_owned()
}

#[test]
fn facts_all_one_and_custom() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("facts.d")).unwrap();
    fs::write(dir.path().join("facts.d/role.yaml"), "pp_role: web\n").unwrap();
    let with = |args: &[&str]| {
        let mut all = vec!["facts", "--facts-dir", "facts.d"];
        all.extend(args);
        caravel(&dir, &all)
    };
    assert_eq!(stdout(&with(&["pp_role"])), "web\n");
    assert_eq!(stdout(&with(&["pp_role", "--output", "json"])), "\"web\"\n");
    let all = stdout(&with(&[]));
    assert!(
        all.contains("os:\n") && all.contains("pp_role: web\n"),
        "{all}"
    );
    assert!(!with(&["no_such_fact"]).status.success());
}

#[test]
fn a_missing_fact_is_explained_by_a_skipped_file() {
    let dir = TempDir::new().unwrap();
    fs::create_dir(dir.path().join("facts.d")).unwrap();
    fs::write(dir.path().join("facts.d/role.yaml"), "role: [\n").unwrap();
    let errors = |name| {
        let out = caravel(&dir, &["facts", name, "--facts-dir", "facts.d"]);
        String::from_utf8_lossy(&out.stderr).into_owned()
    };
    let missing = errors("role");
    assert!(
        missing.contains("facts.d/role.yaml") && missing.contains("no fact named \"role\""),
        "{missing}"
    );
    // A fact that was found needs no such explanation.
    assert!(!errors("os.id").contains("role.yaml"));
}

#[test]
fn facts_from_several_directories() {
    let dir = TempDir::new().unwrap();
    for (name, text) in [("one", "role: web\nsite: oslo\n"), ("two", "role: db\n")] {
        fs::create_dir(dir.path().join(name)).unwrap();
        fs::write(dir.path().join(name).join("a.yaml"), text).unwrap();
    }
    let args = ["--facts-dir", "one", "--facts-dir", "two"];
    let fact = |name| stdout(&caravel(&dir, &[&["facts", name], &args[..]].concat()));
    assert_eq!(fact("role"), "db\n");
    assert_eq!(fact("site"), "oslo\n");
}

#[test]
fn facts_help_explains_custom_facts() {
    let dir = TempDir::new().unwrap();
    let help = stdout(&caravel(&dir, &["facts", "--help"]));
    assert!(help.contains("CUSTOM FACTS") && help.contains("/etc/caravel/facts.d"));
}

#[test]
fn init_then_validate() {
    let dir = TempDir::new().unwrap();
    let text = stdout(&caravel(&dir, &["init", "new", "--example"]));
    assert!(!text.contains(".gitkeep"), "{text}");
    let attributes = fs::read_to_string(dir.path().join("new/.gitattributes")).unwrap();
    assert!(attributes.contains("*.cvl linguist-language=Luau"));
    // One that is there already is left alone.
    fs::create_dir(dir.path().join("own")).unwrap();
    fs::write(dir.path().join("own/.gitattributes"), "mine").unwrap();
    stdout(&caravel(&dir, &["init", "own"]));
    let own = fs::read_to_string(dir.path().join("own/.gitattributes")).unwrap();
    assert_eq!(own, "mine");
    assert!(dir.path().join("new/data/common.cvl").is_file());
    assert!(dir.path().join("new/files/motd").is_file());
    stdout(&caravel(&dir, &["lint", "new"]));
    stdout(&caravel(&dir, &["fmt", "--check", "new"]));
    let role = "new/manifests/role/example.cvl";
    let plan = stdout(&caravel(&dir, &["apply", role, "--check"]));
    assert!(plan.contains("2 resources: 2 would change in "), "{plan}");
    // A second init must not overwrite anything.
    assert!(!caravel(&dir, &["init", "new"]).status.success());
    let out = caravel(&dir, &["init", "new", "--example"]);
    let error = String::from_utf8_lossy(&out.stderr);
    assert!(error.contains("only for a new project"), "{error}");
}

#[test]
fn init_makes_the_folders_and_git_keeps_them() {
    let dir = TempDir::new().unwrap();
    // What is there already is not touched.
    fs::create_dir_all(dir.path().join("new/files")).unwrap();
    fs::write(dir.path().join("new/files/motd"), "mine").unwrap();
    stdout(&caravel(&dir, &["init", "new"]));
    let new = dir.path().join("new");
    git(&dir, &["init", "-q"]);
    git(&dir, &["add", "new"]);
    let listed = Command::new("git")
        .args(["ls-files"])
        .current_dir(&new)
        .output()
        .unwrap();
    assert_eq!(
        stdout(&listed).lines().collect::<Vec<_>>(),
        [
            ".gitattributes",
            "Caravel.toml",
            "data/.gitkeep",
            "files/motd",
            "manifests/profile/.gitkeep",
            "manifests/role/.gitkeep",
            "templates/.gitkeep",
        ]
    );
    assert_eq!(
        stdout(&caravel(&dir, &["lint", "new"])),
        "no mistakes found in new\n"
    );
}

#[test]
fn validate_finds_mistakes_without_applying() {
    let dir = TempDir::new().unwrap();
    let target = dir.path().join("made");
    let good = format!("caravel.core.File{{ path = {target:?} }}");
    fs::write(dir.path().join("init.cvl"), &good).unwrap();
    stdout(&caravel(&dir, &["lint", "."]));
    assert!(!target.exists());

    // A syntax error in a file nothing requires is still found.
    fs::write(dir.path().join("unused.cvl"), "local = 1").unwrap();
    assert!(!caravel(&dir, &["lint", "."]).status.success());
    fs::remove_file(dir.path().join("unused.cvl")).unwrap();

    fs::write(dir.path().join("init.cvl"), "caravel.core.File{ pth = 1 }").unwrap();
    assert!(!caravel(&dir, &["lint", "."]).status.success());
}

/// Editor plugins in other repositories, such as caravel.nvim, run exactly these.
#[test]
fn editor_plugins_can_get_types_and_docs() {
    let dir = TempDir::new().unwrap();
    let types = stdout(&caravel(&dir, &["editor", "types"]));
    assert!(types.contains("declare caravel"), "{types}");
    let docs = stdout(&caravel(&dir, &["editor", "types", "--docs"]));
    let docs: serde_json::Value = serde_json::from_str(&docs).unwrap();
    assert!(docs.as_object().is_some_and(|d| !d.is_empty()));
}

#[test]
fn skills_are_listed_and_printed() {
    let dir = TempDir::new().unwrap();
    let list = stdout(&caravel(&dir, &["ai", "skill"]));
    for (name, file) in [
        ("manifest", "caravel"),
        ("agent", "caravel-agent"),
        ("module", "caravel-module"),
        ("server", "caravel-server"),
    ] {
        assert!(
            list.contains(&format!("  caravel ai skill {name} ")),
            "{list}"
        );
        let skill = caravel(&dir, &["ai", "skill", name]);
        assert!(skill.status.success());
        let file = format!("skills/{file}/SKILL.md");
        let file = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(file);
        assert_eq!(stdout(&skill), fs::read_to_string(file).unwrap());
    }
    assert!(!caravel(&dir, &["ai", "skill", "other"]).status.success());
}

/// Nobody reads the output: `caravel ... | head`, once `head` has gone.
#[test]
fn closed_output_does_not_end_a_run() {
    let dir = TempDir::new().unwrap();
    let last = dir.path().join("last");
    let code = format!(
        "print('x')\ncaravel.core.Exec{{ command = 'true' }}\n\
         caravel.core.File{{ path = {last:?}, content = 'x\\n' }}"
    );
    fs::write(dir.path().join("site.cvl"), code).unwrap();
    let apply = ["apply", "site.cvl", "--diff", "--report", "r.json"];
    for args in [&apply[..], &["facts"], &["editor", "types"], &["nonsense"]] {
        let (reader, writer) = std::io::pipe().unwrap();
        drop(reader);
        let status = Command::new(env!("CARGO_BIN_EXE_caravel"))
            .args(args)
            .current_dir(dir.path())
            .stdout(writer.try_clone().unwrap())
            .stderr(writer)
            .status()
            .unwrap();
        // A panic exits with 101.
        let expected = if args == ["nonsense"] { 2 } else { 0 };
        assert_eq!(status.code(), Some(expected), "{args:?}");
    }
    assert!(last.exists() && dir.path().join("r.json").exists());
}

/// A git repository that ignores the settings of whoever runs the tests.
fn git(dir: &TempDir, args: &[&str]) -> Output {
    Command::new("git")
        .args(["-c", "user.name=t", "-c", "user.email=t@example.org"])
        .args(args)
        .current_dir(dir.path())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .env(
            "PATH",
            format!(
                "{}:{}",
                std::path::Path::new(env!("CARGO_BIN_EXE_caravel"))
                    .parent()
                    .unwrap()
                    .display(),
                std::env::var("PATH").unwrap()
            ),
        )
        .output()
        .unwrap()
}

fn install_hook(dir: &TempDir, project: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_caravel"))
        .args(["init", "--hook", project])
        .current_dir(dir.path())
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .env("GIT_CONFIG_SYSTEM", "/dev/null")
        .output()
        .unwrap()
}

#[test]
fn the_hook_stops_commits_with_plain_text_secrets() {
    // At the top of the repository, and in a folder whose name needs quoting.
    for project in [".", "it's here/site"] {
        let dir = TempDir::new().unwrap();
        let root = dir.path().join(project);
        fs::create_dir_all(root.join("data")).unwrap();
        let config = "[secrets]\nadmins = { ann = \"age1a\" }\nhosts = { web1 = \"age1b\" }\n";
        fs::write(root.join("Caravel.toml"), config).unwrap();
        // Only works on a host with its own data file, which this machine is not.
        fs::write(
            root.join("init.cvl"),
            "require(\"data/x-\" .. facts.network.hostname)\n",
        )
        .unwrap();
        assert!(!install_hook(&dir, project).status.success(), "no git yet");
        git(&dir, &["init", "-q"]);
        assert!(stdout(&install_hook(&dir, project)).contains("created"));
        assert!(stdout(&install_hook(&dir, project)).contains("already there"));

        let commit = || {
            let out = git(&dir, &["commit", "-qm", "x"]);
            let text = String::from_utf8_lossy(&out.stderr).into_owned();
            (out.status.success(), text)
        };
        git(&dir, &["add", "."]);
        let (ok, text) = commit();
        assert!(ok, "{text}");

        let data = root.join("data/web1.cvl");
        fs::write(&data, "return { p = caravel.encrypt(\"hunter2\") }\n").unwrap();
        git(&dir, &["add", "."]);
        let (ok, text) = commit();
        assert!(!ok && text.contains("not encrypted yet"), "{text}");

        // Fixed on disk, but the plain text is still what would be committed.
        fs::write(&data, "return {}\n").unwrap();
        let (ok, text) = commit();
        assert!(!ok && text.contains("not staged"), "{text}");
        git(&dir, &["add", "."]);
        let (ok, text) = commit();
        assert!(ok, "{text}");
    }
}

#[test]
fn an_existing_or_shared_hook_is_left_alone() {
    let dir = TempDir::new().unwrap();
    fs::write(dir.path().join("Caravel.toml"), "").unwrap();
    fs::write(dir.path().join("init.cvl"), "").unwrap();
    git(&dir, &["init", "-q"]);
    let path = dir.path().join(".git/hooks/pre-commit");
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, "#!/bin/sh\necho mine\n").unwrap();
    let out = install_hook(&dir, ".");
    let text = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success());
    assert!(text.contains("already a pre-commit hook"), "{text}");
    assert!(text.contains("caravel lint"), "{text}");
    assert_eq!(fs::read_to_string(&path).unwrap(), "#!/bin/sh\necho mine\n");

    fs::remove_file(&path).unwrap();
    git(&dir, &["config", "core.hooksPath", "shared"]);
    assert!(!install_hook(&dir, ".").status.success());
    assert!(!dir.path().join("shared").exists() && !path.exists());
}

#[test]
fn verbose_and_json_show_every_resource() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.cvl");
    let code = format!(
        "print('hi')\ncaravel.core.File{{ path = '{}', ensure = 'directory' }}\n",
        dir.path().display()
    );
    std::fs::write(&path, code).unwrap();
    let run = |args: &[&str]| {
        let out = std::process::Command::new(env!("CARGO_BIN_EXE_caravel"))
            .arg("apply")
            .arg(&path)
            .args(args)
            .output()
            .unwrap();
        assert!(out.status.success());
        let text = |bytes| String::from_utf8(bytes).unwrap();
        (text(out.stdout), text(out.stderr))
    };

    let (quiet, _) = run(&[]);
    assert!(!quiet.contains("unchanged: File"), "{quiet}");
    assert!(quiet.contains("1 unchanged, 0 changed in "), "{quiet}");
    assert!(!quiet.contains('\x1b'), "colors in a pipe: {quiet}");
    let (all, _) = run(&["--verbose", "--no-color"]);
    assert!(
        all.contains("unchanged: File ") && all.contains(" at a.cvl:2"),
        "{all}"
    );

    let (json, rest) = run(&["--check", "--output", "json"]);
    let report: serde_json::Value = serde_json::from_str(&json).unwrap();
    assert_eq!(report["resources"][0]["status"], "unchanged");
    assert!(rest.contains("hi"), "{rest}");
}

#[test]
fn init_bare_writes_only_the_config() {
    let dir = TempDir::new().unwrap();
    let names = |folder: &str| {
        let entries = fs::read_dir(dir.path().join(folder)).unwrap();
        let names = entries.map(|e| e.unwrap().file_name().into_string().unwrap());
        let mut names = names.collect::<Vec<_>>();
        names.sort();
        names
    };
    let only = [".gitattributes", "Caravel.toml"];
    stdout(&caravel(&dir, &["init", "plain", "--bare"]));
    assert_eq!(names("plain"), only);
    stdout(&caravel(
        &dir,
        &["init", "mod", "--bare", "--module", "motd"],
    ));
    assert_eq!(names("mod"), only);
    let config = fs::read_to_string(dir.path().join("mod/Caravel.toml")).unwrap();
    assert!(config.contains("name = \"motd\""), "{config}");
    // It changes nothing that is there, and does not go with what adds files.
    assert!(!caravel(&dir, &["init", "plain", "--bare"]).status.success());
    for other in ["--hook", "--yes", "--example"] {
        assert!(
            !caravel(&dir, &["init", "x", "--bare", other])
                .status
                .success()
        );
    }
    assert!(!dir.path().join("x").exists());
}

#[test]
fn init_makes_modules_and_adds_what_is_missing() {
    let dir = TempDir::new().unwrap();
    let read = |name: &str| fs::read_to_string(dir.path().join(name)).unwrap();
    let error = |args: &[&str]| {
        let out = caravel(&dir, args);
        assert!(!out.status.success(), "{args:?}");
        String::from_utf8_lossy(&out.stderr).into_owned()
    };

    // A module, which is empty until it has a resource.
    let text = stdout(&caravel(
        &dir,
        &["init", "caravel-motd", "--module", "motd"],
    ));
    assert!(
        text.ends_with("created caravel-motd/.gitattributes\n"),
        "{text}"
    );
    assert!(read("caravel-motd/Caravel.toml").ends_with("\n[module]\nname = \"motd\"\n"));
    assert!(!dir.path().join("caravel-motd/init.cvl").exists());
    stdout(&caravel(&dir, &["lint", "caravel-motd"]));
    let inside = |args: &[&str]| {
        let mut command = Command::new(env!("CARGO_BIN_EXE_caravel"));
        let out = command
            .args(args)
            .current_dir(dir.path().join("caravel-motd"))
            .output();
        out.unwrap()
    };
    let text = stdout(&inside(&["module", "new-resource", "Banner"]));
    assert!(text.starts_with("created Banner.cvl\n"), "{text}");
    assert!(
        text.ends_with("/guide/modules/#writing-a-module\n"),
        "{text}"
    );
    stdout(&inside(&["module", "build"]));
    let text = stdout(&inside(&["lint"]));
    assert_eq!(text, "no mistakes found in .\n");
    assert!(error(&["init", "x", "--module", "My-Module"]).contains("small letters"));
    assert!(!dir.path().join("x").exists());

    // Manifests that are there already need no starter.
    fs::create_dir(dir.path().join("old")).unwrap();
    fs::write(dir.path().join("old/init.cvl"), "").unwrap();
    stdout(&caravel(&dir, &["init", "old"]));
    assert!(dir.path().join("old/Caravel.toml").exists() && !dir.path().join("old/data").exists());

    // Nothing is made if part of it cannot be.
    assert!(error(&["init", "new", "--hook"]).contains("not in a git repository"));
    assert!(!dir.path().join("new").exists());
    git(&dir, &["init", "-q"]);
    let text = stdout(&caravel(&dir, &["init", "new", "--ci", "github", "--hook"]));
    assert!(
        text.contains("caravel.yml") && text.contains("pre-commit"),
        "{text}"
    );
    let workflow = read(".github/workflows/caravel.yml");
    assert!(workflow.contains("        run: caravel fmt --check new\n"));
    assert!(
        workflow.contains("  caravel validate new --facts new/facts\n")
            && workflow.contains("\non: push\n"),
        "{workflow}"
    );

    // The examples of a module are applied too.
    assert!(!workflow.contains("module test"));
    fs::remove_file(dir.path().join(".github/workflows/caravel.yml")).unwrap();
    stdout(&caravel(&dir, &["init", "caravel-motd", "--ci", "github"]));
    let of_module = read(".github/workflows/caravel.yml");
    assert!(
        of_module.contains("          cd caravel-motd\n")
            && of_module.ends_with("          caravel module test\n"),
        "{of_module}"
    );
    fs::write(dir.path().join(".github/workflows/caravel.yml"), &workflow).unwrap();

    // Later, in a project that exists.
    assert!(error(&["init", "new"]).contains("--ci or --hook"));
    assert!(error(&["init", "new", "--module", "x"]).contains("already"));
    let text = stdout(&caravel(&dir, &["init", "new", "--ci", "gitlab"]));
    assert!(text.contains(".gitlab-ci.yml"), "{text}");
    assert!(read(".gitlab-ci.yml").contains("\n    - caravel fmt --check new\n"));
    let text = stdout(&caravel(&dir, &["init", "new", "--ci", "gitlab"]));
    assert!(text.contains("already there"), "{text}");
    fs::write(dir.path().join(".gitlab-ci.yml"), "mine: 1\n").unwrap();
    assert!(error(&["init", "new", "--ci", "gitlab"]).contains("add this to it"));
    assert_eq!(read(".gitlab-ci.yml"), "mine: 1\n");
    let text = stdout(&caravel(&dir, &["init", "new", "--yes"]));
    assert!(text.contains("nothing to add"), "{text}");

    // --yes takes what fits where the repository is.
    let dir = TempDir::new().unwrap();
    git(&dir, &["init", "-q"]);
    git(
        &dir,
        &["remote", "add", "origin", "git@github.com:me/x.git"],
    );
    let text = stdout(&caravel(&dir, &["init", "--yes"]));
    assert!(
        text.contains("workflows/caravel.yml") && text.contains("pre-commit"),
        "{text}"
    );
}

/// The questions, on a terminal.
#[test]
fn init_asks_about_what_was_left_out() {
    let ask = |dir: &TempDir, args: &[&str], answers: &str| {
        let pty = nix::pty::openpty(None, None).unwrap();
        fs::File::from(pty.master.try_clone().unwrap())
            .write_all(answers.as_bytes())
            .unwrap();
        let out = Command::new(env!("CARGO_BIN_EXE_caravel"))
            .arg("init")
            .args(args)
            .current_dir(dir.path())
            .env("GIT_CONFIG_GLOBAL", "/dev/null")
            .stdin(std::process::Stdio::from(pty.slave))
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned()
            + &String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{text}");
        text
    };
    let dir = TempDir::new().unwrap();
    git(&dir, &["init", "-q"]);
    let text = ask(&dir, &["caravel-my-app"], "\x1b[B\n\n\x1b[A\x1b[A\nn\n");
    // Only the answers stay on the screen.
    assert!(
        text.contains("What are you making? a module to share"),
        "{text}"
    );
    assert!(text.contains("on every push, with GitHub"), "{text}");
    assert!(text.contains("Name of the module (my_app)"), "{text}");
    let config = fs::read_to_string(dir.path().join("caravel-my-app/Caravel.toml")).unwrap();
    assert!(config.contains("name = \"my_app\""), "{config}");
    assert!(dir.path().join(".github/workflows/caravel.yml").exists());
    assert!(!dir.path().join(".git/hooks/pre-commit").exists());

    // Again, in someone's fresh clone: only the hook is missing.
    let text = ask(&dir, &["caravel-my-app"], "\n");
    assert!(
        text.contains("is set up already") && !text.contains("making"),
        "{text}"
    );
    assert!(dir.path().join(".git/hooks/pre-commit").exists());

    // Options answer questions too.
    let dir = TempDir::new().unwrap();
    let text = ask(&dir, &["--ci", "none"], "\n");
    assert!(dir.path().join("files/.gitkeep").exists(), "{text}");
}
