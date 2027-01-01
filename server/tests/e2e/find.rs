//! The search of the web GUI. What happens in the browser was tried by hand; here is what the server says to it.

use super::*;

fn ask(browser: &mut Browser, q: &str) -> Value {
    let q: String = q.bytes().map(|b| format!("%{b:02x}")).collect();
    let page = browser.get(&format!("/find/hosts?q={q}"));
    assert_eq!(page.status, 200, "{}", page.text);
    serde_json::from_str(&page.text).unwrap()
}

/// Three hosts, whose facts are in the database as if they had reported them.
fn fleet() -> Server {
    let server = Server::new();
    let db = rusqlite::Connection::open(server.path("data/server.db")).unwrap();
    for (n, name, facts) in [
        (
            1,
            "web1",
            r#"{"os": {"version_major": "10"}, "network": {"ip": "1.2.3.4"}, "users": ["blackbeard"]}"#,
        ),
        (
            2,
            "web2",
            r#"{"os": {"version_major": "13"}, "network": {"ip": "1.2.3.5"}, "cpus": 8, "odd name": 1, "hidden": "a\u202eb"}"#,
        ),
        (3, "db1", "null"),
    ] {
        let add =
            "insert into hosts (id, name, state, key, address, asked_at, joined_at, seen_at, facts)
                   values (?1, ?2, 'joined', ?1, '', 1, 1, 1, ?3)";
        db.execute(add, rusqlite::params![format!("id{n}"), name, facts])
            .unwrap();
    }
    server
}

/// Each example of the docs finds one of these two hosts, and not both, or it would not show anything.
#[test]
fn the_expressions_in_the_docs_work() {
    let server = Server::new();
    let db = rusqlite::Connection::open(server.path("data/server.db")).unwrap();
    let debian = json!({
        "os": {"id": "debian", "family": "debian", "version_major": "13", "pretty_name": "Debian GNU/Linux 13 (trixie)"},
        "cpu": {"logical_cores": 2}, "memory": {"total_bytes": 4_000_000_000_u64}, "network": {"domain": "example.net"},
        "caravel": {"version": "0.9.0", "manifest": "manifests/role/web.cvl"}, "mounts": {"/srv": {}}, "pp_role": "web",
    });
    let rocky = json!({
        "os": {"id": "rocky", "family": "redhat", "version_major": "9", "pretty_name": "Rocky Linux 9.6 (Blue Onyx)"},
        "cpu": {"logical_cores": 16}, "memory": {"total_bytes": 4_000_000_000_u64}, "network": {"domain": "example.org"},
        "caravel": {"version": "0.8.0", "manifest": null}, "mounts": {}, "pp_role": "database",
    });
    for (name, facts) in [("web1", debian), ("db1", rocky)] {
        let add =
            "insert into hosts (id, name, state, key, address, asked_at, joined_at, seen_at, facts)
                   values (?1, ?1, 'joined', ?1, '', 1, 1, 1, ?2)";
        db.execute(add, [name, &facts.to_string()]).unwrap();
    }
    let mut browser = signed_in(&server, "calico", "viewer");
    let page = include_str!("../../../docs/src/server/web.md");
    let (_, table) = page
        .split_once("| Expression | Hosts that it finds |\n|---|---|\n")
        .unwrap();
    let rows: Vec<&str> = table
        .lines()
        .take_while(|line| line.starts_with('|'))
        .collect();
    assert!(rows.len() >= 10, "{rows:?}");
    for row in rows {
        let q = row.split('`').nth(1).unwrap().replace("\\|", "|");
        let found = ask(&mut browser, &q);
        assert_eq!(found["problem"], Value::Null, "{q}");
        assert_eq!(found["hosts"].as_array().unwrap().len(), 1, "{q}: {found}");
    }
}

#[test]
fn an_expression_finds_hosts_by_their_facts() {
    let server = fleet();
    let mut browser = signed_in(&server, "calico", "viewer");
    for (q, hosts) in [
        (
            r#"os.version_major == "10" && network.ip == "1.2.3.4""#,
            vec!["web1"],
        ),
        (
            r#"os.version_major == "10" || cpus > 4"#,
            vec!["web1", "web2"],
        ),
        (r#"network.ip.startsWith("1.2.")"#, vec!["web1", "web2"]),
        (r#""blackbeard" in users"#, vec!["web1"]),
        (r#"users.exists(u, u.startsWith("bl"))"#, vec!["web1"]),
        (
            r#"["web1", "blackbeard"].exists_one(n, n in users)"#,
            vec!["web1"],
        ),
        ("cpus + 1u == 9", vec!["web2"]),
        // A fact that no host has, a comparison that makes no sense, and something that is not true or false.
        (r#"os.nosuch == "10""#, vec![]),
        ("os.version_major == 10", vec![]),
        ("cpus", vec![]),
    ] {
        let found = ask(&mut browser, q);
        let mut names: Vec<&str> = found["hosts"]
            .as_array()
            .unwrap()
            .iter()
            .map(|n| n.as_str().unwrap())
            .collect();
        names.sort();
        assert_eq!(names, hosts, "{q}: {found}");
        assert_eq!(found["problem"], Value::Null, "{q}");
    }
    for (q, why) in [
        ("os.version_major ==".to_string(), "not complete"),
        ("(".repeat(900), "too many brackets"),
        ("1 == 1 ".repeat(200), "too long"),
    ] {
        let found = ask(&mut browser, &q);
        assert!(found["problem"].as_str().unwrap().contains(why), "{found}");
        assert_eq!(found["hosts"], serde_json::json!([]));
    }
    // Whatever somebody types, the server goes on. Each of these is as deep as its length allows.
    let parts = [
        "!",
        "-",
        "[",
        "{1:",
        "a.",
        "a?a:",
        "1+",
        "true&&",
        "true||",
        "a[",
        "f(",
        "[1].all(x,",
        "\"",
        "\\",
        "'",
        "1==",
        "x.has(",
        "a[1]",
        "a in ",
        "(1)+",
    ];
    for part in parts {
        for end in ["", "1", "true"] {
            ask(
                &mut browser,
                &format!("{}{end}", part.repeat(990 / part.len())),
            );
        }
    }
    for open in ["(", "[", "!(", "-(", "f(", "a[", "[1].all(x,"] {
        let close = if open.ends_with('[') { "]" } else { ")" };
        ask(
            &mut browser,
            &format!("{}true{}", open.repeat(30), close.repeat(30)),
        );
    }
    // Without a script, the page itself has the answer.
    let page = browser.get("/?q=cpus%20%3E%204").text;
    assert!(
        page.contains(">web2</a>") && !page.contains(">web1</a>"),
        "{page}"
    );
}

#[test]
fn an_expression_cannot_keep_the_server_busy() {
    let server = fleet();
    let mut browser = signed_in(&server, "calico", "viewer");
    let list = format!("[{}]", vec!["1"; 40].join(","));
    let q = (0..7).fold("true".to_string(), |inner, n| {
        format!("{list}.all(x{n}, {inner})")
    });
    let begun = Instant::now();
    let found = ask(&mut browser, &q);
    assert_eq!(
        found["problem"], "this expression takes too long",
        "{found}"
    );
    assert!(
        begun.elapsed() < Duration::from_secs(10),
        "{:?}",
        begun.elapsed()
    );
}

/// Was a bug: the time was limited, but not the memory, so that one viewer could end the server.
#[test]
fn an_expression_cannot_take_all_memory() {
    let server = fleet();
    let mut browser = signed_in(&server, "calico", "viewer");
    let text = r#"["xxxxxxxxxxxxxxxx"]"#;
    let nested = |part: &str| {
        let names = ["b", "c", "d", "e", "f", "g", "h", "i", "j", "k", "l", "m"];
        let mut before = "a";
        let mut q = format!("{text}.exists(a, ");
        for name in names {
            q += &format!("[{}].exists({name}, ", part.replace('_', before));
            before = name;
        }
        format!("{q}{before} == {before}{}", ")".repeat(names.len() + 1))
    };
    for (q, why) in [
        (
            format!("{text}{} == []", ".map(a, a + a)".repeat(27)),
            "map and filter",
        ),
        ("users.filter(u, true) == []".into(), "map and filter"),
        (
            r#"users + users == ["blackbeard"]"#.into(),
            "only for numbers",
        ),
        (nested("_ + _ + _ + _ + _ + _ + _ + _"), "need a fact"),
        (nested("[_, _, _, _, _, _, _, _]"), "need a fact"),
        ("[users].exists(a, true)".into(), "need a fact"),
        ("size(users.map(u, 1)) > 0".into(), "map and filter"),
    ] {
        let begun = Instant::now();
        let found = ask(&mut browser, &q);
        assert!(
            found["problem"].as_str().is_some_and(|p| p.contains(why)),
            "{q}: {found}"
        );
        assert!(
            begun.elapsed() < Duration::from_secs(1),
            "{q}: {:?}",
            begun.elapsed()
        );
        // The page without scripts has the same limits.
        let q: String = q.bytes().map(|b| format!("%{b:02x}")).collect();
        let page = browser.get(&format!("/?q={q}"));
        assert!(
            page.status == 200 && page.text.contains(why),
            "{}",
            page.text
        );
    }
}

#[test]
fn suggestions_are_the_facts_that_hosts_have() {
    let server = fleet();
    let mut browser = signed_in(&server, "calico", "viewer");
    let facts: Value = serde_json::from_str(&browser.get("/find/facts").text).unwrap();
    let names: Vec<&String> = facts.as_object().unwrap().keys().collect();
    assert_eq!(names, ["cpus", "hidden", "network.ip", "os.version_major"]);
    // It could look like another value.
    assert_eq!(facts["hidden"]["values"], serde_json::json!([]));
    assert_eq!(
        facts["cpus"],
        serde_json::json!({"kind": "number", "values": ["8"]})
    );
    assert_eq!(
        facts["os.version_major"]["values"],
        serde_json::json!(["\"10\"", "\"13\""])
    );
    let list: Value = serde_json::from_str(&browser.get("/find/list").text).unwrap();
    assert_eq!(list["hosts"].as_array().unwrap().len(), 3);
    assert_eq!(list["hosts"][0]["offline"], true);
    // Only for who is signed in.
    for path in ["/find/list", "/find/facts", "/find/hosts?q=1"] {
        assert_eq!(Browser::new(&server).get(path).status, 303, "{path}");
    }
}

/// Runs `hosts.js` with node, on the list that the server gives it, and prints what it shows for each search: whether commands can be run on
/// these hosts, and their names.
const WITH_SCRIPT: &str = r#"
import { readFileSync } from "node:fs";
globalThis.customElements = { define: (name, made) => { globalThis.List = made; } };
globalThis.document = { getElementById: () => null };
await import("./hosts.js");
const { hosts, facts, searches } = JSON.parse(readFileSync("given.json", "utf8"));
const shown = searches.map((q) => {
  const list = new List();
  Object.assign(list, { hosts, facts, q, show: "" });
  return [list.isSure, list.found.map((h) => h.name)];
});
console.log(JSON.stringify(shown));
"#;

/// Commands go to every host in the list, so a search finds the same ones with the script and without it, and none by a guess.
#[test]
fn a_search_finds_the_same_hosts_with_and_without_the_script() {
    let server = Server::new();
    let names = [
        "wweb1",
        "web12",
        "web1",
        "web2",
        "web21",
        "webdb1",
        "wxexbx1x",
        "db1",
        "mail-1.example.org",
        "aweb1",
    ];
    let mut database = rusqlite::Connection::open(server.path("data/server.db")).unwrap();
    database.busy_timeout(Duration::from_secs(10)).unwrap();
    let t = database.transaction().unwrap();
    for (n, name) in names.iter().enumerate() {
        let system = (*name != "db1").then_some(if n % 2 == 0 { "Debian 13" } else { "Rocky 10" });
        t.execute(
            "insert into hosts (id, name, state, key, address, asked_at, joined_at, seen_at, system)
             values (?1, ?2, 'joined', ?1, '', 1, 1, 1, ?3)",
            rusqlite::params![format!("id{n}"), name, system],
        )
        .unwrap();
    }
    t.commit().unwrap();
    let mut all: Vec<&str> = names.to_vec();
    all.sort();
    let searches: [(&str, Vec<&str>); 16] = [
        ("", all.clone()),
        ("web1", vec!["web1", "web12", "aweb1", "wweb1"]),
        (" WEB1 ", vec!["web1", "web12", "aweb1", "wweb1"]),
        (
            "web",
            vec!["web1", "web12", "web2", "web21", "webdb1", "aweb1", "wweb1"],
        ),
        ("eb1", vec!["aweb1", "web1", "web12", "wweb1"]),
        ("web21", vec!["web21"]),
        ("web3", vec![]),
        ("wbe1", vec![]),
        ("web1 deb", vec![]),
        ("we b1", vec![]),
        (
            "b1",
            vec!["aweb1", "db1", "web1", "web12", "webdb1", "wweb1"],
        ),
        ("rocky", vec!["aweb1", "web12", "web2", "webdb1"]),
        ("l-1.EX", vec!["mail-1.example.org"]),
        ("-", vec!["mail-1.example.org"]),
        (".*", vec![]),
        ("os.na", vec![]),
    ];

    let mut browser = signed_in(&server, "blackbeard", "admin");
    for (q, wanted) in &searches {
        let q = q.replace(' ', "+");
        let page = browser.get(&format!("/?q={q}")).text;
        let found: Vec<&str> = (page.split("<tr><th><a href=\"/hosts/").skip(1))
            .map(|rest| rest.split('"').next().unwrap())
            .collect();
        assert_eq!(&found, wanted, "{q:?} without the script");
        // And these are the ones that a command is for.
        let form = page.split("name=\"hosts\" value=\"").nth(1);
        let chosen = form.map(|rest| rest.split('"').next().unwrap());
        let wanted = match wanted.len() {
            0 => None,
            n if n == all.len() => Some("*".to_string()),
            _ => Some(wanted.join(",")),
        };
        assert_eq!(chosen, wanted.as_deref(), "{q:?}");
    }

    let dir = tempfile::tempdir().unwrap();
    let list: Value = serde_json::from_str(&browser.get("/find/list").text).unwrap();
    let given = serde_json::json!({
        "hosts": list["hosts"],
        "facts": { "os.name": { "values": [] } },
        "searches": searches.iter().map(|(q, _)| q).collect::<Vec<_>>(),
    });
    for (name, text) in [
        ("package.json", "{ \"type\": \"module\" }"),
        (
            "lit.js",
            "export class LitElement {}\nexport const html = () => null, nothing = null;\n",
        ),
        ("hosts.js", include_str!("../../src/web/hosts.js")),
        ("run.js", WITH_SCRIPT),
        ("given.json", &given.to_string()),
    ] {
        fs::write(dir.path().join(name), text).unwrap();
    }
    let Some(shown) = node(dir.path()) else {
        return;
    };
    let shown: Vec<(bool, Vec<String>)> = serde_json::from_value(shown).unwrap();
    assert_eq!(shown.len(), searches.len());
    for ((q, wanted), (is_sure, found)) in searches.iter().zip(shown) {
        // While somebody writes the name of a fact, all hosts stay there, and no command can go to them.
        if *q == "os.na" {
            assert!(!is_sure && found.len() == all.len(), "{found:?}");
            continue;
        }
        assert_eq!(&found, wanted, "{q:?} with the script");
        assert!(is_sure || wanted.is_empty(), "{q:?}");
    }
}

/// A change of a library has to be meant: its version is in the table of `SERVER_SECURITY.md`, with this hash.
#[test]
fn the_libraries_are_those_that_were_checked() {
    let table = include_str!("../../../docs/dev/SERVER_SECURITY.md");
    let libraries = [("lit.js", include_str!("../../src/web/vendor/lit.js"))];
    for (name, file) in libraries {
        let hash = hex::encode(Sha256::digest(file));
        let line = table
            .lines()
            .find(|line| line.contains(&format!("`{name}`")))
            .unwrap();
        assert!(line.contains(&hash), "{name}: {hash}");
        assert!(
            !file.contains("eval(") && !file.contains("new Function"),
            "{name}"
        );
    }
}

#[test]
fn the_logbook_is_searched_by_word_and_kind() {
    let server = Server::new();
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    server.run(&["psk", "rotate"]).ok();
    server
        .run(&["tokens", "add", "laptop", "--user", "blackbeard", "--facts"])
        .ok();
    let rows = |page: &str| page.matches("<tr><td ").count();
    let all = blackbeard.get("/audit").text;
    assert!(
        all.contains("rotate psk") && all.contains("add token") && all.contains("sign in")
            || all.contains("set password"),
        "{all}"
    );
    let of_server = blackbeard.get("/audit?kind=server").text;
    assert!(
        of_server.contains("rotate psk") && !of_server.contains("add token blackbeard/laptop"),
        "{of_server}"
    );
    assert!(
        of_server.contains("kind=server\" aria-current"),
        "{of_server}"
    );
    // Only hosts that come and go, and not what is done to the key.
    Host::new().enroll(&server, "web1").ok();
    let enrollment = blackbeard.get("/audit?kind=enrollment").text;
    assert_eq!(rows(&enrollment), 1, "{enrollment}");
    assert!(
        enrollment.contains("web1") && enrollment.contains("join"),
        "{enrollment}"
    );
    // Every word has to be there, in any order and case.
    assert_eq!(rows(&blackbeard.get("/audit?q=LAPTOP+token").text), 1);
    assert_eq!(rows(&blackbeard.get("/audit?q=laptop+psk").text), 0);
    assert_eq!(
        rows(&blackbeard.get("/audit?q=laptop&kind=enrollment").text),
        0
    );
    // Nothing in a search is SQL, a pattern or HTML.
    for q in [
        "%25",
        "_",
        "'+or+1=1+--",
        "%22%3E%3Cscript%3Ealert(1)%3C/script%3E",
    ] {
        let page = blackbeard.get(&format!("/audit?q={q}"));
        assert_eq!(
            (page.status, rows(&page.text)),
            (200, 0),
            "{q}: {}",
            page.text
        );
        assert!(!page.text.contains("<script>alert"), "{}", page.text);
    }
    assert_eq!(rows(&blackbeard.get("/audit?kind=x").text), rows(&all) + 1);
}

#[test]
fn everything_that_happens_is_in_the_logbook() {
    let server = Server::new();
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    let (web1, web2) = (Host::new(), Host::new());
    web1.enroll(&server, "web1").ok();
    let print = server.fingerprint();
    for _ in 0..2 {
        web2.enroll_with(&server, "web2", &["--fingerprint", &print]);
    }
    let log = || server.run(&["audit", "--lines", "500"]).ok();
    for entry in [
        "caravel-server, service: start server 0.",
        "web1, pre-shared key, from 127.0.0.1: join, fingerprint ",
        "web2, from 127.0.0.1: ask to join, fingerprint ",
    ] {
        assert!(log().contains(entry), "{entry}: {}", log());
    }
    // Asking again is nothing new.
    assert_eq!(log().matches("ask to join").count(), 1);

    // People type passwords in the wrong field.
    let mut stranger = Browser::new(&server);
    for name in ["blackbeard", "HUNTER2"] {
        let form = [("name", name), ("password", "wrong")];
        assert_ne!(stranger.post("/sign-in", &form).status, 303);
    }
    let token = blackbeard.token();
    blackbeard.post("/sign-out", &[("token", &token)]);
    let log = log();
    for entry in [
        "blackbeard, web, from 127.0.0.1: fail to sign in, wrong password",
        "an unknown name, web, from 127.0.0.1: fail to sign in",
        "blackbeard, web, from 127.0.0.1: sign out",
    ] {
        assert!(log.contains(entry), "{entry}: {log}");
    }
    assert!(!log.contains("HUNTER2"));
}

#[test]
fn people_see_their_account_and_admins_the_server() {
    let server = Server::new();
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    server
        .run(&[
            "tokens",
            "add",
            "laptop",
            "--user",
            "blackbeard",
            "--facts=web*",
        ])
        .ok();
    let menu = blackbeard.get("/").text;
    for part in [
        "<summary>Admin</summary>",
        concat!(
            "href=\"https://caravel-io.github.io/caravel/v",
            env!("CARGO_PKG_VERSION"),
            "/server/introduction/\""
        ),
        "href=\"/account\">blackbeard</a>",
        "Server info",
        "Check for updates",
    ] {
        assert!(menu.contains(part), "{part}: {menu}");
    }
    let page = blackbeard.get("/account").text;
    assert!(
        page.contains("this one") && page.contains("Sign out</button>"),
        "{page}"
    );
    assert!(page.contains("laptop") && page.contains("web*"), "{page}");
    assert!(!page.contains("sign-out-others"), "{page}");
    let info = blackbeard.get("/server").text;
    let port = server.port.to_string();
    for part in [server.fingerprint(), port, env!("CARGO_PKG_VERSION").into()] {
        assert!(info.contains(&part), "{part}: {info}");
    }
    // Those of everybody, with whose they are.
    assert!(
        info.contains("<th>laptop</th>") && info.contains("<td>blackbeard</td>"),
        "{info}"
    );
    // Neither has a secret.
    let psk = fs::read_to_string(server.psk()).unwrap();
    assert!(!info.contains(psk.trim()) && !page.contains(psk.trim()));

    let mut calico = signed_in(&server, "calico", "viewer");
    assert!(!calico.get("/").text.contains("<summary>Admin"));
    let page = calico.get("/account").text;
    assert!(
        page.contains("viewer") && !page.contains("<th>laptop"),
        "{page}"
    );
    assert_eq!(calico.get("/server").status, 403);

    // Signing out elsewhere ends the other sessions of this account only.
    let mut again = Browser::new(&server);
    assert_eq!(again.sign_in("calico", PASSWORD), 303);
    let page = again.get("/account").text;
    assert!(page.contains("sign-out-others"), "{page}");
    let token = again.token();
    assert_eq!(
        again
            .post("/account/sign-out-others", &[("token", "x")])
            .status,
        403
    );
    assert_eq!(
        again
            .post("/account/sign-out-others", &[("token", &token)])
            .status,
        303
    );
    assert_eq!((again.get("/").status, calico.get("/").status), (200, 303));
    assert_eq!(blackbeard.get("/").status, 200);
}

#[test]
fn a_token_belongs_to_an_account_and_never_may_do_more() {
    let server = Server::new();
    let (mut blackbeard, mut calico) = (
        signed_in(&server, "blackbeard", "admin"),
        signed_in(&server, "calico", "viewer"),
    );
    let add = |user: &str, name: &str, may: &str| {
        server.run(&["tokens", "add", name, "--user", user, may])
    };
    add("mary", "ci", "--facts").fails_with("there is no account mary");
    add("calico", "ci", "--publish=web").fails_with("a viewer can only");
    add("calico", "ci", "--facts").ok();
    // The same name for another account.
    add("blackbeard", "ci", "--facts").ok();

    let make = |browser: &mut Browser, form: &[(&str, &str)]| {
        let token = browser.token();
        browser.post(
            "/account/tokens/add",
            &[&[("token", token.as_str())], form].concat(),
        )
    };
    let page = make(
        &mut blackbeard,
        &[
            ("name", "ops"),
            ("may_run", "on"),
            ("command", "web*, db1"),
            ("facts", "*"),
            ("time", "forever"),
        ],
    );
    assert_eq!(
        (page.status, page.text.matches("cvlt1-").count()),
        (200, 1),
        "{}",
        page.text
    );
    assert!(
        page.text
            .contains("<th>ops</th><td>run commands (db1, web*)</td>")
            && page.text.contains("It works without an end.")
            && page.text.contains("<td>no end</td>"),
        "{}",
        page.text
    );
    assert!(!blackbeard.get("/account").text.contains("cvlt1-"));
    let page = make(&mut blackbeard, &[("name", "ops"), ("may_read", "on")]);
    assert!(
        page.text.contains("has a token ops already"),
        "{}",
        page.text
    );
    // Not even with a form of their own making.
    for more in ["may_run", "may_publish"] {
        let page = make(&mut calico, &[("name", "x"), (more, "on")]);
        assert!(
            page.text.contains("a viewer can only") && !page.text.contains("cvlt1-"),
            "{}",
            page.text
        );
    }
    assert!(
        make(&mut calico, &[("name", "x"), ("facts", "*")])
            .text
            .contains("has to be allowed something")
    );
    assert_eq!(
        calico
            .post(
                "/account/tokens/add",
                &[("token", "x"), ("name", "x"), ("facts", "*")]
            )
            .status,
        403
    );

    // Everybody sees and removes their own.
    let page = calico.get("/account").text;
    assert!(page.contains(">ci<") && !page.contains("ops"), "{page}");
    let token = calico.token();
    calico.post(
        "/account/tokens/remove",
        &[("token", &token), ("name", "ops")],
    );
    calico.post(
        "/account/tokens/remove",
        &[("token", &token), ("name", "ci")],
    );
    let list = || server.run(&["tokens"]).ok();
    assert!(
        list().contains("ops") && !list().contains("calico"),
        "{}",
        list()
    );

    // After a reset, whoever knew the password has nothing left.
    server.run(&["admins", "reset", "blackbeard"]).ok();
    assert!(list().contains("no access tokens"), "{}", list());
    add("calico", "ci", "--facts").ok();
    server.run(&["admins", "remove", "calico"]).ok();
    assert!(list().contains("no access tokens"), "{}", list());
}

/// An expression that takes as long as it may.
fn slow() -> String {
    let list = format!("[{}]", vec!["1"; 40].join(","));
    let q = (0..7).fold("true".to_string(), |inner, n| {
        format!("{list}.all(x{n}, {inner})")
    });
    q.bytes().map(|b| format!("%{b:02x}")).collect()
}

/// Was a bug: the limit was on the requests, so a search that somebody hung up on went on beside it.
#[test]
fn one_account_cannot_take_the_machine_with_searches() {
    let server = fleet();
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    let calico = signed_in(&server, "calico", "viewer");
    let address = format!("https://localhost:{}/find/hosts?q={}", calico.port, slow());
    let ask = |patience: u64| {
        let request = (calico.agent.get(&address).config())
            .timeout_global(Some(Duration::from_millis(patience)))
            .build();
        request
            .header("cookie", calico.cookie.as_ref().unwrap())
            .call()
    };
    // Of all threads of the server, in seconds.
    let used = || {
        let pid = server.running.as_ref().unwrap().0.id();
        let stat = fs::read_to_string(format!("/proc/{pid}/stat")).unwrap();
        let ticks = stat.rsplit(')').next().unwrap().split_whitespace();
        let ticks: u64 = ticks
            .skip(11)
            .take(2)
            .map(|n| n.parse::<u64>().unwrap())
            .sum();
        ticks as f64 / 100.0
    };
    let (begun, before) = (Instant::now(), used());
    for _ in 0..10 {
        assert!(ask(150).is_err(), "it did not take long enough to hang up");
    }
    sleep(Duration::from_secs(1));
    let (took, used) = (begun.elapsed().as_secs_f64(), used() - before);
    assert!(used > took / 4.0, "nothing ran: {used} s of {took} s");
    assert!(used < took * 1.6, "more than one ran: {used} s of {took} s");

    // While one account has many waiting, another one gets its turn.
    std::thread::scope(|scope| {
        for _ in 0..12 {
            scope.spawn(|| ask(8000).is_ok());
        }
        sleep(Duration::from_millis(500));
        let begun = Instant::now();
        assert_eq!(
            self::ask(&mut blackbeard, "cpus > 4")["hosts"],
            json!(["web2"])
        );
        assert!(
            begun.elapsed() < Duration::from_secs(7),
            "{:?}",
            begun.elapsed()
        );
    });
}
