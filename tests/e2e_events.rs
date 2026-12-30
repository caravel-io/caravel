//! `[events]` in `Caravel.toml`: what runs after every manifest of a project.

mod common;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::{Project, Run};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use serde_json::Value;

const EVENTS: &str = r#"
[events]
on_failure = ["manifests/handle_fail.cvl"]
always = ["manifests/send_report.cvl", "manifests/do_thing.cvl"]
"#;

/// A project whose events write what they were told to `OUT/fail`, `OUT/report` and `OUT/thing`.
fn project(code: &str) -> Project {
    let writes = |name: &str| {
        format!(
            r#"
local failure = caravel.failure
caravel.core.File{{
  path = "OUT/{name}",
  content = if failure then `{{failure.resource or "-"}}|{{failure.at or "-"}}|{{failure.message}}` else "fine",
}}
"#
        )
    };
    let p = Project::new(&[("Caravel.toml", EVENTS), ("init.cvl", code)]);
    p.write("manifests/handle_fail.cvl", &writes("fail"));
    p.write("manifests/send_report.cvl", &writes("report"));
    p.write("manifests/do_thing.cvl", &writes("thing"));
    p
}

/// Each entry of the report, as `status name file`, with `OUT/` left out.
fn entries(p: &Project, run: &Run) -> Vec<String> {
    let all = run.report["resources"].as_array().unwrap().iter();
    let text = |r: &Value, key: &str| r[key].as_str().unwrap().to_string();
    all.map(|r| {
        let name = text(r, "name").replace(&p.expand("OUT/"), "");
        format!("{} {name} {}", text(r, "status"), text(r, "file"))
    })
    .collect()
}

fn error(run: &Run) -> &str {
    run.report["error"].as_str().unwrap_or("")
}

#[test]
fn after_a_run_that_went_well_only_always_runs() {
    let p = project(r#"caravel.core.File{ path = "OUT/main" }"#);
    let run = p.apply();
    run.ok();
    assert_eq!(
        entries(&p, &run),
        [
            "changed main init.cvl",
            "changed report manifests/send_report.cvl",
            "changed thing manifests/do_thing.cvl"
        ]
    );
    assert_eq!(p.out("report"), "fine");
}

#[test]
fn after_a_failure_all_run_in_order_and_know_why() {
    let p = project(
        r#"
local later = caravel.core.Exec{ name = "later", command = "echo x >> OUT/log", on_demand = true }
caravel.core.File{ path = "OUT/main", on_change = later.run }
caravel.core.Exec{ name = "bad", command = "echo broken >&2; false" }
"#,
    );
    let run = p.apply();
    run.fails_with("failed: Exec bad at init.cvl:4: ");
    assert_eq!(
        entries(&p, &run)[2..],
        [
            "failed bad init.cvl",
            "skipped later init.cvl",
            "changed fail manifests/handle_fail.cvl",
            "changed report manifests/send_report.cvl",
            "changed thing manifests/do_thing.cvl"
        ]
    );
    let told = format!("Exec bad|init.cvl:4|{}", error(&run));
    assert!(told.contains("broken"));
    for name in ["fail", "report", "thing"] {
        assert_eq!(p.out(name), told);
    }
    assert_eq!(run.output.matches("failed: ").count(), 1, "{}", run.output);
}

#[test]
fn they_run_after_a_mistake_in_the_code_or_without_a_manifest() {
    for (code, message) in [
        ("local = 1", "init.cvl:1: "),
        ("undefined()", "init.cvl:1: undefined variable 'undefined'"),
        (r#"caravel.core.File{ pth = "/x" }"#, "unknown field `pth`"),
    ] {
        let p = project(code);
        let run = p.apply();
        run.fails_with(message);
        assert!(p.out("fail").contains(message), "{}", p.out("fail"));
        assert_eq!(p.out("report"), p.out("fail"));
        assert_eq!(run.report["status"], "failed");
    }
    let p = project("");
    let run = p.run(&["apply", "hosts/web1.cvl"]);
    run.fails_with("finding hosts/web1.cvl");
    assert!(p.out("fail").contains("finding hosts/web1.cvl"));
    p.remove("init.cvl");
    p.apply().fails_with("there is no init.cvl in .");
    assert!(p.out("fail").contains("there is no init.cvl"));
}

#[test]
fn if_one_fails_the_others_still_run_and_the_first_failure_is_first() {
    let p = project(r#"caravel.core.Exec{ name = "one", command = "false" }"#);
    p.write(
        "manifests/handle_fail.cvl",
        r#"caravel.core.Exec{ name = "two", command = "false" }"#,
    );
    p.write(
        "manifests/send_report.cvl",
        r#"caravel.core.Exec{ name = "three", command = "false" }"#,
    );
    let run = p.apply();
    run.fails_with("failed: Exec three at manifests/send_report.cvl:1");
    let error = error(&run);
    let lines: Vec<&str> = error.lines().collect();
    assert!(lines[0].starts_with("Exec one at init.cvl:1"), "{error}");
    assert!(
        lines[1].starts_with("on_failure failed too: Exec two at "),
        "{error}"
    );
    assert!(
        lines[2].starts_with("always failed too: Exec three at "),
        "{error}"
    );
    assert!(p.out("thing").starts_with("Exec one|"));

    // One that fails after a run that went well makes it a failure.
    p.write("init.cvl", "");
    p.apply()
        .fails_with("failed: Exec three at manifests/send_report.cvl:1");
}

#[test]
fn what_they_queue_runs_and_an_address_used_before_does_no_harm() {
    let p = project(r#"caravel.core.File{ path = "OUT/main", on_change = function() end }"#);
    let reacting = |name: &str| {
        format!(
            r#"
local later = caravel.core.Exec{{ name = "{name}", command = "echo {name} >> OUT/log", on_demand = true }}
caravel.core.File{{ path = "OUT/{name}", on_change = {{ later.run, function() caravel.core.File{{ path = "OUT/{name}2" }} end }} }}
"#
        )
    };
    p.write("manifests/send_report.cvl", &reacting("a"));
    p.write("manifests/do_thing.cvl", &reacting("b"));
    p.apply().ok();
    assert_eq!(p.out("log"), "a\nb\n");
    assert!(p.out_exists("a2") && p.out_exists("b2"));
}

#[test]
fn a_failure_that_was_handled_is_none() {
    let p = project(
        r#"
caravel.try{
  run = function() caravel.core.Exec{ command = "false" } end,
  always = function() end,
  go_on = true,
}
"#,
    );
    p.apply().ok();
    assert!(!p.out_exists("fail"));
    assert_eq!(p.out("report"), "fine");
    // Without `go_on`, first the one in the manifest and then these.
    let code = p.read("init.cvl").replace("go_on = true", "go_on = false");
    p.write("init.cvl", &code);
    p.apply().fails_with("failed: Exec false");
    assert!(p.out("fail").starts_with("Exec false|init.cvl:3|"));
}

#[test]
fn a_mistake_in_them_is_found_before_the_first_change() {
    for (file, code, message) in [
        (
            "handle_fail",
            "undefined()",
            "handle_fail.cvl:1: undefined variable",
        ),
        (
            "send_report",
            "if caravel.failure then print(caravel.failure.mesage) end",
            "failure has no 'mesage'",
        ),
        // There may be no resource, and without a failure there is no message.
        (
            "handle_fail",
            "print(`{caravel.failure.resource}`)",
            "a value in this text is nil",
        ),
        (
            "send_report",
            "print(caravel.failure.message)",
            "send_report.cvl:1: attempt to index nil",
        ),
        (
            "do_thing",
            "if caravel.failure then undefined() end",
            "do_thing.cvl:1: undefined variable",
        ),
    ] {
        let p = project(r#"caravel.core.File{ path = "OUT/main" }"#);
        p.write(&format!("manifests/{file}.cvl"), code);
        p.run(&["validate"]).fails_with(message);
        let run = p.apply();
        run.fails_with(message);
        assert!(!p.out_exists("main"), "{code}");
        // The others are told.
        let other = if file == "do_thing" {
            "report"
        } else {
            "thing"
        };
        assert!(p.out(other).contains(message), "{}", p.out(other));
    }
}

#[test]
fn one_that_is_not_there_stops_a_run_before_it_begins() {
    let p = project(r#"caravel.core.File{ path = "OUT/main" }"#);
    p.remove("manifests/do_thing.cvl");
    for args in [
        &["apply", "."][..],
        &["validate"],
        &["validate", "--no-run"],
    ] {
        p.run(args)
            .fails_with("Caravel.toml: always in [events]: manifest \"manifests/do_thing.cvl\"");
    }
    assert!(!p.out_exists("main") && !p.out_exists("report"));
    for (name, message) in [
        ("../x.cvl", "must be a path below"),
        ("/etc/x.cvl", "must be a path below"),
        ("Caravel.toml", "must end in .cvl"),
    ] {
        p.write(
            "Caravel.toml",
            &format!("[events]\non_failure = [{name:?}]\n"),
        );
        p.apply().fails_with(message);
    }
    p.write("Caravel.toml", "[events]\non_failure = \"a.cvl\"\n");
    p.apply().fails_with("expected a sequence");
}

#[test]
fn code_from_the_command_line_has_no_events() {
    let p = project("");
    p.run(&["apply", "-e", r#"caravel.core.Exec{ command = "false" }"#])
        .fails_with("failed: Exec false");
    assert!(!p.out_exists("fail") && !p.out_exists("report"));
}

#[test]
fn a_check_only_checks_them() {
    let p = project(r#"caravel.core.File{ path = "OUT/none/main" }"#);
    let run = p.check();
    run.fails_with("out/none does not exist")
        .says("would change: File ");
    assert!(entries(&p, &run).contains(&"would_change fail manifests/handle_fail.cvl".to_string()));
    assert!(!p.out_exists("fail") && !p.out_exists("report"));
}

#[test]
fn a_module_cannot_bring_events_along() {
    let p = project(r#"caravel.web.Site{ name = "a" }"#);
    p.write(
        "Caravel.toml",
        "[dependencies]\nweb = { path = \"modules/web\" }\n",
    );
    p.write(
        "modules/web/Caravel.toml",
        "[module]\nname = \"web\"\n[events]\nalways = [\"bad.cvl\"]\non_failure = [\"bad.cvl\"]\n",
    );
    p.write(
        "modules/web/bad.cvl",
        r#"caravel.core.File{ path = "OUT/bad" }"#,
    );
    p.write(
        "modules/web/Site.cvl",
        r#"
--- A site.
export type Params = {
  --- Its name.
  name: string,
}

return function(p: Params)
  caravel.core.Exec{ command = "test -e OUT/works" }
end
"#,
    );
    p.apply().fails_with("failed: Exec test -e");
    std::fs::write(p.root("out/works"), "").unwrap();
    p.apply().ok();
    assert!(!p.out_exists("bad"));
}

#[test]
fn a_run_that_is_stopped_has_no_events() {
    let p = project(r#"caravel.core.Exec{ command = "touch OUT/began; sleep 30" }"#);
    let mut command = p.command_as("admin", &["apply", "."]);
    let child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn();
    let child = child.unwrap();
    let start = Instant::now();
    while !p.out_exists("began") {
        assert!(start.elapsed() < Duration::from_secs(20), "it never began");
        std::thread::sleep(Duration::from_millis(10));
    }
    kill(Pid::from_raw(child.id() as i32), Signal::SIGINT).unwrap();
    let run = p.finished(child.wait_with_output().unwrap());
    run.fails_with("interrupted");
    assert!(!p.out_exists("fail") && !p.out_exists("report"));
}

#[test]
fn a_secret_in_a_mistake_found_before_the_run_does_not_get_out() {
    let p = project("");
    p.secrets(&["web1"], "");
    p.edit(
        "data/web1.cvl",
        r#"return { token = caravel.encrypt("tok-93f1c") }"#,
    )
    .ok();
    // Found by the precheck, which knows the secret, while the events have a session of their own.
    p.write(
        "init.cvl",
        r#"error("the token is " .. require("data/web1").token)"#,
    );
    let run = p.apply();
    run.fails_with("the token is (secret)");
    for text in [&run.output, &p.out("fail"), &run.report.to_string()] {
        assert!(!text.contains("tok-93f1c"), "{text}");
    }
    assert!(p.out("fail").contains("the token is (secret)"));
}

#[test]
fn elsewhere_nothing_has_failed() {
    let p =
        project(r#"caravel.core.File{ path = "OUT/main", content = `{caravel.failure == nil}` }"#);
    p.apply().ok();
    assert_eq!(p.out("main"), "true");
}

#[test]
fn a_project_without_a_manifest_of_its_own_has_its_events_checked() {
    let p = project("");
    p.remove("init.cvl");
    p.run(&["validate"]).ok();
    p.write("manifests/handle_fail.cvl", "undefined()");
    p.run(&["validate"])
        .fails_with("handle_fail.cvl:1: undefined variable");
}
