//! Commands in the web GUI. Each row of the table in "In the web GUI" of `docs/dev/SERVER_SECURITY.md` is attacked here, or in the tests in
//! `server/src/db/commands.rs`.

use super::*;

/// A host with a running agent, web1, and one that is off, web2.
pub struct Fleet {
    pub server: Server,
    pub host: Host,
    away: Host,
    _agent: Program,
}

impl Fleet {
    pub fn of(server: Server) -> Self {
        let (host, away) = (Host::new(), Host::new());
        host.enroll(&server, "web1").ok();
        away.enroll(&server, "web2").ok();
        let agent = host.start();
        wait_for("the host", || online(&server, "web1"));
        Self {
            server,
            host,
            away,
            _agent: agent,
        }
    }

    /// Run a command through both forms, and return its ID.
    pub fn runs(&self, browser: &mut Browser, command: &str, hosts: &str) -> String {
        let page = check(browser, command, hosts);
        assert_eq!(page.status, 200, "{}", page.text);
        id_of(&press(browser, &page))
    }

    pub fn states(&self, id: &str) -> Vec<String> {
        let shown = show(&self.server, id);
        let hosts = shown["hosts"].as_array().unwrap();
        let states = hosts
            .iter()
            .map(|h| h["state"].as_str().unwrap().to_string());
        states.collect()
    }

    /// A command that ran on web1 and waited for web2 was stopped and canceled, and never gets to web2.
    pub fn ends(&self, id: &str, why: &str, runs: impl Fn() -> Option<i32>) {
        let shell = runs().unwrap();
        other(&self.server, &["show", id]).is(0, &format!("web2  canceled  {why}"));
        wait_for("the end", || self.states(id) == ["canceled", "canceled"]);
        assert!(
            kill(Pid::from_raw(shell), None::<Signal>).is_err(),
            "it still runs"
        );
        let _agent = self.away.start();
        wait_for("web2", || online(&self.server, "web2"));
        sleep(Duration::from_secs(2));
        assert!(files(&self.away).is_empty());
    }
}

/// A command that goes on for longer than any test, and the number of its shell once it runs.
pub fn sleeper(host: &Host) -> (String, impl Fn() -> Option<i32> + use<>) {
    let file = host.path("shell");
    let command = format!("echo $$ > {}; sleep 100", file.display());
    (command, move || {
        fs::read_to_string(&file).ok()?.trim().parse().ok()
    })
}

/// The value of a hidden field.
fn field(page: &str, name: &str) -> String {
    let start = format!("name=\"{name}\" value=\"");
    let (_, rest) = page
        .split_once(&start)
        .unwrap_or_else(|| panic!("no {name}: {page}"));
    rest.split('"').next().unwrap().into()
}

/// The first form.
fn asked<'a>(token: &'a str, command: &'a str, hosts: &'a str) -> Vec<(&'a str, &'a str)> {
    vec![
        ("token", token),
        ("command", command),
        ("hosts", hosts),
        ("timeout", "5m"),
        ("wait", "10m"),
    ]
}

fn check(browser: &mut Browser, command: &str, hosts: &str) -> Page {
    let token = browser.token();
    browser.post("/commands/check", &asked(&token, command, hosts))
}

/// The second form, as it is on this page.
fn press(browser: &mut Browser, page: &Page) -> Page {
    let (token, shown) = (field(&page.text, "token"), field(&page.text, "shown"));
    browser.post("/commands/run", &[("token", &token), ("shown", &shown)])
}

/// The ID in the address that an answer leads to.
fn id_of(page: &Page) -> String {
    assert_eq!(page.status, 303, "{}", page.text);
    page.to.strip_prefix("/commands/").unwrap().into()
}

fn refresh(page: &Page) -> Option<&str> {
    let refresh = page.headers.get("refresh")?;
    Some(refresh.to_str().unwrap())
}

/// When the page loads itself again. Any other goes away when nobody uses it.
fn again(page: &Page) -> Option<&str> {
    refresh(page).filter(|to| !to.contains("url=/idle"))
}

#[track_caller]
fn has(page: &Page, texts: &[&str]) {
    for text in texts {
        assert!(page.text.contains(text), "no {text:?} in: {}", page.text);
    }
}

pub fn sql(server: &Server, sql: &str) {
    let database = rusqlite::Connection::open(server.path("data/server.db")).unwrap();
    database.busy_timeout(Duration::from_secs(10)).unwrap();
    database.execute_batch(sql).unwrap();
}

fn number(server: &Server, sql: &str) -> i64 {
    let database = rusqlite::Connection::open(server.path("data/server.db")).unwrap();
    database.query_row(sql, [], |row| row.get(0)).unwrap()
}

#[test]
fn a_command_goes_all_the_way_through_the_pages() {
    let fleet = Fleet::of(Server::new());
    let server = &fleet.server;
    let mut blackbeard = signed_in(server, "blackbeard", "admin");
    let page = blackbeard.get("/commands");
    has(
        &page,
        &["href=\"/commands\"", "No orders were given yet.", "Review"],
    );
    has(
        &blackbeard.get("/hosts/web1"),
        &["href=\"/commands?hosts=web1\""],
    );
    has(
        &blackbeard.get("/commands?hosts=web1"),
        &["name=\"hosts\" value=\"web1\""],
    );

    let command = "echo one\r\necho two >&2\r\nexit 3";
    let page = check(&mut blackbeard, command, " WEB*, web1 ");
    assert_eq!(page.status, 200);
    // The command does not stay on the screen when the session is over, and what somebody types there does until then.
    let left = refresh(&page).unwrap();
    assert!(left.ends_with("; url=/idle/form"), "{left}");
    has(
        &page,
        &[
            "<pre class=\"shell\">echo one\necho two &gt;&amp;2\nexit 3</pre>",
            "<li>web1</li>",
            "<li>web2 <span class=\"warn\">(offline)</span></li>",
            "<button class=\"primary run\">Run on 2 hosts</button>",
            "It may run for 5m, and waits for hosts that are offline for 10m.",
            "\necho one\necho two &gt;&amp;2\nexit 3</textarea>",
        ],
    );
    // No other website can lay it under something that people click.
    assert_eq!(page.headers["x-frame-options"], "DENY");
    let policy = page.headers["content-security-policy"].to_str().unwrap();
    assert!(policy.contains("frame-ancestors 'none'") && policy.contains("form-action 'self'"));
    assert!(list(server).is_empty(), "nothing is sent yet");

    let id = id_of(&press(&mut blackbeard, &page));
    wait_for("the result", || fleet.states(&id) == ["failed", "waiting"]);
    let address = format!("/commands/{id}");
    let page = blackbeard.get(&address);
    has(
        &page,
        &[
            "<span class=\"badge bad\">failed 3</span>",
            "<pre>one\n</pre>",
            "<pre>two\n</pre>",
            "offline",
            "waits until",
            "web account blackbeard",
            "Cancel it",
        ],
    );
    // All collapsed, which stays that way when the page loads itself again.
    let closed = blackbeard.get(&format!("{address}?closed=true&page=1"));
    has(
        &closed,
        &[">Expand all</a>", "<details class=\"result\"><summary>"],
    );
    assert!(refresh(&closed).unwrap().contains("closed=true"));
    has(
        &page,
        &[">Collapse all</a>", "<details class=\"result\" open>"],
    );
    let refresh = again(&page).unwrap();
    assert!(
        refresh.ends_with(&format!("; url={address}?auto&page=1")),
        "{refresh}"
    );
    // While it only waits for a host that is off, there is no hurry.
    sql(server, "update commands set made_at = made_at - 60");
    assert!(
        again(&blackbeard.get(&address))
            .unwrap()
            .starts_with("30; ")
    );
    let page = blackbeard.get(&format!("{address}?state=waiting"));
    assert!(
        page.text.contains("<strong>web2</strong>") && !page.text.contains("<strong>web1</strong>")
    );
    assert!(
        again(&page)
            .unwrap()
            .ends_with("?auto&state=waiting&page=1")
    );

    let token = field(&page.text, "token");
    let cancel = format!("{address}/cancel");
    assert_eq!(blackbeard.post(&cancel, &[("token", &token)]).to, address);
    let page = blackbeard.get(&address);
    has(&page, &["canceled", "failed 3"]);
    assert!(again(&page).is_none() && !page.text.contains("Cancel it"));
    // Once more, as with a double click.
    assert_eq!(blackbeard.post(&cancel, &[("token", &token)]).to, address);

    has(
        &blackbeard.get("/commands"),
        &[&id, "1 canceled, 1 failed", "echo one echo two"],
    );
    has(
        &blackbeard.get("/hosts/web1"),
        &[&id, "failed 3", "echo one echo two"],
    );
    let audit = server.run(&["audit"]).ok();
    let entry = format!("blackbeard, web, from 127.0.0.1: run command web1, web2, {id}: echo one");
    assert!(audit.contains(&entry), "{audit}");
    let canceled = format!("blackbeard, web, from 127.0.0.1: cancel command {id}");
    assert_eq!(audit.matches(&canceled).count(), 1, "{audit}");
    // The Logbook leads to it, and has no text.
    let page = blackbeard.get("/audit");
    has(
        &page,
        &[
            "run command web1, web2",
            &format!("<a href=\"{address}\" title=\"{id}\">{}</a>", &id[..8]),
        ],
    );
    assert!(!page.text.contains("echo one"));
    let journal = fs::read_to_string(fleet.host.path("log")).unwrap();
    assert!(
        journal.contains("by web account blackbeard: echo one\\necho two"),
        "{journal}"
    );
}

#[test]
fn a_running_command_is_followed_and_stopped() {
    let fleet = Fleet::of(Server::new());
    let mut blackbeard = signed_in(&fleet.server, "blackbeard", "admin");
    let (command, runs) = sleeper(&fleet.host);
    let id = fleet.runs(&mut blackbeard, &format!("echo begun; {command}"), "web1");
    let address = format!("/commands/{id}");
    wait_for("the output", || {
        blackbeard.get(&address).text.contains("<pre>begun\n</pre>")
    });
    wait_for("the start", || runs().is_some());
    sql(&fleet.server, "update commands set made_at = made_at - 60");
    let page = blackbeard.get(&address);
    has(&page, &["running", "1 host<"]);
    assert!(again(&page).unwrap().starts_with("2; "), "it goes on");
    let token = field(&page.text, "token");
    blackbeard.post(&format!("{address}/cancel"), &[("token", &token)]);
    wait_for("the end", || again(&blackbeard.get(&address)).is_none());
    assert_eq!(fleet.states(&id), ["canceled"]);
    assert!(kill(Pid::from_raw(runs().unwrap()), None::<Signal>).is_err());
}

#[test]
fn what_cannot_be_sent_comes_back_with_the_reason() {
    let fleet = Fleet::of(Server::new());
    let server = &fleet.server;
    let mut blackbeard = signed_in(server, "blackbeard", "admin");
    let long = "x".repeat(64 * 1024 + 1);
    // The same words as on the command line.
    for (command, hosts, why) in [
        ("echo typed", "db1", "there is no host db1"),
        ("echo typed", "web1,db*", "no host fits db*"),
        ("echo typed", " , ", "name the hosts to run it on"),
        (" ", "web1", "the command is empty"),
        (&long, "web1", "longer than 64 KB"),
        ("echo cvl1-00", "web1", "which no command needs"),
        ("echo cvlt1-00", "web1", "which no command needs"),
        ("echo AGE-SECRET-KEY-1", "web1", "which no command needs"),
    ] {
        let page = check(&mut blackbeard, command, hosts);
        assert_eq!(page.status, 400);
        has(&page, &["role=\"alert\"", why, command]);
        assert!(!page.text.contains("name=\"shown\""));
    }
    let token = blackbeard.token();
    for (which, value, why) in [
        (3, "2d", "24 hours at most"),
        (4, "8d", "7 days at most"),
        (4, "soon", "is not a length of time"),
        (3, "", "is not a length of time"),
    ] {
        let mut form = asked(&token, "true", "web1");
        form[which].1 = value;
        let page = blackbeard.post("/commands/check", &form);
        assert_eq!(page.status, 400);
        has(&page, &[why]);
    }
    let huge = "x".repeat(8 * 1024 * 1024);
    assert_eq!(
        blackbeard
            .post("/commands/check", &asked(&token, &huge, "web1"))
            .status,
        413
    );
    for shown in ["", "x", "e30"] {
        let page = blackbeard.post("/commands/run", &[("token", &token), ("shown", shown)]);
        assert_eq!(page.status, 400);
        has(&page, &["This form is damaged"]);
    }

    // The second form is checked as the first one was, whatever is in it.
    let page = check(&mut blackbeard, "echo typed", "web1");
    let forged = |from: &str, to: &str| {
        use base64::Engine as _;
        let coder = base64::engine::general_purpose::URL_SAFE_NO_PAD;
        let shown = coder.decode(field(&page.text, "shown")).unwrap();
        let shown = String::from_utf8(shown).unwrap();
        assert!(shown.contains(from), "{shown}");
        coder.encode(shown.replace(from, to))
    };
    for (from, to, why) in [
        ("echo typed", "echo cvl1-00", "which no command needs"),
        ("\"10m\"", "\"8d\"", "7 days at most"),
        ("[\"web1\"", "[\"web2\"", "web2 is not there any more"),
        ("[\"web1\"", "[\"web*\"", "name"),
    ] {
        let shown = forged(from, to);
        let page = blackbeard.post("/commands/run", &[("token", &token), ("shown", &shown)]);
        assert_eq!(page.status, 409, "{to}");
        has(&page, &["Nothing was sent: ", why]);
    }
    assert!(list(server).is_empty());
    assert!(!server.run(&["audit"]).ok().contains("run command"));

    // The longest one there can be gets through, as it was typed.
    let mut longest = format!("printf '{}' | wc -c # ", "\u{1}".repeat(60_000));
    longest += &"\u{1}".repeat(64 * 1024 - longest.len());
    let id = fleet.runs(&mut blackbeard, &longest, "web1");
    wait_for("the end", || fleet.states(&id) == ["ok"]);
    has(
        &blackbeard.get(&format!("/commands/{id}")),
        &["<pre>60000\n</pre>"],
    );
}

#[test]
fn a_command_is_what_it_looks_like() {
    let fleet = Fleet::of(Server::new());
    let mut blackbeard = signed_in(&fleet.server, "blackbeard", "admin");
    let command = "printf 'a\u{a0}b\u{202e}c\u{200b}d\u{3164}</textarea><script>\t\"&amp;' | od -An -tx1 | tr -d ' \\n'";
    let page = check(&mut blackbeard, command, "web1");
    has(
        &page,
        &[
            "<pre class=\"shell\">printf &#39;a\\u{a0}b\\u{202e}c\\u{200b}d\\u{3164}&lt;/textarea&gt;&lt;script&gt;\t&quot;&amp;amp;&#39;",
        ],
    );
    assert!(!page.text.contains("<script"));
    let id = id_of(&press(&mut blackbeard, &page));
    wait_for("the end", || fleet.states(&id) == ["ok"]);
    let text = "a\u{a0}b\u{202e}c\u{200b}d\u{3164}</textarea><script>\t\"&amp;";
    let bytes: String = text.bytes().map(|b| format!("{b:02x}")).collect();
    has(&blackbeard.get(&format!("/commands/{id}")), &[&bytes]);
    // No address puts a command into the form.
    let page = blackbeard.get("/commands?command=reboot&hosts=web1");
    has(&page, &["value=\"web1\""]);
    assert!(!page.text.contains("reboot"));
}

#[test]
fn one_form_is_one_command() {
    let fleet = Fleet::of(Server::new());
    let mut blackbeard = signed_in(&fleet.server, "blackbeard", "admin");
    let ran = fleet.host.path("ran");
    let page = check(
        &mut blackbeard,
        &format!("echo x >> {}", ran.display()),
        "web1",
    );
    // Two at the same moment, over connections of their own, several times over.
    let ids: Vec<String> = std::thread::scope(|scope| {
        let clicks: Vec<_> = (0..8)
            .map(|_| {
                let mut browser = Browser::new(&fleet.server);
                browser.cookie = blackbeard.cookie.clone();
                scope.spawn(|| {
                    let mut browser = browser;
                    id_of(&press(&mut browser, &page))
                })
            })
            .collect();
        clicks.into_iter().map(|c| c.join().unwrap()).collect()
    });
    assert!(ids.iter().all(|id| *id == ids[0]), "{ids:?}");
    wait_for("the end", || fleet.states(&ids[0]) == ["ok"]);
    // A reload, or the way back, after it is over.
    assert_eq!(id_of(&press(&mut blackbeard, &page)), ids[0]);
    sleep(Duration::from_secs(2));
    assert_eq!((list(&fleet.server).len(), lines(&ran)), (1, 1));
    let audit = fleet.server.run(&["audit"]).ok();
    assert_eq!(audit.matches("run command").count(), 1);
    // The same command again is a new page.
    let again = fleet.runs(
        &mut blackbeard,
        &format!("echo x >> {}", ran.display()),
        "web1",
    );
    assert_ne!(again, ids[0]);
    wait_for("the second", || lines(&ran) == 2);
}

#[test]
fn only_the_hosts_that_were_shown_get_it() {
    let fleet = Fleet::of(Server::new());
    let server = &fleet.server;
    let mut blackbeard = signed_in(server, "blackbeard", "admin");
    // One more fits the pattern now.
    let page = check(&mut blackbeard, "echo x", "web*");
    has(&page, &["Run on 2 hosts"]);
    let third = Host::new();
    third.enroll(server, "web3").ok();
    let _third = third.start();
    wait_for("web3", || online(server, "web3"));
    let id = id_of(&press(&mut blackbeard, &page));
    wait_for("web1", || fleet.states(&id) == ["ok", "waiting"]);
    assert!(files(&third).is_empty());

    // One is gone.
    let page = check(&mut blackbeard, "echo x", "web*");
    has(&page, &["Run on 3 hosts"]);
    server.run(&["hosts", "remove", "web2", "--yes"]).ok();
    let refused = press(&mut blackbeard, &page);
    assert_eq!(refused.status, 409);
    has(
        &refused,
        &[
            "Nothing was sent: web2 is not there any more, or another host has its name now.",
            "Run on 2 hosts",
            "<li>web3</li>",
        ],
    );
    assert!(!refused.text.contains("<li>web2"));
    // Its name belongs to another one.
    fleet.away.enroll(server, "elsewhere").ok();
    let other_one = Host::new();
    other_one.enroll(server, "web2").ok();
    let refused = press(&mut blackbeard, &page);
    assert_eq!(refused.status, 409);
    has(&refused, &["web2 is not there any more", "Run on 3 hosts"]);
    assert_eq!(list(server).len(), 1, "to none of them");
    // The page that came instead works.
    let id = id_of(&press(&mut blackbeard, &refused));
    wait_for("both", || fleet.states(&id) == ["ok", "waiting", "ok"]);
}

#[test]
fn strangers_get_nothing_and_viewers_see_only_that_it_ran() {
    let fleet = Fleet::of(Server::new());
    let server = &fleet.server;
    let mut blackbeard = signed_in(server, "blackbeard", "admin");
    let command = "echo HUNTER2; echo HUNTER3 >&2; exit 4";
    let id = fleet.runs(&mut blackbeard, command, "*");
    wait_for("the end", || fleet.states(&id) == ["failed", "waiting"]);
    sql(
        server,
        "update command_hosts set error = 'HUNTER4' where name = 'web1'",
    );
    let (one, output) = (
        format!("/commands/{id}"),
        format!("/commands/{id}/hosts/web1"),
    );
    let cancel = format!("{one}/cancel");
    has(&blackbeard.get(&one), &["HUNTER2", "HUNTER3", "HUNTER4"]);
    has(&blackbeard.get(&output), &["HUNTER2"]);
    let ready = field(
        &check(&mut blackbeard, "echo by a viewer", "web1").text,
        "shown",
    );

    let mut stranger = Browser::new(server);
    let mut of_host = Browser::new(server);
    of_host.agent = Client::of(server, &fleet.host).0;
    for browser in [&mut stranger, &mut of_host] {
        for path in [
            "/commands",
            &one,
            &output,
            &cancel,
            "/commands/check",
            "/commands/run",
        ] {
            let page = browser.get(path);
            assert_eq!(page.to, "/sign-in", "{path}");
            assert!(!page.text.contains("web1"), "{path}");
        }
        for path in ["/commands/check", "/commands/run", &cancel] {
            let page = browser.post(path, &[("token", "x"), ("shown", &ready)]);
            assert_eq!(page.status, 403, "{path}");
            has(
                &page,
                &["You are no longer signed in, so nothing was done."],
            );
        }
        // Nobody reads what a stranger sends.
        let huge = "x".repeat(100_000);
        let page = browser.post("/commands/run", &[("shown", &huge)]);
        assert_eq!(page.status, 403);
    }

    let mut vic = signed_in(server, "vic", "viewer");
    let token = vic.token();
    for (path, texts) in [
        (
            "/commands",
            vec![&id[..], "web account blackbeard", "1 failed, 1 waiting"],
        ),
        (
            &one,
            vec![
                "web account blackbeard",
                "failed 4",
                "<strong>web2</strong>",
                "Only admins see",
            ],
        ),
        ("/hosts/web1", vec![&id[..], "failed 4"]),
    ] {
        let page = vic.get(path);
        has(&page, &texts);
        for hidden in ["HUNTER", "echo", "Cancel it", "Review", "Run a command"] {
            assert!(
                !page.text.contains(hidden),
                "{hidden} on {path}: {}",
                page.text
            );
        }
    }
    assert!(again(&vic.get(&one)).is_some());
    for path in [&output[..], "/commands/run", "/commands/check"] {
        let page = vic.get(path);
        assert_eq!(page.status, 403, "{path}");
        has(&page, &["Only admins may do this."]);
        assert!(!page.text.contains("HUNTER"));
    }
    let mut form = asked(&token, "echo by a viewer", "web1");
    form.push(("shown", &ready));
    for path in ["/commands/check", "/commands/run", &cancel] {
        let page = vic.post(path, &form);
        assert_eq!(page.status, 403, "{path}");
        has(&page, &["Only admins may do this."]);
    }
    let huge = "x".repeat(20_000);
    let page = vic.post("/commands/run", &[("token", &token), ("shown", &huge)]);
    assert_eq!(page.status, 413);
    assert_eq!(
        fleet.states(&id),
        ["failed", "waiting"],
        "nobody canceled it"
    );
    assert_eq!(list(server).len(), 1);

    // An admin who is none any more when they press the button.
    let page = check(&mut blackbeard, "echo too late", "web1");
    has(&page, &["Run on 1 host<"]);
    sql(
        server,
        "update admins set role = 'viewer' where name = 'blackbeard'",
    );
    let refused = press(&mut blackbeard, &page);
    assert_eq!(refused.status, 403);
    has(&refused, &["Only admins may do this."]);
    assert_eq!(list(server).len(), 1);
    for odd in ["x", &"0".repeat(32), "..%2f..%2fetc"] {
        assert_eq!(vic.get(&format!("/commands/{odd}")).status, 404, "{odd}");
    }
}

#[test]
fn another_website_sends_nothing() {
    let fleet = Fleet::of(Server::new());
    let server = &fleet.server;
    let mut blackbeard = signed_in(server, "blackbeard", "admin");
    let page = check(&mut blackbeard, "echo forged", "web1");
    let (token, shown) = (field(&page.text, "token"), field(&page.text, "shown"));
    let waits = fleet.runs(&mut blackbeard, "echo waits", "web2");
    let cancel = format!("/commands/{waits}/cancel");
    let theirs = signed_in(server, "calico", "admin").token();
    let paths = ["/commands/check", "/commands/run", &cancel];
    let form = |token| {
        let mut form = asked(token, "echo forged", "web1");
        form.push(("shown", &shown));
        form
    };
    for origin in [
        None,
        Some("null"),
        Some("https://evil.example"),
        Some("https://localhost"),
    ] {
        for path in paths {
            let page = blackbeard.post_from(origin, path, &form(&token));
            assert_eq!(page.status, 403, "{path}");
            has(&page, &["This form did not come from this website."]);
        }
    }
    for wrong in ["", "x", &theirs] {
        for path in paths {
            let page = blackbeard.post(path, &form(wrong));
            assert_eq!(page.status, 403, "{path}");
            has(&page, &["This form is out of date."]);
        }
    }
    // A link does nothing.
    let link = format!("/commands/run?token={token}&shown={shown}");
    assert_eq!(blackbeard.get(&link).to, "/commands");
    assert_eq!(blackbeard.get(&cancel).status, 405);
    assert_eq!(
        (list(server).len(), fleet.states(&waits)),
        (1, vec!["waiting".into()])
    );
    // The very same form is fine from here.
    id_of(&blackbeard.post("/commands/run", &[("token", &token), ("shown", &shown)]));
    assert_eq!(list(server).len(), 2);
}

#[test]
fn output_stays_text() {
    let server = Server::new();
    let mut host = Liar::new(&server, "web1");
    assert!(host.hears(1).is_none());
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    let page = check(&mut blackbeard, "true", "web1");
    let id = id_of(&press(&mut blackbeard, &page));
    let ours = host.gets();
    let evil = b"</pre></td></table><script>alert(1)</script><form action=/commands/run><meta http-equiv=refresh>\
                 \x1b[2J\xff\xfe\xe2\x80\xae'\"&\r\nweb9  ok\0";
    for stream in [Stream::Stdout, Stream::Stderr] {
        host.says(&FromHost::Piece {
            id: ours.clone(),
            stream,
            at: 0,
            data: Bytes(evil.to_vec()),
        });
        assert!(matches!(host.hears(5), Some(ToHost::Want { .. })));
    }
    let mut done = exit(1);
    done.error = Some("<img src=x onerror=alert(1)>\u{1b}[2J\u{202e}".into());
    host.says(&FromHost::Done { id: ours, done });
    assert!(matches!(host.hears(5), Some(ToHost::Stored { .. })));
    let shown = "&lt;/pre&gt;&lt;/td&gt;&lt;/table&gt;&lt;script&gt;alert(1)&lt;/script&gt;&lt;form action=/commands/run&gt;\
                 &lt;meta http-equiv=refresh&gt;\\u{1b}[2J\u{fffd}\u{fffd}\\u{202e}&#39;&quot;&amp;\nweb9  ok\\u{0}";
    let one = blackbeard.get(&format!("/commands/{id}"));
    assert_eq!(one.text.matches(shown).count(), 2, "{}", one.text);
    has(&one, &["&lt;img src=x onerror=alert(1)&gt;\\u{1b}[2J"]);
    let out = blackbeard.get(&format!("/commands/{id}/hosts/web1"));
    let err = blackbeard.get(&format!("/commands/{id}/hosts/web1?stream=stderr"));
    has(&out, &[shown, "Standard output"]);
    has(&err, &[shown, "Standard error"]);
    for page in [
        one,
        out,
        err,
        blackbeard.get("/hosts/web1"),
        blackbeard.get("/commands"),
    ] {
        for wrong in [
            "<script",
            "<img src=x",
            "<form action=/",
            "<meta http",
            "\u{202e}",
            "\u{1b}",
        ] {
            assert!(!page.text.contains(wrong), "{wrong}: {}", page.text);
        }
    }
}

#[test]
fn a_lot_of_output_comes_in_parts() {
    let fleet = Fleet::of(Server::new());
    let mut blackbeard = signed_in(&fleet.server, "blackbeard", "admin");
    // Three bytes each, so that every border is in the middle of one sooner or later.
    let command = "yes \u{20ac} | head -n 500000 | tr -d '\\n'; echo end";
    let id = fleet.runs(&mut blackbeard, command, "web1");
    wait_for("the end", || fleet.states(&id) == ["ok"]);
    let page = blackbeard.get(&format!("/commands/{id}"));
    has(
        &page,
        &[
            "This is the end of it.",
            "Show all 1.0 MB",
            "451.4 kB more were not kept.",
        ],
    );
    assert!(page.text.len() < 110_000, "{}", page.text.len());
    let mut path = format!("/commands/{id}/hosts/web1?stream=stdout");
    let (mut all, mut pages) = (String::new(), 0);
    loop {
        let page = blackbeard.get(&path);
        assert!(page.text.len() < 210_000, "{}", page.text.len());
        let (_, rest) = page.text.split_once("<pre>").unwrap();
        all += rest.split_once("</pre>").unwrap().0;
        pages += 1;
        let links: Vec<&str> = page.text.split("<a href=\"").collect();
        match links.iter().find(|link| link.contains(">Next</a>")) {
            Some(link) => path = link.split('"').next().unwrap().replace("&amp;", "&"),
            None => break,
        }
    }
    assert_eq!(pages, 6);
    // 1 MB is no multiple of three, so one byte of the last one is left.
    assert_eq!(all, "\u{20ac}".repeat(1024 * 1024 / 3) + "\u{fffd}");

    // What was deleted after a while is not said to be empty.
    sql(&fleet.server, "delete from command_output");
    has(
        &blackbeard.get(&format!("/commands/{id}")),
        &["The output is not here any more."],
    );
}

#[test]
fn an_account_that_ends_takes_its_commands_along() {
    for (args, why) in [
        (
            ["admins", "remove", "blackbeard"],
            "the account was removed",
        ),
        (
            ["admins", "reset", "blackbeard"],
            "the password of the account was reset",
        ),
    ] {
        let fleet = Fleet::of(Server::new());
        let mut blackbeard = signed_in(&fleet.server, "blackbeard", "admin");
        let (command, runs) = sleeper(&fleet.host);
        let id = fleet.runs(&mut blackbeard, &command, "*");
        wait_for("the start", || runs().is_some());
        // Signing out is not the end of anything.
        let token = blackbeard.token();
        blackbeard.post("/sign-out", &[("token", &token)]);
        sleep(Duration::from_secs(2));
        assert_eq!(fleet.states(&id), ["running", "waiting"]);
        fleet.server.run(&args).ok();
        fleet.ends(&id, why, runs);
    }
}

#[test]
fn a_page_that_loads_itself_does_not_keep_a_session_alive() {
    let fleet = Fleet::of(Server::new());
    let server = &fleet.server;
    let mut blackbeard = signed_in(server, "blackbeard", "admin");
    let id = fleet.runs(&mut blackbeard, "echo x", "web2");
    let address = format!("/commands/{id}");
    let page = blackbeard.get(&address);
    let refresh = again(&page)
        .unwrap()
        .split_once("url=")
        .unwrap()
        .1
        .to_string();
    let idle = || number(server, "select unixepoch() - seen_at from sessions");
    sql(server, "update sessions set seen_at = seen_at - 3000");
    for _ in 0..3 {
        let page = blackbeard.get(&refresh);
        assert_eq!(page.status, 200);
        assert!(
            again(&page).unwrap().ends_with(&refresh),
            "it goes on like this"
        );
        assert!(idle() >= 3000);
    }
    // A person who does something is there.
    assert_eq!(blackbeard.get(&address).status, 200);
    assert!(idle() < 60);
    // Nobody was, for an hour.
    sql(server, "update sessions set seen_at = seen_at - 3601");
    let page = blackbeard.get(&refresh);
    assert_eq!(page.status, 403);
    has(&page, &["You were signed out."]);
    assert_eq!(blackbeard.get(&address).to, "/sign-in");
    // The longest time counts either way.
    assert_eq!(blackbeard.sign_in("blackbeard", PASSWORD), 303);
    assert_eq!(blackbeard.get(&refresh).status, 200);
    sql(
        server,
        "update sessions set began_at = began_at - 13 * 3600",
    );
    let page = blackbeard.get(&refresh);
    assert_eq!(page.status, 403);
    has(&page, &["You were signed out."]);
    assert_eq!(blackbeard.get(&address).to, "/sign-in");
}

#[test]
fn a_sensitive_command_is_shown_once() {
    let fleet = Fleet::of(Server::new());
    let server = &fleet.server;
    let mut blackbeard = signed_in(server, "blackbeard", "admin");
    let token = blackbeard.token();
    let mut form = asked(&token, "echo HUNTER2 | wc -c", "web1");
    form.push(("sensitive", "yes"));
    let page = blackbeard.post("/commands/check", &form);
    has(
        &page,
        &[
            "echo HUNTER2 | wc -c",
            "It is sensitive",
            "value=\"yes\" checked",
        ],
    );
    let id = id_of(&press(&mut blackbeard, &page));
    wait_for("the end", || fleet.states(&id) == ["ok"]);
    let one = blackbeard.get(&format!("/commands/{id}"));
    has(&one, &["(sensitive)", "<pre>8\n</pre>"]);
    let all = blackbeard.get("/commands");
    let host = blackbeard.get("/hosts/web1");
    has(&all, &["(sensitive)"]);
    has(&host, &["(sensitive)"]);
    let audit = server.run(&["audit"]).ok();
    assert!(audit.contains("(sensitive)"));
    let texts = [
        one.text,
        all.text,
        host.text,
        blackbeard.get("/audit").text,
        audit,
        server.log(),
    ];
    assert!(texts.iter().all(|text| !text.contains("HUNTER2")));
    assert_eq!(
        number(
            server,
            "select count(*) from commands where text is not null"
        ),
        0
    );
}

#[test]
fn hosts_and_the_server_can_turn_it_off() {
    let mut fleet = Fleet::of(Server::new());
    let mut blackbeard = signed_in(&fleet.server, "blackbeard", "admin");
    fleet
        .host
        .run(&["config", "set", "server.orchestration", "false"])
        .ok();
    let id = fleet.runs(&mut blackbeard, "echo x", "web1");
    wait_for("the answer", || fleet.states(&id) == ["refused"]);
    has(
        &blackbeard.get(&format!("/commands/{id}")),
        &["refused", "this host takes no commands, by `orchestration`"],
    );

    let ready = check(&mut blackbeard, "echo x", "web1");
    has(&ready, &["Run on 1 host<"]);
    let waits = fleet.runs(&mut blackbeard, "echo x", "web2");
    fleet.server.stop();
    let file = fleet.server.path("server.toml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("orchestration = false\n{text}")).unwrap();
    fleet.server.start();
    wait_for("it to be canceled", || fleet.states(&waits) == ["canceled"]);
    let page = blackbeard.get("/commands");
    let off = "Commands are turned off on this server, by `orchestration` in server.toml.";
    has(&page, &[off, &id]);
    assert!(!page.text.contains("Review"));
    let refused = [
        check(&mut blackbeard, "echo x", "web1"),
        press(&mut blackbeard, &ready),
    ];
    for page in refused {
        assert_eq!(page.status, 403);
        has(&page, &[off]);
    }
    assert_eq!(list(&fleet.server).len(), 2);
}

/// A server with this many hosts that never connect, and a command that is going on, for which each has printed something.
fn crowd(count: usize) -> (Server, String) {
    use caravel_server::db::{Db, Request};
    let mut server = Server::stopped(free_port());
    let db = Db::open(&server.path("data/server.db"), false).unwrap();
    for n in 0..count {
        let (name, key) = (format!("node{n:05}"), format!("{n:064x}"));
        let request = Request {
            name: &name,
            key: &key,
            address: "10.0.0.1",
            trusted: true,
        };
        db.ask(&request).unwrap();
    }
    drop(db);
    let id = "0123456789abcdef0123456789abcdef";
    sql(
        &server,
        &format!(
            "insert into commands (id, text, sensitive, who, made_at, until, timeout, stored)
                 values ('{id}', 'apt-get -y upgrade', 0, 'blackbeard', unixepoch(), unixepoch() + 600, 3600, {count} * 20000);
             insert into command_hosts (command, name, host, state, sent_at, answered, code, stdout, stdout_here)
                 select 1, name, number, iif(number % 10 = 0, 'running', iif(number % 10 = 1, 'failed', 'ok')),
                     unixepoch(), number % 10 != 0, iif(number % 10 = 0, null, number % 10 = 1), 20000, 20000 from hosts;
             insert into command_output (command, name, stream, data)
                 select 1, h.name, 'stdout', cast(replace(hex(zeroblob(5000)), '00', 'x') as blob)
                 from hosts h, (select 1 union all select 2 union all select 3 union all select 4);"
        ),
    );
    server.start();
    (server, id.into())
}

#[test]
fn many_hosts_are_on_many_pages() {
    let (server, id) = crowd(120);
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    let page = blackbeard.get(&format!("/commands/{id}"));
    has(
        &page,
        &[
            "120 hosts",
            "12 failed",
            "12 running",
            "96 ok",
            "Page 1 of 3",
            "node00049",
            "This is the end",
        ],
    );
    assert!(!page.text.contains("node00050"));
    assert!(page.text.len() < 200_000, "{}", page.text.len());
    let page = blackbeard.get(&format!("/commands/{id}?page=3"));
    has(&page, &["Page 3 of 3", "node00119", "Previous"]);
    assert!(!page.text.contains(">Next<"));
    assert!(again(&page).unwrap().ends_with("?auto&page=3"));
    let page = blackbeard.get(&format!("/commands/{id}?state=failed"));
    assert_eq!(page.text.matches("failed 1<").count(), 12);
    assert_eq!(page.text.matches("<details class=\"result\"").count(), 12);
    assert!(!page.text.contains("Page 1 of"));
    assert_eq!(
        blackbeard
            .get(&format!("/commands/{id}?page=99999999999"))
            .status,
        200
    );
}

/// Not a test of what is right, but of how long it takes: run it by name, with `HOSTS` and `TABS` for how many.
#[test]
#[ignore = "slow, and only prints numbers"]
fn many_people_watch_a_large_command() {
    let many = |name: &str, usual| std::env::var(name).map_or(usual, |n| n.parse().unwrap());
    let (hosts, tabs) = (many("HOSTS", 5000), many("TABS", 40));
    let (server, id) = crowd(hosts);
    let reporter = Host::new();
    reporter.enroll(&server, "reporter").ok();
    let reporter = Client::of(&server, &reporter);
    let blackbeard = signed_in(&server, "blackbeard", "admin");
    let used = || {
        let process = server.running.as_ref().unwrap().0.id();
        let stat = fs::read_to_string(format!("/proc/{process}/stat")).unwrap();
        let ticks = stat
            .rsplit(") ")
            .next()
            .unwrap()
            .split(' ')
            .skip(11)
            .take(2);
        ticks.map(|n| n.parse::<u64>().unwrap()).sum::<u64>() as f64 / 100.0
    };
    let measure = |what: &str, tabs: usize| {
        let (stop, start, before) = (AtomicBool::new(false), Instant::now(), used());
        let (mut pages, mut reports) = std::thread::scope(|scope| {
            let watching: Vec<_> = (0..tabs)
                .map(|n| {
                    let mut browser = Browser::new(&server);
                    browser.cookie = blackbeard.cookie.clone();
                    let address = format!("/commands/{id}?auto&page={}", n % 100 + 1);
                    let stop = &stop;
                    scope.spawn(move || {
                        let mut browser = browser;
                        let mut times = vec![];
                        sleep(Duration::from_millis(2000 * n as u64 / tabs as u64));
                        while !stop.load(Ordering::Relaxed) {
                            let start = Instant::now();
                            assert_eq!(browser.get(&address).status, 200);
                            times.push(start.elapsed());
                            sleep(Duration::from_secs(2));
                        }
                        times
                    })
                })
                .collect();
            let mut reports = vec![];
            while start.elapsed() < Duration::from_secs(20) {
                let packed = pack(&report(&uuid()));
                let start = Instant::now();
                assert_eq!(reporter.status("reports", &packed), 204);
                reports.push(start.elapsed());
                sleep(Duration::from_millis(200));
            }
            stop.store(true, Ordering::Relaxed);
            let pages = watching.into_iter().flat_map(|w| w.join().unwrap());
            (pages.collect::<Vec<_>>(), reports)
        });
        let busy = (used() - before) / start.elapsed().as_secs_f64() * 100.0;
        println!("{what}: {tabs} tabs, {hosts} hosts; the server used {busy:.1} % of a processor");
        for (what, times) in [("a page", &mut pages), ("a report", &mut reports)] {
            times.sort();
            if let Some(longest) = times.last() {
                println!(
                    "  {what}: {} times, median {:?}, longest {longest:?}",
                    times.len(),
                    times[times.len() / 2]
                );
            }
        }
    };
    measure("nobody", 0);
    measure("watching", tabs);
}

fn uuid() -> String {
    nonce().unwrap()[..32].into()
}

#[test]
fn a_command_begins_with_the_hosts_in_the_list() {
    let fleet = Fleet::of(Server::new());
    let mut admin = signed_in(&fleet.server, "blackbeard", "admin");
    let page = admin.get("/?show=online").text;
    assert!(
        page.contains("Run a command on 1 host<") && page.contains("name=\"hosts\" value=\"web1\""),
        "{page}"
    );
    let page = admin.get("/").text;
    assert!(
        page.contains("Run a command on 2 hosts<") && page.contains("name=\"hosts\" value=\"*\""),
        "{page}"
    );
    let token = admin.token();
    let begun = admin.post(
        "/commands/begin",
        &[("token", &token), ("hosts", "web1,\"><b>")],
    );
    assert_eq!(begun.status, 200);
    assert!(
        begun.text.contains("value=\"web1,&quot;&gt;&lt;b&gt;\""),
        "{}",
        begun.text
    );
    // Nothing was sent.
    assert_eq!(
        fleet
            .server
            .run(&["command", "list", "--output", "json"])
            .ok()
            .trim(),
        "[]"
    );

    let mut viewer = signed_in(&fleet.server, "calico", "viewer");
    assert!(!viewer.get("/").text.contains("Actions"));
    let token = viewer.token();
    assert_eq!(
        viewer
            .post("/commands/begin", &[("token", &token), ("hosts", "web1")])
            .status,
        403
    );
}
