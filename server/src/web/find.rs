//! The search for hosts: what the page needs to filter while somebody types, and expressions over facts.
//!
//! Text is matched in the browser. An expression, in CEL, is evaluated here, as the facts of all hosts are too much for a page.

use std::collections::{BTreeMap, HashSet};
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::Json;
use axum::extract::{Extension, Query, State};
use axum::response::{IntoResponse, Response};
use caravel_protocol::output::plain;
use cel::{Context, Interrupt, Program, Value};
use serde::{Deserialize, Serialize};
use serde_json::Value as Any;

use super::pages::{self, Row};
use super::{Answer, Shared, User};
use crate::db::Db;
use crate::http::work;
use crate::online;
use crate::rights::Action;
use crate::upgrading::Upgrades;

/// Bytes of an expression.
const LONGEST: usize = 1000;
/// Brackets in each other.
const DEEPEST: usize = 30;
/// Reading an expression takes a lot of the stack, and running out of that ends the whole server. The limits above keep it far from this.
const STACK: usize = 128 * 1024 * 1024;
/// For all hosts together.
const TIME: Duration = Duration::from_secs(3);
/// Bytes of facts to read from the database at once.
const PART: usize = 4_000_000;
/// Of a fact, as suggestions.
const VALUES: usize = 100;
/// Different values to count. A fact with more, such as an address, has the first ones.
const MOST_COUNTED: usize = 500;
const MOST_FACTS: usize = 3000;
const LONGEST_VALUE: usize = 80;

/// Whether this is an expression, and not a text to look for. `hosts.js` has the same rule.
pub fn is_expression(q: &str) -> bool {
    ["==", "!=", "<", ">", "&&", "||", "(", "!"]
        .iter()
        .any(|sign| q.contains(sign))
        || q.contains(" in ")
}

struct Deadline(Instant);

impl Interrupt for Deadline {
    fn is_interrupted(&self) -> bool {
        Instant::now() > self.0
    }
}

/// The facts of all hosts that have joined, a part at a time.
fn each_host(db: &Db, mut with: impl FnMut(String, Any) -> bool) -> Result<()> {
    let mut after = String::new();
    loop {
        let part = db.facts_of(|_| true, &after, PART)?;
        for host in part.hosts {
            after.clone_from(&host.name);
            let facts = host.facts.and_then(|f| serde_json::from_str(&f).ok());
            if !with(host.name, facts.unwrap_or(Any::Null)) {
                return Ok(());
            }
        }
        if !part.more {
            return Ok(());
        }
    }
}

/// The names of the hosts for which an expression is true, or what is wrong with it.
pub fn matching(db: &Db, q: &str) -> Result<Result<HashSet<String>, String>> {
    if q.len() > LONGEST {
        return Ok(Err("this expression is too long".into()));
    }
    let mut depth = 0_usize;
    for c in q.chars() {
        match c {
            '(' | '[' | '{' => depth += 1,
            ')' | ']' | '}' => depth = depth.saturating_sub(1),
            _ => {}
        }
        if depth > DEEPEST {
            return Ok(Err(
                "this expression has too many brackets in each other".into()
            ));
        }
    }
    let done = std::thread::scope(|scope| {
        let thread = std::thread::Builder::new().stack_size(STACK);
        Ok::<_, std::io::Error>(thread.spawn_scoped(scope, || evaluate(db, q))?.join())
    })?;
    done.unwrap_or_else(|_| Ok(Err("this expression cannot be read".into())))
}

fn evaluate(db: &Db, q: &str) -> Result<Result<HashSet<String>, String>> {
    let program = match Program::compile(q) {
        Ok(program) => program,
        Err(_) => return Ok(Err("this expression is not complete".into())),
    };
    let deadline = Deadline(Instant::now() + TIME);
    let mut found = HashSet::new();
    let mut is_late = false;
    each_host(db, |name, facts| {
        let mut context = Context::default();
        context.set_interrupt(&deadline);
        for (fact, value) in facts.as_object().into_iter().flatten() {
            // What cannot be a variable is as good as missing.
            let _ = context.add_variable(fact.as_str(), value);
        }
        // An error is mostly a fact that this host does not have, so it does not fit.
        if matches!(program.execute(&context), Ok(Value::Bool(true))) {
            found.insert(name);
        }
        is_late = deadline.is_interrupted();
        !is_late
    })?;
    Ok(match is_late {
        true => Err("this expression takes too long".into()),
        false => Ok(found),
    })
}

#[derive(Deserialize)]
pub struct Asked {
    q: String,
}

#[derive(Serialize)]
struct Found {
    hosts: HashSet<String>,
    problem: Option<String>,
}

pub async fn expression(State(app): State<Shared>, Query(asked): Query<Asked>) -> Answer {
    // They wait for each other, so that they cannot take all threads.
    let _place = app.searches.acquire().await;
    let shared = app.clone();
    let (hosts, problem) = match work(move || matching(&shared.db, &asked.q)).await? {
        Ok(hosts) => (hosts, None),
        Err(problem) => (HashSet::new(), Some(problem)),
    };
    Ok(Json(Found { hosts, problem }).into_response())
}

#[derive(Serialize)]
struct List {
    /// The secret of the forms.
    token: String,
    /// Whether they may run commands.
    runs: bool,
    hosts: Vec<Row>,
}

pub async fn list(State(app): State<Shared>, Extension(user): Extension<User>) -> Answer {
    let list = work(move || {
        let mut hosts = app.db.hosts()?;
        online::mark(&mut hosts, Some(app.online.ids()));
        let upgrades = Upgrades::read(&app.db)?;
        Ok(List {
            token: user.form.clone(),
            runs: user.may(Action::RunCommands),
            hosts: pages::rows(&user, &hosts, &upgrades),
        })
    });
    Ok(Json(list.await?).into_response())
}

/// A fact that hosts have, for suggestions.
#[derive(Serialize, Default)]
struct Fact {
    /// `text`, `number` or `yes or no`.
    kind: &'static str,
    /// As they are written in an expression, the most common first.
    values: Vec<String>,
    #[serde(skip)]
    counted: BTreeMap<String, usize>,
}

fn is_name(text: &str) -> bool {
    let mut chars = text.chars();
    chars
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

/// Note every single value below this one. Lists are left out, as nobody writes the number of an entry.
fn note(facts: &mut BTreeMap<String, Fact>, path: &str, value: &Any) {
    let kind = match value {
        Any::Object(map) => {
            for (name, value) in map.iter().filter(|(name, _)| is_name(name)) {
                let path = match path {
                    "" => name.clone(),
                    _ => format!("{path}.{name}"),
                };
                note(facts, &path, value);
            }
            return;
        }
        Any::String(_) => "text",
        Any::Number(_) => "number",
        Any::Bool(_) => "yes or no",
        Any::Null | Any::Array(_) => return,
    };
    if !facts.contains_key(path) && facts.len() >= MOST_FACTS {
        return;
    }
    let fact = facts.entry(path.into()).or_default();
    fact.kind = kind;
    let value = value.to_string();
    // One with hidden characters could look like another.
    if value.len() <= LONGEST_VALUE
        && plain(&value, LONGEST_VALUE) == value
        && (fact.counted.len() < MOST_COUNTED || fact.counted.contains_key(&value))
    {
        *fact.counted.entry(value).or_default() += 1;
    }
}

fn all_facts(db: &Db) -> Result<BTreeMap<String, Fact>> {
    let mut facts = BTreeMap::new();
    each_host(db, |_, of_host| {
        note(&mut facts, "", &of_host);
        true
    })?;
    for fact in facts.values_mut() {
        let mut values: Vec<_> = std::mem::take(&mut fact.counted).into_iter().collect();
        values.sort_by_key(|(_, count)| std::cmp::Reverse(*count));
        fact.values = values.into_iter().take(VALUES).map(|(v, _)| v).collect();
    }
    Ok(facts)
}

pub async fn facts(State(app): State<Shared>) -> Answer {
    let _place = app.searches.acquire().await;
    let shared = app.clone();
    let facts = work(move || all_facts(&shared.db)).await?;
    Ok(Json(facts).into_response())
}

/// A file of ours, or one of the libraries in `vendor/`, which are listed in `docs/dev/SERVER_SECURITY.md`.
pub fn script(text: &'static str) -> Response {
    let kind = [(
        axum::http::header::CONTENT_TYPE,
        "text/javascript; charset=utf-8",
    )];
    (kind, text).into_response()
}
