//! Follow a command that runs on hosts, and show how it went. The same on the server and on a laptop.

use std::collections::{BTreeMap, HashMap};
use std::time::{Duration, Instant};

use anyhow::{Result, bail};
use caravel_devkit::command::{handle_signals, interrupted};
use serde_json::{Value, json};
use time::OffsetDateTime;

use crate::commands::{FoundHost, Id, Listed, MOST_KEPT, OnHost, Progress, Sent, State, Stream};
use crate::output::{self, Color, can_ask, clean, duration, paint, plain};
use crate::time::{readable, with_date};

/// How `command run` ends, besides 1 for a command that was not sent, and 2 for a mistake in the arguments.
pub const ALL_SUCCEEDED: u8 = 0;
pub const SOME_FAILED: u8 = 3;
pub const SOME_UNKNOWN: u8 = 4;
/// It was sent, or may have been, but how it went cannot be shown.
pub const NOT_SHOWN: u8 = 5;
/// As a shell says it of whatever Ctrl+C ended.
pub const NOT_WATCHED: u8 = 130;

/// An agent that starts again is back before this.
const LOST: Duration = Duration::from_secs(60);
/// How long a host that is online may take to get the command.
const SLOW: Duration = Duration::from_secs(10);
/// A line that is longer is shown in parts.
const LINE: usize = 64 * 1024;

/// Where to look for what is new.
pub trait Source {
    /// How the command stands, with the output after this number. It may wait a moment if the mark is still right.
    fn look(&mut self, after: i64, mark: &str) -> Result<Progress>;
}

#[derive(Clone, Copy)]
pub struct How {
    /// Print the output as it comes.
    pub stream: bool,
    /// Print a report as JSON at the end.
    pub json: bool,
}

/// What a host printed.
#[derive(Default)]
struct Output {
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

impl Output {
    fn of(&mut self, stream: Stream) -> &mut Vec<u8> {
        match stream {
            Stream::Stdout => &mut self.stdout,
            Stream::Stderr => &mut self.stderr,
        }
    }
}

/// Text of a host for a terminal. Unlike [`clean`] alone, it leaves no colors either: a host could write a line that looks like one of
/// Caravel.
fn shown(bytes: &[u8]) -> String {
    let text = String::from_utf8_lossy(bytes).replace("\r\n", "\n");
    clean(&text.replace('\x1b', "\\u{1b}"))
}

/// Whole lines of what hosts print, each with the name of the host in front.
#[derive(Default)]
struct Lines(BTreeMap<(String, Stream), Vec<u8>>);

impl Lines {
    fn add(&mut self, host: &str, stream: Stream, data: &[u8]) -> Vec<String> {
        let begun = self.0.entry((host.into(), stream)).or_default();
        begun.extend(data);
        let mut lines = vec![];
        while let Some(end) = begun
            .iter()
            .position(|b| *b == b'\n')
            .or((begun.len() > LINE).then_some(LINE))
        {
            let line: Vec<u8> = begun.drain(..=end).collect();
            lines.push(line_of(host, line.strip_suffix(b"\n").unwrap_or(&line)));
        }
        lines
    }

    /// What has no end of a line.
    fn rest(&mut self) -> Vec<String> {
        let rest = std::mem::take(&mut self.0).into_iter();
        let rest = rest.filter(|(_, text)| !text.is_empty());
        rest.map(|((host, _), text)| line_of(&host, &text))
            .collect()
    }
}

fn line_of(host: &str, line: &[u8]) -> String {
    let line = line.strip_suffix(b"\r").unwrap_or(line);
    format!("{host}: {}", shown(line))
}

/// Ask whether to run it on these hosts, unless that is settled. `exact` says that each was named in full.
pub fn confirm(hosts: &[FoundHost], exact: bool, yes: bool) -> Result<()> {
    if yes || (hosts.len() == 1 && exact) {
        return Ok(());
    }
    if !can_ask() {
        let n = hosts.len();
        bail!("this would run on {n} hosts; add --yes, as nobody is there to ask");
    }
    say!("This runs as root on:");
    for host in hosts {
        let offline = if host.online { "" } else { "  (offline)" };
        say!("  {}{offline}", host.name);
    }
    let question = match hosts.len() {
        1 => "Run it on this host? [y/N] ".to_string(),
        n => format!("Run it on these {n} hosts? [y/N] "),
    };
    if !output::agrees(&question, false)? {
        bail!("not sent");
    }
    Ok(())
}

/// The exit status after a command was sent. An error then must not look like a command that was not sent, as a script could send
/// that again.
pub fn after_sending(id: &Id, went: Result<u8>) -> u8 {
    went.unwrap_or_else(|e| {
        complain!(
            "{} the command was sent, and its ID is {}, but this cannot show more of it: {e:#}",
            output::error(),
            id.short()
        );
        NOT_SHOWN
    })
}

/// Watch a command until there is no more to wait for, and print how it went. Returns the exit status.
pub fn follow(source: &mut dyn Source, how: How) -> Result<u8> {
    handle_signals()?;
    let start = Instant::now();
    let (mut after, mut mark) = (0, String::new());
    let (mut all, mut lines) = (HashMap::<String, Output>::new(), Lines::default());
    let mut lost: HashMap<String, Instant> = HashMap::new();
    let last = loop {
        let progress = source.look(after, &mark)?;
        for printed in &progress.output {
            if how.stream {
                for line in lines.add(&printed.host, printed.stream, &printed.data.0) {
                    say!("{line}");
                }
            }
            if how.json || !how.stream {
                let output = all.entry(printed.host.clone()).or_default();
                output.of(printed.stream).extend(&printed.data.0);
            }
        }
        if progress.more {
            after = progress.after;
            continue;
        }
        let mut waits = false;
        for host in &progress.hosts {
            let offline = host.online != Some(true);
            waits |= match host.state {
                State::Waiting => !offline && host.error.is_none() && start.elapsed() < SLOW,
                State::Running if offline => {
                    let since = lost.entry(host.name.clone()).or_insert_with(Instant::now);
                    since.elapsed() < LOST
                }
                State::Running => {
                    lost.remove(&host.name);
                    true
                }
                _ => false,
            };
        }
        if !waits {
            break progress;
        }
        if interrupted() {
            let id = progress.sent.id.short();
            complain!("no longer watching; the command goes on, and its ID is {id}");
            return Ok(NOT_WATCHED);
        }
        (after, mark) = (progress.after, progress.mark);
    };
    for line in lines.rest() {
        say!("{line}");
    }
    match how.json {
        true => output::data(safe(&report(&last, &mut all))?.as_bytes())?,
        false => {
            let output = (!how.stream).then_some(&all);
            print_hosts(&last, output);
            let answered = last.hosts.iter().filter(|h| answered(h.state)).count();
            let (n, took) = (last.hosts.len(), duration(millis(start.elapsed())));
            let hosts = if n == 1 { "host" } else { "hosts" };
            let mut line = format!("{answered} of {n} {hosts} answered in {took}");
            if last.hosts.iter().any(|h| !h.state.is_final()) {
                line += &format!("; the ID of the command is {}", last.sent.id.short());
            }
            say!("{line}");
        }
    }
    Ok(status(&last.hosts))
}

fn millis(time: Duration) -> u64 {
    u64::try_from(time.as_millis()).unwrap_or(u64::MAX)
}

/// Whether this comes from the host.
fn answered(state: State) -> bool {
    matches!(
        state,
        State::Ok | State::Failed | State::TimedOut | State::Refused
    )
}

/// The exit status. A failure counts more than what is not known.
pub fn status(hosts: &[OnHost]) -> u8 {
    let any = |states: &[State]| hosts.iter().any(|h| states.contains(&h.state));
    if any(&[
        State::Failed,
        State::TimedOut,
        State::Refused,
        State::Canceled,
    ]) {
        SOME_FAILED
    } else if hosts.iter().all(|h| h.state == State::Ok) {
        ALL_SUCCEEDED
    } else {
        SOME_UNKNOWN
    }
}

/// Such as `failed 3`, and what there is to say about it.
pub fn word(host: &OnHost, until: OffsetDateTime) -> (String, Color, Option<String>) {
    let offline = host.online != Some(true);
    let late = || Some(format!("waits until {}", readable(until)));
    let (word, color, why) = match host.state {
        State::Ok => ("ok".into(), Color::Green, None),
        State::Failed => {
            let code = host.code.map_or(String::new(), |code| format!(" {code}"));
            (format!("failed{code}"), Color::Red, None)
        }
        State::TimedOut => ("timed out".into(), Color::Red, None),
        State::Refused => ("refused".into(), Color::Red, None),
        State::Canceled => ("canceled".into(), Color::Bold, None),
        State::Expired => ("expired".into(), Color::Bold, None),
        State::Unknown => ("unknown".into(), Color::Bold, None),
        State::Waiting if offline => ("offline".into(), Color::Bold, late()),
        State::Waiting => ("waiting".into(), Color::Bold, late()),
        State::Running if offline => {
            let why = "not connected; it says how it went once it is back";
            ("running".into(), Color::Bold, Some(why.into()))
        }
        State::Running => ("running".into(), Color::Bold, None),
    };
    let said = host.error.as_ref().map(|e| plain(e, 300));
    (word, color, said.or(why))
}

/// How much of the output is not here, if any.
fn missing(host: &OnHost, output: &Output) -> Option<String> {
    let here = (output.stdout.len() + output.stderr.len()) as u64;
    let gone = (host.stdout_bytes + host.stderr_bytes).saturating_sub(here);
    let most = MOST_KEPT / 1024 / 1024;
    (gone > 0).then(|| {
        format!(
            "({gone} bytes of the output are not here; at most {most} MB of each stream is kept)"
        )
    })
}

/// One host after the other. `output` is what they printed, if that is to be shown.
fn print_hosts(progress: &Progress, output: Option<&HashMap<String, Output>>) {
    let words: Vec<_> = progress
        .hosts
        .iter()
        .map(|host| word(host, progress.sent.until))
        .collect();
    let widest = |all: &mut dyn Iterator<Item = usize>| all.max().unwrap_or(0);
    let names = widest(&mut progress.hosts.iter().map(|h| h.name.len()));
    let states = widest(&mut words.iter().map(|(word, ..)| word.len()));
    let nothing = Output::default();
    for (host, (word, color, why)) in progress.hosts.iter().zip(&words) {
        let printed = output.map(|all| all.get(&host.name).unwrap_or(&nothing));
        let mut text = String::new();
        if let Some(printed) = printed {
            for part in [&printed.stdout, &printed.stderr] {
                let part = shown(part);
                text += &part;
                if !part.is_empty() && !part.ends_with('\n') {
                    text.push('\n');
                }
            }
            if let Some(missing) = missing(host, printed) {
                text += &missing;
            }
        }
        let text = text.trim_end();
        let mut line = format!(
            "{:<names$}  {}{}",
            host.name,
            paint(output::Stream::Out, *color, word),
            " ".repeat(states - word.len())
        );
        let one_line = why.is_none() && !text.contains('\n');
        if let Some(why) = why {
            line += &format!("  {why}");
        } else if one_line {
            line += &format!("  {text}");
        }
        say!("{}", line.trim_end());
        if !one_line && !text.is_empty() {
            for line in text.lines() {
                say!("  {line}");
            }
        }
    }
}

/// Everything about a command, as JSON.
fn report(progress: &Progress, output: &mut HashMap<String, Output>) -> Value {
    let hosts = progress.hosts.iter().map(|host| {
        let output = output.remove(&host.name).unwrap_or_default();
        let mut value = json!(host);
        value["stdout"] = json!(String::from_utf8_lossy(&output.stdout));
        value["stderr"] = json!(String::from_utf8_lossy(&output.stderr));
        value
    });
    let hosts: Vec<Value> = hosts.collect();
    let mut value = json!(progress.sent);
    value["succeeded"] = json!(status(&progress.hosts) == ALL_SUCCEEDED);
    value["hosts"] = json!(hosts);
    value
}

/// JSON, with everything that a terminal could act on written as an escape.
fn safe(value: &Value) -> Result<String> {
    let mut text = String::new();
    for c in serde_json::to_string_pretty(value)?.chars() {
        match (c != '\n' && c.is_control()) || output::is_hidden(c) {
            // All of these can only be in strings, and have four digits.
            true => text += &format!("\\u{:04x}", u32::from(c)),
            false => text.push(c),
        }
    }
    Ok(text + "\n")
}

/// Print one command with its results.
pub fn show(source: &mut dyn Source, json: bool) -> Result<()> {
    let mut all = HashMap::<String, Output>::new();
    let mut after = 0;
    let progress = loop {
        let progress = source.look(after, "")?;
        for printed in &progress.output {
            let output = all.entry(printed.host.clone()).or_default();
            output.of(printed.stream).extend(&printed.data.0);
        }
        if !progress.more {
            break progress;
        }
        after = progress.after;
    };
    if json {
        return output::data(safe(&report(&progress, &mut all))?.as_bytes());
    }
    let sent = &progress.sent;
    say!("{}", sent.id.as_str());
    say!(
        "  sent     {}, by {}",
        with_date(sent.made_at),
        plain(&sent.by, 60)
    );
    say!("  command  {}", text_of(sent, usize::MAX));
    say!("");
    print_hosts(&progress, Some(&all));
    Ok(())
}

/// What to show of the text of a command.
fn text_of(sent: &Sent, most: usize) -> String {
    match &sent.command {
        Some(text) => {
            let written_out = |c: char| match output::is_blank(c) && c != '\r' {
                true => c.escape_default().to_string(),
                false => c.to_string(),
            };
            let text: String = plain(text, most).chars().map(written_out).collect();
            text
        }
        None => "(sensitive)".into(),
    }
}

/// Print a list of commands, the newest last.
pub fn list(commands: &[Listed], json: bool) -> Result<()> {
    if json {
        return output::data(safe(&json!(commands))?.as_bytes());
    }
    if commands.is_empty() {
        say!("no command was sent yet");
    }
    for Listed { sent, hosts } in commands {
        let hosts = hosts.iter().map(|(state, n)| {
            let state = state.replace('_', " ");
            format!("{n} {state}")
        });
        let hosts = hosts.collect::<Vec<_>>().join(", ");
        let (at, by) = (with_date(sent.made_at), plain(&sent.by, 60));
        let (id, text) = (sent.id.short(), text_of(sent, 60));
        say!("{id}  {at}  {by}  {hosts}: {text}");
    }
    Ok(())
}

/// Say what became of a request to cancel.
pub fn say_canceled(id: &Id) {
    say!("canceled {}; hosts that run it already stop it", id.short());
}

#[cfg(test)]
mod tests {
    use super::*;

    fn host(state: State, online: bool) -> OnHost {
        OnHost {
            name: "web1".into(),
            state,
            online: Some(online),
            code: (state == State::Failed).then_some(3),
            error: None,
            duration_ms: None,
            stdout_bytes: 0,
            stderr_bytes: 0,
        }
    }

    #[test]
    fn a_command_is_what_it_looks_like() {
        let sent = |text: &str| Sent {
            id: Id::random().unwrap(),
            command: Some(text.into()),
            sensitive: false,
            by: "blackbeard".into(),
            made_at: OffsetDateTime::UNIX_EPOCH,
            until: OffsetDateTime::UNIX_EPOCH,
            timeout_seconds: 1,
        };
        for (text, shown) in [
            ("ls -l\nid", "ls -l id"),
            ("rm\u{3164}/x", "rm\\u{3164}/x"),
            ("a\u{e0041}b\u{a0}c", "a\\u{e0041}b\\u{a0}c"),
        ] {
            assert_eq!(text_of(&sent(text), 99), shown);
        }
    }

    #[test]
    fn nothing_but_a_success_everywhere_is_a_success() {
        use State::*;
        let status = |states: &[State]| {
            let hosts: Vec<_> = states.iter().map(|s| host(*s, true)).collect();
            super::status(&hosts)
        };
        assert_eq!(status(&[Ok, Ok]), 0);
        for bad in [Failed, TimedOut, Refused, Canceled] {
            assert_eq!(status(&[Ok, bad, Unknown]), 3, "{bad:?}");
        }
        for silent in [Waiting, Running, Expired, Unknown] {
            assert_eq!(status(&[Ok, silent]), 4, "{silent:?}");
        }
    }

    #[test]
    fn a_host_cannot_write_as_another_one() {
        let mut lines = Lines::default();
        assert!(lines.add("a", Stream::Stdout, b"half").is_empty());
        let got = lines.add(
            "a",
            Stream::Stdout,
            b"\nb: ok\r\n\x1b[1;32mok\x1b[0m\rb: x\n\xe2\x80\xae",
        );
        assert_eq!(
            got,
            ["a: half", "a: b: ok", "a: \\u{1b}[1;32mok\\u{1b}[0m\\rb: x"]
        );
        assert_eq!(lines.rest(), ["a: \\u{202e}"]);
        let long = lines.add("a", Stream::Stderr, &vec![b'x'; LINE + 10]);
        assert_eq!((long.len(), lines.rest().len()), (1, 1));
    }

    #[test]
    fn json_holds_nothing_that_a_terminal_acts_on() {
        let text = safe(&json!({"a": "\x1b[2J\u{9b}1m\u{202e}\u{7f}é\n"})).unwrap();
        assert!(text.chars().all(|c| c == '\n' || !c.is_control()), "{text}");
        assert!(!text.contains('\u{202e}'));
        let value: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(value["a"], "\x1b[2J\u{9b}1m\u{202e}\u{7f}é\n");
    }
}
