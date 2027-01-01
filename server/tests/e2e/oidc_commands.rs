//! What becomes of the commands of somebody whom the provider no longer calls an admin.

use super::*;
use crate::commands::web::{Fleet, sleeper};

#[test]
fn a_group_that_is_lost_takes_the_commands_along() {
    for (groups, status, why) in [
        (json!(["helpdesk"]), 200, "the account is no admin any more"),
        (json!([]), 403, "the account was removed"),
    ] {
        let (mut server, provider) = prepared();
        server.start();
        let fleet = Fleet::of(server);
        let admin = json!({"groups": ["linux admins"]});
        let mut mary = browser(
            &fleet.server,
            &sign_in(&fleet.server, &provider, admin.clone()),
        );
        let (command, runs) = sleeper(&fleet.host);
        let id = fleet.runs(&mut mary, &command, "*");
        wait_for("the start", || runs().is_some());

        // The same role again changes nothing.
        assert_eq!(sign_in(&fleet.server, &provider, admin).status, 200);
        sleep(Duration::from_secs(2));
        assert_eq!(fleet.states(&id), ["running", "waiting"]);

        let landed = sign_in(&fleet.server, &provider, json!({"groups": groups}));
        assert_eq!(landed.status, status, "{}", landed.text);
        fleet.ends(&id, why, runs);
        let page = mary.post("/commands/check", &[("token", "x")]);
        assert_eq!(page.status, 403);
    }
}

#[test]
fn who_is_refused_at_the_provider_takes_the_commands_along() {
    let (server, provider) = hurried(12);
    let fleet = Fleet::of(server);
    let admin = json!({"groups": ["linux admins"]});
    let mut mary = browser(&fleet.server, &sign_in(&fleet.server, &provider, admin));
    let (command, runs) = sleeper(&fleet.host);
    let id = fleet.runs(&mut mary, &command, "*");
    wait_for("the start", || runs().is_some());
    moment();
    assert_eq!(mary.get("/").status, 200);
    assert_eq!(fleet.states(&id), ["running", "waiting"]);

    provider.plays(|play| play.refuses = Some("invalid_grant"));
    moment();
    assert_eq!(mary.get("/").to, "/sign-in");
    fleet.ends(&id, "the provider refused the account", runs);
}

/// What `tokens` says about the only one, and whether the server takes it.
fn token_state(server: &Server, token: &str) -> (bool, bool) {
    let list: Value =
        serde_json::from_str(&server.run(&["tokens", "--output", "json"]).ok()).unwrap();
    let secret = token.trim().rsplit('-').next().unwrap();
    let client = Client::new(server, None);
    let request = (client.0).post(format!("https://localhost:{}/v1/facts", client.1));
    let request = request.header("authorization", format!("Bearer {secret}"));
    let works = request.send(&b"{\"hosts\":[]}"[..]).unwrap().status() == 200;
    (list[0]["paused"].as_bool().unwrap(), works)
}

/// Nobody can say any more who the people from the old provider are. With the old settings back, all is as before.
#[test]
fn tokens_pause_without_the_provider_of_their_owner() {
    for setting in ["", "pause_tokens = true\ntokens_need_sign_in = \"30d\""] {
        let (mut server, provider) = hurried_with(12, setting);
        let admin = json!({"groups": ["linux admins"]});
        let mut mary = browser(&server, &sign_in(&server, &provider, admin.clone()));
        let add = ["tokens", "add", "ci", "--user", "mary", "--facts"];
        let told = server.run(&add).ok();
        let token = told.split_whitespace().find(|w| w.starts_with("cvlt1-"));
        let token = token.unwrap().to_string();
        assert_eq!(token_state(&server, &token), (false, true), "{setting}");
        if !setting.is_empty() {
            provider.plays(|play| play.refuses = Some("invalid_grant"));
            moment();
            assert_eq!(mary.get("/").to, "/sign-in");
            provider.plays(|play| play.refuses = None);
            assert_eq!(token_state(&server, &token), (true, false));
        }

        let with = fs::read_to_string(server.path("server.toml")).unwrap();
        let without = with.split("[web.oidc").next().unwrap().to_string();
        let issuer = with
            .lines()
            .find(|line| line.starts_with("issuer = "))
            .unwrap();
        let other = with.replace(issuer, "issuer = \"https://id.example.org\"");
        for settings in [without, other.replace(setting, "")] {
            server.stop();
            fs::write(server.path("server.toml"), &settings).unwrap();
            server.start();
            assert_eq!(token_state(&server, &token), (true, false), "{settings}");
            server
                .run(&["tokens"])
                .says("paused, its owner is from another provider");
            let mut blackbeard = signed_in_again(&server);
            let page = blackbeard.get("/server").text;
            assert!(
                page.contains("from another provider than the one in the settings"),
                "{page}"
            );
        }
        server.stop();
        fs::write(server.path("server.toml"), with).unwrap();
        server.start();
        let works = setting.is_empty();
        assert_eq!(token_state(&server, &token), (!works, works), "{setting}");
        assert_eq!(sign_in(&server, &provider, admin).status, 200);
        assert_eq!(token_state(&server, &token), (false, true), "{setting}");
    }
}

/// The admin `blackbeard`, with a new password.
fn signed_in_again(server: &Server) -> Browser {
    let _ = server.run(&["admins", "remove", "blackbeard"]);
    signed_in(server, "blackbeard", "admin")
}

#[test]
fn tokens_pause_until_the_next_sign_in_if_that_is_set() {
    for (setting, refusal, age) in [
        ("", false, false),
        ("pause_tokens = true", true, false),
        ("tokens_need_sign_in = \"30d\"", true, true),
        (
            "pause_tokens = true\ntokens_need_sign_in = \"30d\"",
            true,
            true,
        ),
    ] {
        let (server, provider) = hurried_with(12, setting);
        let admin = json!({"groups": ["linux admins"]});
        let mut mary = browser(&server, &sign_in(&server, &provider, admin.clone()));
        let add = ["tokens", "add", "ci", "--user", "mary", "--facts"];
        let told = server.run(&add).ok();
        let token = told.split_whitespace().find(|w| w.starts_with("cvlt1-"));
        let token = token.unwrap().to_string();
        assert_eq!(token_state(&server, &token), (false, true), "{setting}");

        provider.plays(|play| play.refuses = Some("invalid_grant"));
        moment();
        assert_eq!(mary.get("/").to, "/sign-in");
        assert_eq!(
            token_state(&server, &token),
            (refusal, !refusal),
            "{setting}"
        );
        provider.plays(|play| play.refuses = None);
        assert_eq!(
            token_state(&server, &token),
            (refusal, !refusal),
            "{setting}"
        );
        assert_eq!(sign_in(&server, &provider, admin.clone()).status, 200);
        assert_eq!(token_state(&server, &token), (false, true), "{setting}");

        for (days, is_late) in [(29, false), (31, true)] {
            let database = rusqlite::Connection::open(server.path("data/server.db")).unwrap();
            let sql = "update admins set seen_at = unixepoch() - ?1 * 86400";
            database.execute(sql, [days]).unwrap();
            let paused = age && is_late;
            assert_eq!(
                token_state(&server, &token),
                (paused, !paused),
                "{setting}, {days}"
            );
        }
    }
}
