//! Whose session a request belongs to, and whether the provider still knows them.

use std::collections::HashMap;
use std::net::IpAddr;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use anyhow::{Context as _, Result};
use axum::response::Response;
use caravel_protocol::{complain, output, say};
use tokio::sync::{Mutex as Turn, Semaphore};
use tokio::time::{sleep, timeout};

use super::oidc::{Again, Grant};
use super::{Shared, busy, by};
use crate::db::{Db, Session};
use crate::http::work;
use crate::limits::lock;
use crate::settings::Limits;

/// What it takes to ask the provider again, for each session of someone who came from there, by its hash. Only in memory: a
/// refresh token on a disk could be stolen from it, or from a backup. So these sessions end when the server stops.
#[derive(Default)]
pub struct Grants(Mutex<HashMap<String, Arc<Turn<Grant>>>>);

impl Grants {
    pub fn add(&self, session: String, grant: Grant) {
        lock(&self.0).insert(session, Arc::new(Turn::new(grant)));
    }

    pub fn remove(&self, session: &str) {
        lock(&self.0).remove(session);
    }

    fn get(&self, session: &str) -> Option<Arc<Turn<Grant>>> {
        lock(&self.0).get(session).cloned()
    }

    /// Forget those of sessions that have ended, also by a command on the server.
    fn tidy(&self, db: &Db, limits: Limits) -> Result<()> {
        // First the lock, so that a session that begins now is not taken for one that has ended.
        let mut all = lock(&self.0);
        if !all.is_empty() {
            let there = db.sessions(limits)?;
            all.retain(|session, _| there.contains(session));
        }
        Ok(())
    }
}

/// Do so every few minutes.
pub async fn tidy(app: Shared) {
    loop {
        sleep(Duration::from_secs(300)).await;
        let app = app.clone();
        // This says itself what went wrong.
        let _ = work(move || app.grants.tidy(&app.db, app.limits)).await;
    }
}

async fn end(app: &Shared, session: &str) -> Result<(), Response> {
    app.grants.remove(session);
    let (app, session) = (app.clone(), session.to_string());
    Ok(work(move || {
        app.db.sign_out(
            &session,
            "server",
            "the server restarted, and has to ask the provider again",
        )
    })
    .await?)
}

/// Whose session this is, if it has not ended. `is_use` says whether this look keeps it from ending: only what a person does may, and
/// not a page that loads itself again. Either way, the provider is asked again when it is time.
pub async fn whose(
    app: &Shared,
    session: &str,
    address: IpAddr,
    is_use: bool,
) -> Result<Option<Session>, Response> {
    let look = |is_use| {
        let (app, session) = (app.clone(), session.to_string());
        work(move || app.db.session(&session, app.limits, is_use))
    };
    let Some(found) = look(is_use).await? else {
        app.grants.remove(session);
        return Ok(None);
    };
    if !found.provided {
        return Ok(Some(found));
    }
    let Some(grant) = app.grants.get(session) else {
        end(app, session).await?;
        return Ok(None);
    };
    // One request asks, and the others of this browser wait here for what comes of it.
    let mut grant = grant.lock_owned().await;
    if !grant.is_due() {
        let left = grant.left().unwrap_or(found.left);
        drop(grant);
        // While this waited, another request may have learned something.
        let found = look(false).await?;
        return Ok(found.map(|found| Session {
            left: found.left.min(left),
            ..found
        }));
    }
    let place = timeout(
        Duration::from_secs(10),
        app.questions_again.clone().acquire_owned(),
    );
    let Ok(Ok(place)) = place.await else {
        return Err(busy());
    };
    let (shared, asked) = (app.clone(), session.to_string());
    // The work has the grant, so it is completed even if the browser goes away meanwhile. Otherwise a new refresh token could get
    // lost after the old one was used up.
    let goes_on = work(move || {
        let _place = place;
        let provider = shared.provider.as_ref().context("no provider")?;
        let name = &found.name;
        match provider.ask_again(&mut grant) {
            Again::Role(role) => {
                let way = by("", address).way;
                let done = (shared.db).asked_again(way, provider.issuer(), grant.subject(), role);
                if done.is_err() {
                    // Or they would keep what they had until the next question.
                    grant.ask_at_once();
                }
                done?;
                if role.is_none() {
                    say!("signed out {name}, who has no role at the provider any more");
                }
                Ok(true)
            }
            Again::Later(why) => {
                complain!(
                    "{} asking the provider about {name} again: {why:#}; their session goes on for now",
                    output::warning()
                );
                Ok(true)
            }
            Again::End(why) => {
                say!("signed out {name}: {why:#}");
                shared
                    .db
                    .sign_out(&asked, "provider", &format!("{why:#}"))?;
                Ok(false)
            }
            Again::Refused(why) => {
                say!("signed out {name}: {why:#}");
                shared.db.refused(&asked, &format!("{why:#}"))?;
                Ok(false)
            }
        }
    });
    if !goes_on.await? {
        app.grants.remove(session);
        return Ok(None);
    }
    Ok(look(false).await?)
}

/// So that strangers who begin to sign in cannot keep those waiting who are.
pub fn places() -> Arc<Semaphore> {
    Arc::new(Semaphore::new(8))
}
