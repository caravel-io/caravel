//! `caravel.try`: what runs after a failure, and what the run is then.

mod common;
use std::process::Stdio;
use std::time::{Duration, Instant};

use common::{Project, Run};
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;

fn project(code: &str) -> Project {
    Project::new(&[("Caravel.toml", ""), ("init.cvl", code)])
}

/// Each entry of the report, as `status type name`, with `OUT/` left out.
fn entries(p: &Project, run: &Run) -> Vec<String> {
    let all = run.report["resources"].as_array().unwrap().iter();
    let text = |r: &serde_json::Value, key: &str| r[key].as_str().unwrap().to_string();
    all.map(|r| {
        let name = text(r, "name").replace(&p.expand("OUT/"), "");
        format!("{} {} {name}", text(r, "status"), text(r, "type"))
    })
    .collect()
}

fn error(run: &Run) -> &str {
    run.report["error"].as_str().unwrap_or("")
}

#[test]
fn after_success_only_always_runs_and_the_manifest_goes_on() {
    let p = project(
        r#"
caravel.try{
  run = function() caravel.core.File{ path = "OUT/run" } end,
  on_failure = function() caravel.core.File{ path = "OUT/on_failure" } end,
  always = function() caravel.core.File{ path = "OUT/always" } end,
}
caravel.core.File{ path = "OUT/after" }
"#,
    );
    let run = p.apply();
    run.ok();
    assert_eq!(
        entries(&p, &run),
        [
            "changed File run",
            "changed File always",
            "changed File after"
        ]
    );
}

#[test]
fn after_a_failure_on_failure_and_always_run_and_the_run_has_failed() {
    let p = project(
        r#"
caravel.try{
  run = function()
    caravel.core.File{ path = "OUT/before" }
    caravel.core.Exec{ name = "storage", command = "echo no disk >&2; exit 3" }
    caravel.core.File{ path = "OUT/not" }
  end,
  on_failure = function(failure)
    caravel.core.File{
      path = "OUT/on_failure",
      content = `{failure.resource or ""}|{failure.at or ""}|{failure.message}`,
    }
  end,
  always = function() caravel.core.File{ path = "OUT/always" } end,
}
caravel.core.File{ path = "OUT/after" }
"#,
    );
    let run = p.apply();
    run.fails_with("failed: Exec storage at init.cvl:5: ");
    assert_eq!(
        entries(&p, &run),
        [
            "changed File before",
            "failed Exec storage",
            "changed File on_failure",
            "changed File always"
        ]
    );
    // Once, and before what came of it.
    assert_eq!(run.output.matches("failed: ").count(), 1, "{}", run.output);
    assert!(
        run.output.find("failed: ").unwrap()
            < run.output.find("OUT/on_failure").unwrap_or(usize::MAX)
    );
    let given = p.out("on_failure");
    assert_eq!(given, format!("Exec storage|init.cvl:5|{}", error(&run)));
    assert!(given.contains("no disk"), "{given}");
    assert_eq!(run.report["status"], "failed");
}

#[test]
fn with_go_on_the_run_is_no_failure_and_the_failure_stays_visible() {
    let p = project(
        r#"
caravel.try{
  run = function()
    caravel.core.Exec{ name = "optional", command = "echo broken >&2; false" }
  end,
  on_failure = function() caravel.core.File{ path = "OUT/on_failure" } end,
  go_on = true,
}
caravel.core.File{ path = "OUT/after" }
"#,
    );
    let run = p.apply();
    run.ok()
        .says("failed: Exec optional at init.cvl:4: ")
        .says("broken")
        .says("2 changed, 1 failed (handled)");
    assert_eq!(run.report["status"], "changed");
    assert!(run.report["error"].is_null());
    assert_eq!(run.counts(), (0, 2, 0, 1, 0));
    // The files are there now, and the status is that of a run without the failure.
    let run = p.apply();
    run.ok().says("1 failed (handled)");
    assert_eq!(run.report["status"], "unchanged");
}

#[test]
fn go_on_works_with_only_always() {
    let p = project(
        r#"
caravel.try{
  run = function() caravel.core.Exec{ command = "false" } end,
  always = function() caravel.core.File{ path = "OUT/always" } end,
  go_on = true,
}
caravel.core.File{ path = "OUT/after" }
"#,
    );
    p.apply().ok();
    assert!(p.out_exists("always") && p.out_exists("after"));
}

#[test]
fn when_on_failure_or_always_fail_all_is_reported_with_the_first_failure_first() {
    let p = project(
        r#"
caravel.try{
  run = function() caravel.core.Exec{ name = "one", command = "false" } end,
  on_failure = function() caravel.core.Exec{ name = "two", command = "false" } end,
  always = function()
    caravel.core.File{ path = "OUT/always" }
    caravel.core.Exec{ name = "three", command = "false" }
  end,
  go_on = true,
}
caravel.core.File{ path = "OUT/after" }
"#,
    );
    let run = p.apply();
    run.fails_with("failed: Exec one at init.cvl:3")
        .says("failed: Exec two at init.cvl:4")
        .says("failed: Exec three at init.cvl:7");
    assert!(p.out_exists("always") && !p.out_exists("after"));
    let error = error(&run);
    let lines: Vec<&str> = error.lines().filter(|l| l.contains(" at ")).collect();
    assert!(lines[0].starts_with("Exec one at "), "{error}");
    assert!(
        lines[1].starts_with("on_failure failed too: Exec two at "),
        "{error}"
    );
    assert!(
        lines[2].starts_with("always failed too: Exec three at "),
        "{error}"
    );
}

#[test]
fn always_alone_can_fail_the_run() {
    let p = project(
        r#"
caravel.try{
  run = function() caravel.core.File{ path = "OUT/run" } end,
  always = function() caravel.core.Exec{ name = "three", command = "false" } end,
  go_on = true,
}
caravel.core.File{ path = "OUT/after" }
"#,
    );
    let run = p.apply();
    run.fails_with("failed: Exec three at init.cvl:4");
    assert!(error(&run).starts_with("Exec three at "));
    assert!(!p.out_exists("after"));
}

#[test]
fn a_block_in_a_block_comes_first_and_the_outer_one_sees_what_stays() {
    let code = |go_on: bool| {
        format!(
            r#"
caravel.try{{
  run = function()
    caravel.try{{
      run = function() caravel.core.Exec{{ name = "deep", command = "false" }} end,
      on_failure = function() caravel.core.File{{ path = "OUT/inner" }} end,
      go_on = {go_on},
    }}
    caravel.core.File{{ path = "OUT/between" }}
  end,
  on_failure = function(failure) caravel.core.File{{ path = "OUT/outer", content = failure.resource }} end,
}}
"#
        )
    };
    let p = project(&code(false));
    let run = p.apply();
    run.fails_with("failed: Exec deep");
    assert_eq!(
        entries(&p, &run),
        [
            "failed Exec deep",
            "changed File inner",
            "changed File outer"
        ]
    );
    assert_eq!(p.out("outer"), "Exec deep");
    assert_eq!(run.output.matches("failed: ").count(), 1, "{}", run.output);

    let p = project(&code(true));
    let run = p.apply();
    run.ok();
    assert_eq!(
        entries(&p, &run),
        [
            "failed Exec deep",
            "changed File inner",
            "changed File between"
        ]
    );
}

#[test]
fn an_error_in_the_code_goes_to_on_failure_too() {
    // `n` is only known in a real run, so this is not found before it.
    let p = project(
        r#"
caravel.try{
  run = function()
    local out = caravel.core.Exec{ command = "echo 7" }
    if out.stdout == "7\n" then
      local t = nil
      print(t.x)
    end
  end,
  on_failure = function(failure)
    caravel.core.File{ path = "OUT/on_failure", content = `{failure.resource == nil} {failure.at or ""}` }
  end,
}
"#,
    );
    let run = p.apply();
    run.fails_with("failed: init.cvl:7: attempt to index nil");
    assert_eq!(p.out("on_failure"), "true init.cvl:7");
    assert_eq!(entries(&p, &run)[1], "failed Code in caravel.try");
}

#[test]
fn code_may_give_up_by_itself() {
    let code = |go_on: bool| {
        format!(
            r#"
caravel.try{{
  run = function() error("this host is too small") end,
  on_failure = function(failure)
    caravel.core.File{{ path = "OUT/on_failure", content = failure.message }}
    error("given up")
  end,
  go_on = {go_on},
}}
"#
        )
    };
    // It is no mistake that is found before the run.
    let p = project(&code(false));
    let run = p.apply();
    run.fails_with("failed: init.cvl:3: this host is too small")
        .says("failed: init.cvl:6: given up");
    assert_eq!(p.out("on_failure"), "init.cvl:3: this host is too small");
    // Another host may be large enough.
    p.run(&["lint"]).ok();
    p.write("web1.json", r#"{ "network": { "hostname": "web1" } }"#);
    p.run(&["validate", "--facts", "web1.json"])
        .fails_with("web1: init.cvl:3: this host is too small");
    // Here the manifest is right, although `on_failure` gives up.
    let p = project(&code(true));
    p.run(&["lint"]).ok();
}

/// An error that was caught is over, so what fails after it is a mistake again, and is found before anything changes.
#[test]
fn a_caught_error_hides_no_mistake() {
    for caught in [
        r#"pcall(function() error("no") end)"#,
        "pcall(assert, false)",
        r#"xpcall(function() error("no") end, function() end)"#,
        r#"coroutine.resume(coroutine.create(function() error("no") end))"#,
    ] {
        let p = project(&format!(
            r#"
caravel.try{{
  run = function()
    caravel.core.File{{ path = "OUT/first" }}
    {caught}
    caravel.core.File{{ path = "OUT/" .. missing }}
  end,
  on_failure = function() end,
}}
"#
        ));
        p.apply().fails_with("undefined variable 'missing'");
        assert!(!p.out_exists("first"), "{caught}");
    }
}

#[test]
fn pcall_hides_no_failure_and_the_code_stops_there() {
    let p = project(
        r#"
caravel.try{
  run = function()
    local fine = pcall(function() caravel.core.Exec{ name = "bad", command = "false" } end)
    if not fine then print("went on") end
    while not fine do pcall(function() caravel.core.File{ path = "OUT/loop" } end) end
  end,
  on_failure = function(failure) caravel.core.File{ path = "OUT/on_failure", content = failure.resource } end,
}
"#,
    );
    let run = p.apply();
    run.fails_with("failed: Exec bad");
    assert!(!run.output.contains("went on"), "{}", run.output);
    assert_eq!(p.out("on_failure"), "Exec bad");

    let p = project(
        r#"
pcall(function()
  caravel.try{
    run = function() caravel.core.Exec{ name = "bad", command = "false" } end,
    always = function() end,
  }
end)
caravel.core.File{ path = "OUT/after" }
"#,
    );
    p.apply().fails_with("failed: Exec bad");
    assert!(!p.out_exists("after"));
}

const MODULE: &str = r#"
--- A site.
export type Params = {
  --- Its name.
  name: string,
  --- Whether it works.
  works: boolean,
}

return function(p: Params)
  caravel.core.File{ path = `OUT/{p.name}` }
  if not p.works then
    caravel.core.Exec{ name = "check", command = "false" }
  end
end
"#;

#[test]
fn a_resource_of_a_module_that_fails_is_left_behind() {
    let p = Project::new(&[
        (
            "Caravel.toml",
            "[dependencies]\nweb = { path = \"modules/web\" }\n",
        ),
        ("modules/web/Site.cvl", MODULE),
        (
            "init.cvl",
            r#"
caravel.try{
  run = function() caravel.web.Site{ name = "a", works = false } end,
  on_failure = function() caravel.web.Site{ name = "b", works = true } end,
  go_on = true,
}
caravel.core.File{ path = "OUT/after" }
"#,
        ),
    ]);
    let run = p.apply();
    run.ok().says("  in web.Site a at init.cvl:3");
    let within = |name: &str| {
        let all = run.report["resources"].as_array().unwrap();
        let found = all
            .iter()
            .find(|r| r["name"].as_str().unwrap().ends_with(name));
        found.unwrap()["within"].clone()
    };
    assert_eq!(within("/b"), serde_json::json!(["web.Site b"]));
    assert!(within("/after").is_null());
}

#[test]
fn a_block_in_a_module_knows_where_it_is() {
    let p = Project::new(&[
        (
            "Caravel.toml",
            "[dependencies]\nweb = { path = \"modules/web\" }\n",
        ),
        (
            "modules/web/Site.cvl",
            r#"
--- A site.
export type Params = {
  --- Its name.
  name: string,
}

return function(p: Params)
  caravel.try{
    run = function() caravel.core.Exec{ name = "check", command = "false" } end,
    on_failure = function() caravel.core.File{ path = "OUT/on_failure" } end,
  }
end
"#,
        ),
        ("init.cvl", r#"caravel.web.Site{ name = "a" }"#),
    ]);
    let run = p.apply();
    run.fails_with("  in web.Site a at init.cvl:1");
    assert!(error(&run).ends_with("  in web.Site a at init.cvl:1"));
    assert_eq!(run.output.matches("failed: ").count(), 1, "{}", run.output);
    assert!(p.out_exists("on_failure"));
}

/// `OUT/conf` changes, something fails, and `OUT/log` says whether the reaction ran.
fn reacting(go_on: bool) -> String {
    format!(
        r#"
local reload = caravel.core.Exec{{ name = "reload", command = "echo x >> OUT/log", on_demand = true }}
caravel.try{{
  run = function()
    caravel.core.File{{ path = "OUT/conf", content = "1", on_change = reload.run }}
    caravel.core.Exec{{ command = "test ! -e OUT/broken" }}
  end,
  always = function() end,
  go_on = {go_on},
}}
"#
    )
}

#[test]
fn what_changed_before_the_failure_is_reacted_to_now_or_in_the_next_run() {
    let p = project(&reacting(true));
    std::fs::write(p.root("out/broken"), "").unwrap();
    p.apply().ok().says("changed: Exec reload");
    p.apply().ok();
    assert_eq!(p.out("log"), "x\n");

    let p = project(&reacting(false));
    std::fs::write(p.root("out/broken"), "").unwrap();
    p.apply().fails_with("skipped: Exec reload");
    assert!(!p.out_exists("log"));
    std::fs::remove_file(p.root("out/broken")).unwrap();
    p.apply().ok();
    assert_eq!(p.out("log"), "x\n");
}

#[test]
fn a_mistake_in_any_part_is_found_before_the_first_change() {
    for (mistake, message) in [
        ("undefined_name()", "undefined variable 'undefined_name'"),
        (r#"caravel.core.File{ pth = "/x" }"#, "unknown field `pth`"),
        (r#"require("manifests/gone")"#, "manifests/gone"),
    ] {
        for part in ["run", "on_failure", "always"] {
            let mut parts = vec![format!("{part} = function() {mistake} end")];
            for other in ["run", "on_failure", "always"]
                .into_iter()
                .filter(|o| *o != part)
            {
                parts.push(format!("{other} = function() end"));
            }
            let p = project(&format!(
                "caravel.core.File{{ path = \"OUT/first\" }}\ncaravel.try{{ {} }}",
                parts.join(", ")
            ));
            p.run(&["lint"]).fails_with(message);
            p.apply().fails_with(message);
            assert!(!p.out_exists("first"), "{part}: {mistake}");
        }
    }
    let p = project(
        "caravel.try{ run = function() end, on_failure = function(failure) print(failure.mesage) end }",
    );
    p.run(&["lint"])
        .fails_with("failure has no 'mesage'; did you mean 'message'?");
    // There is none if the code itself fails.
    let p = project(
        "caravel.try{ run = function() end, on_failure = function(failure) print(`{failure.message}: {failure.resource}`) end }",
    );
    p.run(&["lint"])
        .fails_with("a value in this text is nil: `...: {nil}`");
}

#[test]
fn on_failure_may_write_what_run_was_to_write_or_to_purge() {
    let p = Project::new(&[
        ("Caravel.toml", ""),
        ("files/conf/a", "a"),
        (
            "init.cvl",
            r#"
caravel.try{
  run = function()
    caravel.core.File{ path = "OUT/conf", ensure = "directory", source = "files/conf", purge = true }
    caravel.core.Exec{ command = "false" }
  end,
  on_failure = function()
    caravel.core.File{ path = "OUT/conf/failed", content = "x" }
    caravel.core.File{ path = "OUT/conf/a", content = "b" }
  end,
  go_on = true,
}
"#,
        ),
    ]);
    p.run(&["lint"]).ok();
    p.apply().ok();
    assert_eq!(p.out("conf/failed"), "x");
    // The rule still holds for all else.
    let code = p.read("init.cvl");
    p.write(
        "init.cvl",
        &(code + "caravel.core.File{ path = \"OUT/conf/b\" }\n"),
    );
    p.run(&["lint"]).fails_with("is purged at init.cvl:4");
}

#[test]
fn on_failure_has_a_rule_of_its_own_about_keep() {
    let p = project(
        r#"
local purge = function(keep)
  caravel.core.File{ path = "OUT/conf", ensure = "directory", purge = true, keep = keep }
end
caravel.try{
  run = function()
    purge({ "a" })
    caravel.core.Exec{ command = "false" }
  end,
  on_failure = function()
    purge({ "b" })
    caravel.core.File{ path = "OUT/conf/b", content = "x" }
  end,
  go_on = true,
}
"#,
    );
    p.run(&["lint"]).ok();
    p.apply().ok();
    assert_eq!(p.out("conf/b"), "x");
    // What comes after it counts for both.
    let code = p.read("init.cvl");
    p.write(
        "init.cvl",
        &(code + "caravel.core.File{ path = \"OUT/conf/b\" }\n"),
    );
    p.run(&["lint"]).fails_with("is purged at init.cvl:3");
}

#[test]
fn a_check_runs_on_failure_only_if_something_fails_in_it() {
    let p = project(
        r#"
caravel.try{
  run = function()
    caravel.core.Exec{ command = "false" }
  end,
  on_failure = function() caravel.core.File{ path = "OUT/on_failure" } end,
}
"#,
    );
    let run = p.check();
    run.ok();
    assert_eq!(entries(&p, &run), ["would_change Exec false"]);

    let p = project(
        r#"
caravel.try{
  run = function() caravel.core.File{ path = "OUT/none/file" } end,
  on_failure = function() caravel.core.File{ path = "OUT/on_failure" } end,
}
"#,
    );
    let run = p.check();
    run.fails_with("out/none does not exist");
    assert_eq!(entries(&p, &run)[1], "would_change File on_failure");
    assert!(!p.out_exists("on_failure"));
}

#[test]
fn what_a_check_cannot_know_is_not_handled() {
    let p = project(
        r#"
caravel.try{
  run = function()
    local made = caravel.core.Exec{ command = "echo 1" }
    print(made.exit_code + 1)
  end,
  on_failure = function() caravel.core.File{ path = "OUT/on_failure" } end,
  always = function() caravel.core.File{ path = "OUT/always" } end,
}
"#,
    );
    let run = p.check();
    run.fails_with("which may be the only reason");
    let all = entries(&p, &run);
    assert!(
        all.contains(&"would_change File always".to_string()),
        "{all:?}"
    );
    assert!(
        !all.contains(&"would_change File on_failure".to_string()),
        "{all:?}"
    );
}

#[test]
fn a_run_that_is_stopped_handles_nothing() {
    let p = project(
        r#"
caravel.try{
  run = function() caravel.core.Exec{ command = "touch OUT/began; sleep 30" } end,
  on_failure = function() caravel.core.File{ path = "OUT/on_failure" } end,
  always = function() caravel.core.File{ path = "OUT/always" } end,
  go_on = true,
}
"#,
    );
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
    assert_eq!(entries(&p, &run).len(), 1);
    assert!(!p.out_exists("on_failure") && !p.out_exists("always"));
}

#[test]
fn a_secret_does_not_get_out_through_the_failure() {
    let p = project("");
    p.secrets(&["web1"], "");
    p.edit(
        "data/web1.cvl",
        r#"return { token = caravel.encrypt("tok-93f1c") }"#,
    )
    .ok();
    p.write(
        "init.cvl",
        r#"
local token = require("data/web1").unseal().token
caravel.try{
  run = function() caravel.core.File{ path = `OUT/{token}/x/y` } end,
  on_failure = function(failure)
    print(failure.message)
    caravel.core.File{ path = "OUT/on_failure", content = caravel.json.encode({ why = failure.message }), mode = "0600" }
  end,
}
"#,
    );
    let run = p.run(&["apply", ".", "--diff"]);
    run.fails_with("(secret)");
    let kept = p.out("on_failure");
    assert!(kept.contains("(secret)"), "{kept}");
    for text in [&run.output, &kept, &run.report.to_string()] {
        assert!(!text.contains("tok-93f1c"), "{text}");
    }
    // It counts as a secret, so there is no diff of it, and the report still says what failed.
    assert!(!run.output.contains("+{\"why\""), "{}", run.output);
    assert!(error(&run).starts_with("File "), "{}", error(&run));
}

#[test]
fn mistakes_in_the_block_itself_are_said() {
    for (code, message) in [
        ("caravel.try()", "caravel.try takes a table"),
        ("caravel.try{ function() end }", "takes named parameters"),
        ("caravel.try{ always = function() end }", "needs `run`"),
        (
            "caravel.try{ run = function() end }",
            "needs `on_failure` or `always`",
        ),
        (
            "caravel.try{ run = 1, always = print }",
            "needs a function as `run`",
        ),
        (
            "caravel.try{ run = print, always = print, go_on = 1 }",
            "needs true or false as `go_on`",
        ),
        (
            "caravel.try{ run = print, on_failur = print }",
            "no parameter 'on_failur'; did you mean 'on_failure'?",
        ),
        (
            "caravel.try{ run = print, on_failure = function(failure) print(`{failure}`) end }",
            "a value in this text is a table: `{table}`; use `failure.message`",
        ),
    ] {
        project(code).run(&["lint"]).fails_with(message);
    }
}

#[test]
fn earlier_runs_show_what_was_handled() {
    let p = project(
        r#"
caravel.try{
  run = function() caravel.core.Exec{ name = "optional", command = "echo broken >&2; false" } end,
  always = function() end,
  go_on = true,
}
"#,
    );
    p.apply().ok();
    p.run(&["reports"])
        .ok()
        .says("unchanged, 1 failed (handled)");
    let id = p.run(&["reports", "--output", "json"]);
    let list: serde_json::Value = serde_json::from_str(&id.output).unwrap();
    let id = list[0]["run_id"].as_str().unwrap();
    p.run(&["reports", id])
        .ok()
        .says("failed: Exec optional: ")
        .says("broken")
        .says("1 failed (handled)");
}
