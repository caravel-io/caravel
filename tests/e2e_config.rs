//! `caravel config`: changing the settings of a machine.

mod common;

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::process::Command;

use common::{Project, Run};

/// `caravel config` with the settings in `config.toml`, outside the project.
fn config(project: &Project, args: &[&str]) -> Run {
    let file = project.root("etc/config.toml");
    let mut all = vec!["--config", file.to_str().unwrap(), "config"];
    all.extend(args);
    project.run(&all)
}

fn settings(project: &Project) -> String {
    fs::read_to_string(project.root("etc/config.toml")).unwrap()
}

#[test]
fn set_and_unset() {
    let project = Project::new(&[]);
    config(&project, &["set", "interval", "10m"])
        .ok()
        .says("created ");
    let text = settings(&project);
    assert!(text.contains("\ninterval = \"10m\"\n"), "{text}");
    assert!(text.contains("# manifest = "), "{text}");

    // Either of these alone does not fit the other setting yet, which is said and not refused.
    let git = ["source.git", "https://example.org/x.git"];
    config(&project, &["set", "manifest", "/opt/x.cvl"]).ok();
    let wrong = "warning: manifest must be a path in the repository, without a / in front";
    config(&project, &["set", git[0], git[1]]).ok().says(wrong);
    let done = config(&project, &["set", "manifest", "web.cvl"]);
    assert!(
        done.success && !done.output.contains("warning"),
        "{}",
        done.output
    );
    config(&project, &["unset", "source", "manifest"]).ok();
    config(&project, &["set", "manifest", "/opt/x.cvl"]).ok();
    let done = config(&project, &["set", git[0], git[1], "manifest", "web.cvl"]);
    assert!(
        done.success && !done.output.contains("warning"),
        "{}",
        done.output
    );
    assert!(settings(&project).contains("[source]\ngit = \"https://example.org/x.git\"\n"));

    config(&project, &["set", "manifest", "web.cvl"])
        .ok()
        .says("nothing to change");
    config(&project, &["unset", "source"])
        .ok()
        .says("warning: manifest must be an absolute path, unless there is a [source]");
    config(&project, &["unset", "manifest", "interval"]).ok();
    config(&project, &["unset", "interval"])
        .ok()
        .says("nothing to change");
    let text = settings(&project);
    assert!(
        text.lines().all(|l| l.is_empty() || l.starts_with('#')),
        "{text}"
    );
}

#[test]
fn mistakes_change_nothing() {
    let project = Project::new(&[]);
    config(&project, &["set", "interval", "10m"]).ok();
    let before = settings(&project);
    config(&project, &["set", "intervall", "10m"]).fails_with("there is no setting `intervall`");
    config(&project, &["set", "interval", "soon"]).fails_with("nothing was changed");
    config(&project, &["set", "interval"]).fails_with("2 values required");
    config(&project, &["set", "interval", "5m", "manifest"]).fails_with("no value for `manifest`");
    config(&project, &["set", "source", "x"]).fails_with("`source` is a section");
    config(&project, &["unset", "color"]).fails_with("there is no setting `color`");
    assert_eq!(settings(&project), before);
}

/// The file is right, and what is wrong is only what it would be.
#[test]
fn a_change_that_is_refused_does_not_blame_the_file() {
    let project = Project::new(&[]);
    let git = ["set", "source.git", "https://example.org/x.git"];
    config(&project, &git).ok();
    let before = settings(&project);
    let editor = project.root("editor.sh");
    let edit = |code: &str| {
        fs::write(&editor, format!("printf '{code}' > \"$1\"\n")).unwrap();
        config(&project, &["edit"])
    };
    for (run, mistake) in [
        (
            config(&project, &["unset", "source.git"]),
            "missing field `git`",
        ),
        (config(&project, &["set", "interval", "soon"]), "interval"),
        (
            config(&project, &["set", "state_dir", "x"]),
            "state_dir must be an absolute path",
        ),
        (config(&project, &["set", "server.host", "a b"]), "[server]"),
        (edit("[source]\\n"), "missing field `git`"),
        (edit("manifest = \"x.cvl\"\\n"), "manifest must be"),
    ] {
        run.fails_with(mistake);
        run.fails_with("nothing was changed");
        run.fails_with("config.toml would not be right with this change: ");
        assert!(!run.output.contains("reading "), "{}", run.output);
        assert_eq!(settings(&project), before);
    }
    // One that is not right already is another matter.
    let file = project.root("etc/config.toml");
    fs::write(&file, "[source\n").unwrap();
    let run = config(&project, &["set", "interval", "5m"]);
    run.fails_with("config.toml: TOML parse error");
    assert!(!run.output.contains("would not be right"), "{}", run.output);
}

#[test]
fn the_file_keeps_its_mode_and_a_link_stays() {
    let project = Project::new(&[]);
    fs::create_dir_all(project.root("etc")).unwrap();
    let real = project.root("real.toml");
    fs::write(&real, "interval = \"1h\" # slow\n").unwrap();
    fs::set_permissions(&real, fs::Permissions::from_mode(0o600)).unwrap();
    symlink(&real, project.root("etc/config.toml")).unwrap();
    config(&project, &["set", "interval", "2h"])
        .ok()
        .says("changed ");
    assert_eq!(
        fs::read_to_string(&real).unwrap(),
        "interval = \"2h\" # slow\n"
    );
    assert_eq!(
        fs::metadata(&real).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert!(project.root("etc/config.toml").is_symlink());
}

#[test]
fn edit_checks_what_was_saved() {
    let project = Project::new(&[]);
    let editor = project.root("editor.sh");
    fs::write(&editor, "echo 'interval = \"1m\"' >> \"$1\"\n").unwrap();
    config(&project, &["edit"]).ok().says("created ");
    let before = settings(&project);
    assert!(
        before.ends_with("interval = \"1m\"\n") && before.contains("# manifest"),
        "{before}"
    );

    fs::write(&editor, "echo 'interval = nonsense' > \"$1\"\n").unwrap();
    config(&project, &["edit"]).fails_with("nothing was changed");
    assert_eq!(settings(&project), before);

    fs::write(
        &editor,
        "echo '# mine' >> \"$2\"\n"
            .replace("$2", project.root("etc/config.toml").to_str().unwrap())
            + "echo >> \"$1\"\n",
    )
    .unwrap();
    config(&project, &["edit"]).fails_with("changed by someone else");
}

/// The agent refuses a folder or a file that every user can write.
#[test]
fn only_the_owner_can_write_what_it_makes() {
    let project = Project::new(&[]);
    let file = project.root("etc/config.toml");
    let done = Command::new("sh")
        .args(["-c", "umask 0; exec \"$@\"", "sh"])
        .arg(env!("CARGO_BIN_EXE_caravel"))
        .arg("--config")
        .arg(&file)
        .args(["config", "set", "interval", "2h"])
        .status()
        .unwrap();
    assert!(done.success());
    for (path, mode) in [(project.root("etc"), 0o755), (file, 0o644)] {
        let meta = fs::metadata(&path).unwrap();
        assert_eq!(meta.permissions().mode() & 0o777, mode, "{path:?}");
    }
}

#[test]
fn a_command_that_prints_too_much_is_stopped() {
    let project = Project::new(&[("init.cvl", "caravel.core.Exec{ command = \"yes\" }\n")]);
    let small = config(&project, &["set", "max_output", "10kB"]);
    small.fails_with("max_output must be at least 1MB");
    config(&project, &["set", "max_output", "2MB"]).ok();
    let file = project.root("etc/config.toml");
    let run = project.run(&["--config", file.to_str().unwrap(), "apply", "."]);
    run.fails_with("was stopped, as it printed more than 2MB, which is max_output in the settings");
}
