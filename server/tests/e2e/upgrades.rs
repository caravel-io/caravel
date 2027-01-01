//! Upgrades of hosts, by the button and the command line. That a package is really installed is in `tests/distro/upgrade.sh`, as it takes
//! packages: the program of these tests is from none, and says so.

use super::commands::web::{Fleet, sql};
use super::releases::{Signer, add, release};
use super::*;

fn offer(server: &Server, version: &str) {
    let folder = release(server, version, version, &Signer::test());
    add(server, &folder, &format!("caravel_{version}-1_amd64.deb")).says("added");
}

/// Wait for the first report of web1, with its version.
fn fleet() -> Fleet {
    let fleet = Fleet::of(Server::new());
    wait_for("a report", || {
        fleet.server.show("web1")["version"] != Value::Null
    });
    fleet
}

/// The host says no more what is installed, so the server cannot know that its Caravel is from no package.
fn hide_packages(fleet: &Fleet) {
    let settings = ["config", "set", "server.package_info", "false"];
    fleet.host.run(&settings).ok();
    let runs = || fleet.server.show("web1")["runs"].as_array().unwrap().len();
    let before = runs();
    fleet.host.run(&["agent", "once"]).ok();
    wait_for("another report", || runs() > before);
}

/// The fields of the button beside web1.
fn button(page: &Page) -> Vec<(String, String)> {
    let form = page.text.split("action=\"/hosts/web1/upgrade\">").nth(1);
    let form = form.expect("no button").split("</form>").next().unwrap();
    let fields = form.split("<input type=\"hidden\" name=\"").skip(1);
    let fields = fields.map(|field| {
        let mut parts = field.split('"');
        let name = parts.next().unwrap().to_string();
        (name, parts.nth(1).unwrap().replace("&amp;", "&"))
    });
    fields.collect()
}

#[test]
fn one_click_upgrades_a_host() {
    let fleet = fleet();
    let mut browser = signed_in(&fleet.server, "blackbeard", "admin");
    let page = browser.get("/");
    assert!(!page.text.contains("Upgrade to"), "{}", page.text);
    // An older one than the host has is nothing to upgrade to.
    offer(&fleet.server, "0.5.0");
    assert!(!browser.get("/").text.contains("Upgrade to"));
    offer(&fleet.server, "9.9.9");
    // This machine has a list of packages, without Caravel. So that cannot replace itself.
    assert!(!browser.get("/").text.contains("Upgrade to"));
    hide_packages(&fleet);
    let page = browser.get("/?show=online&q=web");
    // web2 never sent a report, so nothing is known about it.
    assert_eq!(
        page.text.matches("Upgrade to 9.9.9").count(),
        1,
        "{}",
        page.text
    );

    let fields = button(&page);
    let fields: Vec<(&str, &str)> = fields
        .iter()
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    let answer = browser.post("/hosts/web1/upgrade", &fields);
    assert_eq!(answer.status, 303, "{}", answer.text);
    assert_eq!(answer.headers["location"], "/?q=web&show=online&page=1");
    // The same form again is no second command.
    browser.post("/hosts/web1/upgrade", &fields);
    let commands = || -> Value {
        let list = fleet
            .server
            .run(&["command", "list", "--output", "json"])
            .ok();
        serde_json::from_str(&list).unwrap()
    };
    assert_eq!(commands().as_array().unwrap().len(), 1);
    wait_for("the result", || commands()[0]["hosts"]["failed"] == 1);
    let page = browser.get("/");
    assert!(
        page.text.contains("upgrade failed") && page.text.contains("Try again with 9.9.9"),
        "{}",
        page.text
    );
    fleet.server.run(&["audit"]).says("caravel agent upgrade");
}

#[test]
fn only_who_may_run_commands_can_upgrade() {
    let fleet = fleet();
    hide_packages(&fleet);
    offer(&fleet.server, "9.9.9");
    let mut admin = signed_in(&fleet.server, "blackbeard", "admin");
    let fields = button(&admin.get("/"));
    let mut viewer = signed_in(&fleet.server, "calico", "viewer");
    assert!(!viewer.get("/").text.contains("Upgrade to"));
    let with = |change: &str, value: &str| -> Vec<(String, String)> {
        let mut fields = fields.clone();
        for field in fields.iter_mut().filter(|field| field.0 == change) {
            field.1 = value.into();
        }
        fields
    };
    let post = |browser: &mut Browser, fields: &[(String, String)]| {
        let fields: Vec<(&str, &str)> = fields
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        browser.post("/hosts/web1/upgrade", &fields).status
    };
    assert_eq!(post(&mut viewer, &fields), 403);
    // Another host has the name now, or somebody made the form up.
    assert_eq!(post(&mut admin, &with("id", "another")), 409);
    assert_eq!(post(&mut admin, &with("key", "x")), 409);
    assert_eq!(post(&mut admin, &with("token", "x")), 403);
    assert_eq!(
        fleet
            .server
            .run(&["command", "list", "--output", "json"])
            .ok()
            .trim(),
        "[]"
    );
    // Only a search can be in the address that it goes back to.
    let answer = {
        let fields = with("back", "//evil.example/");
        let fields: Vec<(&str, &str)> = fields
            .iter()
            .map(|(a, b)| (a.as_str(), b.as_str()))
            .collect();
        admin.post("/hosts/web1/upgrade", &fields)
    };
    assert_eq!(answer.headers["location"], "/?q=&show=&page=0");
}

#[test]
fn the_command_line_upgrades_too() {
    let fleet = fleet();
    fleet
        .server
        .run(&["hosts", "upgrade", "web1"])
        .fails_with("the server has no versions");
    offer(&fleet.server, "9.9.9");
    fleet
        .server
        .run(&["hosts", "upgrade", "nosuch"])
        .fails_with("there is no host nosuch");
    let commands = || fleet.server.run(&["command", "list"]).ok();
    let upgrade = |args: &[&str]| fleet.server.run(&[&["hosts", "upgrade"], args].concat());
    // This Caravel is from no package, and web2 never said anything.
    let ran = upgrade(&["web*", "--yes"]);
    for said in [
        "none of these hosts can be upgraded",
        "web1: skipped, its Caravel is not from a package",
        "web2: skipped, it has not reported its version yet",
    ] {
        assert!(ran.output.contains(said), "{}", ran.output);
    }
    assert!(!ran.success && !commands().contains("caravel agent upgrade"));

    hide_packages(&fleet);
    upgrade(&["web*"]).fails_with("--yes");
    let ran = upgrade(&["web*", "--yes"]);
    assert!(ran.output.contains("web2: skipped"), "{}", ran.output);
    // The program of the tests is nowhere that a shell looks.
    assert!(ran.output.contains("web1  failed 127"), "{}", ran.output);
    let before = commands();

    let set = |host: &str, version: &str| {
        let text = format!("update hosts set version = '{version}' where name = '{host}'");
        sql(&fleet.server, &text);
    };
    set("web1", "9.9.9");
    for hosts in ["web1", "web*"] {
        upgrade(&[hosts]).says("web1: ok, has 9.9.9 already");
    }
    let ran = upgrade(&["web*", "--output", "json"]).ok();
    let (_, rest) = ran.split_once('{').unwrap();
    let (rest, _) = rest.split_once('}').unwrap();
    let json: Value = serde_json::from_str(&format!("{{{rest}}}")).unwrap();
    assert_eq!(json, serde_json::json!({ "hosts": [], "succeeded": true }));
    set("web2", "0.8.0");
    upgrade(&["web2"]).fails_with("none of these hosts can be upgraded");
    assert_eq!(commands(), before, "nothing more was sent");
}

/// The page can be older than what the host has by now.
#[test]
fn the_button_for_a_host_that_is_up_to_date_sends_nothing() {
    let fleet = fleet();
    hide_packages(&fleet);
    offer(&fleet.server, "9.9.9");
    let mut browser = signed_in(&fleet.server, "blackbeard", "admin");
    let fields = button(&browser.get("/"));
    let fields: Vec<(&str, &str)> = (fields.iter())
        .map(|(a, b)| (a.as_str(), b.as_str()))
        .collect();
    sql(
        &fleet.server,
        "update hosts set version = '9.9.9' where name = 'web1'",
    );
    assert_eq!(browser.post("/hosts/web1/upgrade", &fields).status, 303);
    sql(
        &fleet.server,
        "update hosts set version = '0.8.0' where name = 'web1'",
    );
    let answer = browser.post("/hosts/web1/upgrade", &fields);
    assert_eq!(answer.status, 409);
    assert!(
        answer
            .text
            .contains("it has 0.8.0, which cannot be upgraded from here"),
        "{}",
        answer.text
    );
    fleet
        .server
        .run(&["command", "list", "--output", "json"])
        .says("[]");
}

#[test]
fn only_an_admin_upgrades_the_server() {
    let server = Server::new();
    let mut viewer = signed_in(&server, "calico", "viewer");
    let page = viewer.get("/");
    assert!(page.text.contains("calico") && !page.text.contains("Check for updates"));
    assert!(!page.text.contains("Check for updates"));
    assert_eq!(viewer.get("/updates").status, 403);
    let token = viewer.token();
    for path in ["/updates/check", "/updates/server"] {
        assert_eq!(
            viewer.post(path, &[("token", &token)]).status,
            403,
            "{path}"
        );
    }

    let mut admin = signed_in(&server, "blackbeard", "admin");
    assert!(admin.get("/").text.contains("Check for updates"));
    assert!(
        admin
            .get("/updates")
            .text
            .contains("This server has version")
    );
    // It takes the secret of the form.
    assert_eq!(admin.post("/updates/server", &[("token", "x")]).status, 403);
    // This server does not run by systemd, so nothing could do it.
    let token = admin.token();
    let answer = admin.post("/updates/server", &[("token", &token)]);
    assert_eq!(answer.status, 409);
    assert!(
        answer.text.contains("cannot upgrade itself"),
        "{}",
        answer.text
    );
}

#[test]
fn a_new_version_says_whether_it_works_here() {
    let server = Server::new();
    server
        .run(&["ready"])
        .says(concat!("caravel-server ", env!("CARGO_PKG_VERSION")));
    let db = rusqlite::Connection::open(server.path("data/server.db")).unwrap();
    db.pragma_update(None, "user_version", 9999).unwrap();
    server
        .run(&["ready"])
        .fails_with("the database is of another version");
    server.run(&["upgrade"]).fails_with("this needs root");
}
