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
            r#"{"os": {"version_major": "10"}, "network": {"ip": "1.2.3.4"}, "users": ["anne"]}"#,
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

#[test]
fn an_expression_finds_hosts_by_their_facts() {
    let server = fleet();
    let mut browser = signed_in(&server, "jack", "viewer");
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
        (r#""anne" in users"#, vec!["web1"]),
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
    let mut browser = signed_in(&server, "jack", "viewer");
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

#[test]
fn suggestions_are_the_facts_that_hosts_have() {
    let server = fleet();
    let mut browser = signed_in(&server, "jack", "viewer");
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

/// A change of a library has to be meant: its version is in the table of `SERVER_SECURITY.md`, with this hash.
#[test]
fn the_libraries_are_those_that_were_checked() {
    let table = include_str!("../../../docs/dev/SERVER_SECURITY.md");
    for (name, file) in [
        ("lit.js", include_str!("../../src/web/vendor/lit.js")),
        ("ufuzzy.js", include_str!("../../src/web/vendor/ufuzzy.js")),
    ] {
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
    let mut anne = signed_in(&server, "anne", "admin");
    server.run(&["psk", "rotate"]).ok();
    server.run(&["tokens", "add", "laptop", "--facts"]).ok();
    let rows = |page: &str| page.matches("<tr><td ").count();
    let all = anne.get("/audit").text;
    assert!(
        all.contains("rotate psk") && all.contains("add token") && all.contains("sign in")
            || all.contains("set password"),
        "{all}"
    );
    let joins = anne.get("/audit?kind=joins").text;
    assert!(
        joins.contains("rotate psk") && !joins.contains("add token laptop"),
        "{joins}"
    );
    assert!(joins.contains("kind=joins\" aria-current"), "{joins}");
    // Every word has to be there, in any order and case.
    assert_eq!(rows(&anne.get("/audit?q=LAPTOP+token").text), 1);
    assert_eq!(rows(&anne.get("/audit?q=laptop+psk").text), 0);
    assert_eq!(rows(&anne.get("/audit?q=laptop&kind=joins").text), 0);
    // Nothing in a search is SQL, a pattern or HTML.
    for q in [
        "%25",
        "_",
        "'+or+1=1+--",
        "%22%3E%3Cscript%3Ealert(1)%3C/script%3E",
    ] {
        let page = anne.get(&format!("/audit?q={q}"));
        assert_eq!(
            (page.status, rows(&page.text)),
            (200, 0),
            "{q}: {}",
            page.text
        );
        assert!(!page.text.contains("<script>alert"), "{}", page.text);
    }
    assert_eq!(rows(&anne.get("/audit?kind=x").text), rows(&all));
}
