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
        let mut grace = browser(
            &fleet.server,
            &sign_in(&fleet.server, &provider, admin.clone()),
        );
        let (command, runs) = sleeper(&fleet.host);
        let id = fleet.runs(&mut grace, &command, "*");
        wait_for("the start", || runs().is_some());

        // The same role again changes nothing.
        assert_eq!(sign_in(&fleet.server, &provider, admin).status, 200);
        sleep(Duration::from_secs(2));
        assert_eq!(fleet.states(&id), ["running", "waiting"]);

        let landed = sign_in(&fleet.server, &provider, json!({"groups": groups}));
        assert_eq!(landed.status, status, "{}", landed.text);
        fleet.ends(&id, why, runs);
        let page = grace.post("/commands/check", &[("token", "x")]);
        assert_eq!(page.status, 403);
    }
}

#[test]
fn who_is_refused_at_the_provider_takes_the_commands_along() {
    let (server, provider) = hurried(12);
    let fleet = Fleet::of(server);
    let admin = json!({"groups": ["linux admins"]});
    let mut grace = browser(&fleet.server, &sign_in(&fleet.server, &provider, admin));
    let (command, runs) = sleeper(&fleet.host);
    let id = fleet.runs(&mut grace, &command, "*");
    wait_for("the start", || runs().is_some());
    moment();
    assert_eq!(grace.get("/").status, 200);
    assert_eq!(fleet.states(&id), ["running", "waiting"]);

    provider.plays(|play| play.refuses = Some("invalid_grant"));
    moment();
    assert_eq!(grace.get("/").to, "/sign-in");
    fleet.ends(&id, "the provider refused the account", runs);
}
