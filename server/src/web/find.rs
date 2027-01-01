//! The search for hosts: what the page needs to filter while somebody types, and expressions over facts.
//!
//! Text is matched in the browser. An expression, in CEL, is evaluated here, as the facts of all hosts are too much for a page.

use std::collections::{BTreeMap, HashSet};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::Result;
use axum::Json;
use axum::extract::{Extension, Query, State};
use axum::response::{IntoResponse, Response};
use caravel_protocol::output::plain;
use cel::common::ast::{EntryExpr, Expr, IdedExpr, LiteralValue, operators};
use cel::{Context, Interrupt, Program, Value};
use serde::{Deserialize, Serialize};
use serde_json::Value as Any;
use tokio::sync::Semaphore;

use super::pages::{self, Row};
use super::{Answer, Shared, User, place};
use crate::db::Db;
use crate::http::{work, work_in};
use crate::limits::lock;
use crate::online;
use crate::rights::Action;
use crate::upgrade_hosts::Upgrades;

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

/// How well a text fits a host: less is better, and with none it does not. The text has to be in the name or the system as it is, as commands
/// go to every host that is found. `hosts.js` has the same rule.
pub fn fit(name: &str, system: Option<&str>, text: &str) -> Option<u8> {
    let (name, text) = (name.to_lowercase(), text.trim().to_lowercase());
    if name == text {
        return Some(0);
    }
    if name.starts_with(&text) {
        return Some(1);
    }
    let has = |system: &str| system.to_lowercase().contains(&text);
    (name.contains(&text) || system.is_some_and(has)).then_some(2)
}

/// What an expression may not have, as the time is limited but not the memory: a value that grows with each step. Twenty steps that double
/// one would end the whole server. So nothing makes a new list or a longer text, and `all`, `exists` and `exists_one` only go through facts, or
/// through a list that is written out. A name in an expression is then always a part of a fact.
fn refuse_growth(expr: &IdedExpr) -> Result<(), &'static str> {
    let all = |parts: &[IdedExpr]| parts.iter().try_for_each(refuse_growth);
    match &expr.expr {
        Expr::Unspecified | Expr::Ident(_) | Expr::Literal(_) => Ok(()),
        Expr::Select(select) => refuse_growth(&select.operand),
        Expr::List(list) => all(&list.elements),
        Expr::Call(call) => {
            // `exists_one` counts with it.
            if call.func_name == operators::ADD && !call.args.iter().any(is_number) {
                return Err("+ is only for numbers here");
            }
            call.target.iter().try_for_each(|t| refuse_growth(t))?;
            all(&call.args)
        }
        Expr::Map(map) => map.entries.iter().try_for_each(|entry| match &entry.expr {
            EntryExpr::MapEntry(entry) => {
                refuse_growth(&entry.key)?;
                refuse_growth(&entry.value)
            }
            EntryExpr::StructField(field) => refuse_growth(&field.value),
        }),
        Expr::Struct(_) => Err("this expression has something that is not for facts"),
        Expr::Comprehension(each) => {
            if matches!(each.accu_init.expr, Expr::List(_) | Expr::Map(_)) {
                return Err("map and filter do not work here; use exists or all");
            }
            if !is_fact(&each.iter_range) && !is_written_out(&each.iter_range) {
                return Err("exists and all need a fact in front of them");
            }
            let parts = [
                &each.iter_range,
                &each.accu_init,
                &each.loop_cond,
                &each.loop_step,
                &each.result,
            ];
            parts.into_iter().try_for_each(refuse_growth)
        }
    }
}

fn is_number(expr: &IdedExpr) -> bool {
    use LiteralValue::{Double, Int, UInt};
    matches!(expr.expr, Expr::Literal(Int(_) | UInt(_) | Double(_)))
}

/// `os`, `os.name`, `disks[0].name`.
fn is_fact(expr: &IdedExpr) -> bool {
    match &expr.expr {
        Expr::Ident(_) => true,
        Expr::Select(select) => is_fact(&select.operand),
        Expr::Call(call) if call.func_name == operators::INDEX => {
            call.args.first().is_some_and(is_fact)
        }
        _ => false,
    }
}

/// Only values that are in the text of the expression, such as `["web1", "web2"]`.
fn is_written_out(expr: &IdedExpr) -> bool {
    match &expr.expr {
        Expr::Literal(_) => true,
        Expr::List(list) => list.elements.iter().all(is_written_out),
        _ => false,
    }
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

/// The names of hosts, or what is wrong with the expression.
pub type Matching = Result<HashSet<String>, String>;

/// The names of the hosts for which an expression is true. Every page that takes an expression has to ask here.
pub async fn matching(app: &Shared, user: &User, q: String) -> Result<Matching, Response> {
    search(app, user, move |db| find(db, &q)).await
}

/// Go through the facts of all hosts. Searches wait for each other, so that they cannot take the whole machine, and first for the others of
/// this account, so that it cannot keep everybody else waiting.
async fn search<T: Send + 'static>(
    app: &Shared,
    user: &User,
    look: impl FnOnce(&Db) -> Result<T> + Send + 'static,
) -> Result<T, Response> {
    let own = {
        let mut all = lock(&app.searches_of);
        let own = all.entry(user.name.clone());
        own.or_insert_with(|| Arc::new(Semaphore::new(1))).clone()
    };
    let places = (place(&own).await?, place(&app.searches).await?);
    let shared = app.clone();
    Ok(work_in(places, move || look(&shared.db)).await?)
}

fn find(db: &Db, q: &str) -> Result<Result<HashSet<String>, String>> {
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
    if let Err(problem) = refuse_growth(program.expression()) {
        return Ok(Err(problem.into()));
    }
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

pub async fn expression(
    State(app): State<Shared>,
    Extension(user): Extension<User>,
    Query(asked): Query<Asked>,
) -> Answer {
    let (hosts, problem) = match matching(&app, &user, asked.q).await? {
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

pub async fn facts(State(app): State<Shared>, Extension(user): Extension<User>) -> Answer {
    let facts = search(&app, &user, all_facts).await?;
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
