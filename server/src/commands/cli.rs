//! `caravel-server command`: run commands on hosts, and see how they went.

use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, anyhow, bail};
use caravel_devkit::units::length;
use caravel_protocol::commands::{
    FoundHost, MOST_TEXT, NewCommand, Progress, TIMEOUT, WAIT, start_of_id,
};
use caravel_protocol::follow::{self, How, Source, after_sending, confirm, follow, say_canceled};
use caravel_protocol::{complain, output, say};
use clap::Subcommand;

use super::{add, complete, find};
use crate::cli::Format;
use crate::db::commands::Sender;
use crate::db::{By, Db, State};
use crate::online;
use crate::settings::Settings;
use crate::upgrade_hosts::{self, Fit, Upgrades};

/// How many commands a list has, unless it says how many.
pub const LISTED: u32 = 20;

#[derive(Subcommand)]
pub enum Command {
    /// Run a command as root on hosts, and show what became of it
    ///
    /// The hosts that are online get it at once. The others get it if they are back within `--wait`, and `caravel-server command show`
    /// tells how it went. It is never run twice on a host, whatever happens.
    ///
    /// The exit status is 0 if it succeeded on all hosts, 3 if it failed on one, and 4 if none failed but there is no result from all. It
    /// is 1 if the command was not sent, and 5 if it was, or may have been, but how it went cannot be shown.
    Run {
        /// The command, for `/bin/sh`. With -, it is read from standard input, and is then not in the list of processes, the history of the
        /// shell or the log of `sudo`
        #[arg(value_name = "COMMAND")]
        command: String,
        /// The hosts to run it on. Separate several with commas; `web*` is every host whose name starts with `web`, and `'*'` is all
        #[arg(long, value_name = "HOSTS", value_delimiter = ',', required = true)]
        hosts: Vec<String>,
        /// Do not ask. Without it, this shows the hosts and asks, unless one host was named in full
        #[arg(long, short)]
        yes: bool,
        /// Print the output while it comes, with the name of the host in front of each line
        #[arg(long)]
        stream: bool,
        /// How long it may run, at most 1d. It is stopped then
        #[arg(long, value_name = "TIME", default_value = TIMEOUT, value_parser = length)]
        timeout: Duration,
        /// How long it waits for hosts that are offline, at most 7d. It never runs there after that
        #[arg(long, value_name = "TIME", default_value = WAIT, value_parser = length)]
        wait: Duration,
        /// Keep the text of the command out of the audit log, the journal of the hosts and all lists, for one that holds a password. Its
        /// output is kept as usual
        #[arg(long)]
        sensitive: bool,
        /// How to print. With `--stream`, the JSON goes to standard output, and the rest to standard error
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// List the last commands
    List {
        /// How many of the newest
        #[arg(long, short = 'n', value_name = "NUMBER", default_value_t = LISTED)]
        lines: u32,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Show a command, how it went on each host, and what it printed
    Show {
        /// ID of the command, or its beginning
        id: String,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Cancel a command: it does not start where it waits, and is stopped where it runs
    Cancel {
        /// ID of the command, or its beginning
        id: String,
    },
}

/// Looks at the database, to which the service writes what hosts say.
struct Here<'a> {
    db: &'a Db,
    state_dir: PathBuf,
    command: i64,
    online: Option<Vec<String>>,
    asked: Option<Instant>,
}

impl<'a> Here<'a> {
    fn of(db: &'a Db, state_dir: &Path, command: i64) -> Self {
        Self {
            db,
            state_dir: state_dir.into(),
            command,
            online: None,
            asked: None,
        }
    }

    fn now(&mut self, after: i64) -> Result<Progress> {
        // Asking who is online costs more than the rest.
        if (self.asked).is_none_or(|asked| asked.elapsed() > Duration::from_secs(1)) {
            self.online = online::ask(&self.state_dir);
            self.asked = Some(Instant::now());
        }
        complete(
            self.db.progress(self.command, after)?,
            self.online.as_deref(),
        )
    }
}

impl Source for Here<'_> {
    fn look(&mut self, after: i64, mark: &str) -> Result<Progress> {
        let start = Instant::now();
        loop {
            let progress = self.now(after)?;
            let is_new = progress.mark != mark || !progress.output.is_empty();
            if is_new || start.elapsed() > Duration::from_millis(500) {
                return Ok(progress);
            }
            sleep(Duration::from_millis(30));
        }
    }
}

/// The text of a command: this one, or what is on standard input.
fn text(command: String) -> Result<String> {
    if command != "-" {
        return Ok(command);
    }
    let mut text = String::new();
    let mut input = std::io::stdin().take(MOST_TEXT as u64 + 1);
    input
        .read_to_string(&mut text)
        .context("reading the command from standard input")?;
    Ok(text)
}

fn command(db: &Db, id: &str) -> Result<i64> {
    db.command(&start_of_id(id)?, None)?
        .map_err(|why| anyhow!(why))
}

/// Takes the hosts out of a list that do not need the command, or cannot carry it out, and says so. Returns whether any of them is as it
/// should be already.
type LeaveOut<'a> = &'a dyn Fn(&mut Vec<FoundHost>) -> Result<bool>;

/// Where a command goes, and what is shown.
struct Wanted<'a> {
    hosts: Vec<String>,
    yes: bool,
    how: How,
    leave_out: Option<LeaveOut<'a>>,
}

/// Send `new` to the hosts that are `wanted`, whatever hosts it names itself. Returns the exit status.
fn send(db: &Db, by: &By, settings: &Settings, wanted: Wanted, mut new: NewCommand) -> Result<u8> {
    let Wanted {
        hosts,
        yes,
        how,
        leave_out,
    } = wanted;
    let dir: &Path = &settings.state_dir;
    if !settings.orchestration {
        bail!("commands are turned off, by `orchestration` in server.toml");
    }
    if how.json {
        output::data_only();
    }
    let online = online::ask(dir);
    if online.is_none() {
        complain!(
            "{} the service does not run, so hosts get nothing until it does",
            output::warning()
        );
    }
    let exact = !hosts.iter().any(|host| host.contains('*'));
    let all = |_: &str| true;
    let found = find(db, &hosts, &online.unwrap_or_default(), all)?;
    let mut found = found.map_err(|why| anyhow!(why))?;
    if let Some(leave_out) = leave_out {
        let is_done = leave_out(&mut found)?;
        if found.is_empty() {
            if !is_done {
                bail!("none of these hosts can be upgraded");
            }
            if how.json {
                // As after a command, without what only that has.
                output::data(b"{\n  \"hosts\": [],\n  \"succeeded\": true\n}\n")?;
            }
            return Ok(0);
        }
    }
    new.command = text(new.command)?;
    new.hosts = found.iter().map(|host| host.name.clone()).collect();
    // Before the question, which is about something that can be sent.
    caravel_protocol::commands::check_text(&new.command)?;
    confirm(&found, exact, yes)?;
    let on = settings.orchestration;
    let id = add(db, on, by, &new, &Sender::CommandLine, all)?.map_err(|why| anyhow!(why))?;
    online::tell_of_news(dir);
    let went =
        command(db, id.as_str()).and_then(|number| follow(&mut Here::of(db, dir, number), how));
    Ok(after_sending(&id, went))
}

/// `caravel-server hosts upgrade`. Returns the exit status.
pub fn upgrade(
    db: &Db,
    by: &By,
    settings: &Settings,
    hosts: Vec<String>,
    yes: bool,
    json: bool,
) -> Result<u8> {
    if db.releases()?.is_empty() {
        bail!(
            "the server has no versions of Caravel; `caravel-server releases sync` gets the newest"
        );
    }
    let leave_out = |found: &mut Vec<FoundHost>| {
        let upgrades = Upgrades::read(db)?;
        let all = db.hosts()?;
        let mut is_done = false;
        found.retain(|wanted| {
            let Some(host) = all
                .iter()
                .find(|host| host.name == wanted.name && host.state == State::Managed)
            else {
                return true;
            };
            match upgrades.fit(host) {
                Fit::Yes(_) => return true,
                Fit::UpToDate(version) => {
                    is_done = true;
                    say!("{}: ok, has {version} already", host.name);
                }
                Fit::No(why) => say!("{}: skipped, {why}", host.name),
            }
            false
        });
        Ok(is_done)
    };
    let wanted = Wanted {
        hosts,
        yes,
        how: How {
            stream: false,
            json,
        },
        leave_out: Some(&leave_out),
    };
    send(db, by, settings, wanted, upgrade_hosts::command(vec![]))
}

pub fn run(db: &Db, by: &By, settings: &Settings, wanted: Command) -> Result<u8> {
    let dir: &Path = &settings.state_dir;
    let here = |command| Here::of(db, dir, command);
    match wanted {
        Command::Run {
            command: given,
            hosts,
            yes,
            stream,
            timeout,
            wait,
            sensitive,
            output: format,
        } => {
            let wanted = Wanted {
                hosts,
                yes,
                how: How {
                    stream,
                    json: format == Format::Json,
                },
                leave_out: None,
            };
            let new = NewCommand {
                command: given,
                hosts: vec![],
                sensitive,
                wait: wait.as_secs(),
                timeout: timeout.as_secs(),
            };
            send(db, by, settings, wanted, new)
        }
        Command::List { lines, output } => {
            follow::list(&db.commands(lines, None)?, output == Format::Json)?;
            Ok(0)
        }
        Command::Show { id, output } => {
            follow::show(&mut here(command(db, &id)?), output == Format::Json)?;
            Ok(0)
        }
        Command::Cancel { id } => {
            let Some(id) = db.cancel(by, command(db, &id)?)? else {
                bail!("this command is over already");
            };
            online::tell_of_news(dir);
            say_canceled(&id);
            Ok(0)
        }
    }
}
