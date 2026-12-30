//! `caravel command`: run commands on hosts of a server from another computer, with an access token.

use std::io::Read as _;
use std::path::PathBuf;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::commands::{
    FoundHost, Listed, Look, MOST_TEXT, MadeCommand, NamedCommand, NewCommand, Progress, TIMEOUT,
    WAIT, WantedHosts, check_text, start_of_id,
};
use caravel_protocol::complain;
use caravel_protocol::follow::{
    self, How, NOT_SHOWN, Source, after_sending, confirm, follow, say_canceled,
};
use caravel_protocol::messages::PORT;
use clap::{Args, Subcommand};
use serde::Serialize;
use serde::de::DeserializeOwned;

use super::Format;
use crate::config::Server;
use crate::output;
use crate::uplink::access::{Access, use_token_file};
use crate::uplink::client::Failure;
use crate::uplink::modules::patiently;
use caravel_devkit::units::length;

pub const HELP: &str = "Run commands on the hosts of a caravel-server, and see how they went.

  caravel command run 'systemctl is-active nginx' --hosts 'web*' --server caravel.example.org

This needs an access token, which an admin makes on the server with `caravel-server tokens add NAME --command HOSTS`. It
only works on the hosts that are named there, and sees only commands that were sent with it. On the server itself,
`caravel-server command` does the same without a token.";

/// The largest answer: some output, and how it stands on all hosts.
const MOST: u64 = 64 * 1024 * 1024;

/// Where to send it.
#[derive(Args)]
pub struct Where {
    /// Name or IP address of the server
    #[arg(long, value_name = "HOST")]
    server: String,
    /// Port of the server
    #[arg(long, default_value_t = PORT)]
    port: u16,
    /// File with the access token, or - to read it from standard input. Without this, it is in ~/.config/caravel/token
    #[arg(long, value_name = "FILE")]
    token_file: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Run a command as root on hosts, and show what became of it
    ///
    /// The hosts that are online get it at once. The others get it if they are back within `--wait`, and `caravel command show` tells how it
    /// went. It is never run twice on a host, whatever happens.
    ///
    /// The exit status is 0 if it succeeded on all hosts, 3 if it failed on one, and 4 if none failed but there is no result from all. It
    /// is 1 if the command was not sent, and 5 if it was, or may have been, but how it went cannot be shown.
    Run {
        /// The command, for `/bin/sh`. With -, it is read from standard input, and is then not in the list of processes or the history of the
        /// shell
        #[arg(value_name = "COMMAND")]
        command: String,
        /// The hosts to run it on. Separate several with commas; `web*` is every host whose name starts with `web`, and `'*'` is all that
        /// the access token is for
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
        #[command(flatten)]
        at: Where,
    },
    /// List the last 20 commands that were sent with this access token
    List {
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
        #[command(flatten)]
        at: Where,
    },
    /// Show a command, how it went on each host, and what it printed
    Show {
        /// ID of the command, or its beginning
        id: String,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
        #[command(flatten)]
        at: Where,
    },
    /// Cancel a command: it does not start where it waits, and is stopped where it runs
    Cancel {
        /// ID of the command, or its beginning
        id: String,
        #[command(flatten)]
        at: Where,
    },
}

/// A server, and what to show it.
struct Remote {
    server: Server,
    access: Access,
}

impl Remote {
    fn new(at: Where) -> Result<Self> {
        use_token_file(at.token_file);
        let server = Server {
            host: at.server,
            port: at.port,
            // This computer is not a host here.
            package_info: false,
            orchestration: false,
        };
        server.check()?;
        let access = Access::with_token(&server)?;
        Ok(Self { server, access })
    }

    /// On a new connection each time, as the server ends those without a certificate after a while.
    fn ask<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T> {
        self.send(path, body)
            .with_context(|| format!("asking {}", self.server.address()))
    }

    fn send<T: DeserializeOwned>(&self, path: &str, body: &impl Serialize) -> Result<T, Failure> {
        let token = self.access.token().context("there is no access token")?;
        let client = self.access.client(&self.server)?;
        client.ask_with(token, &format!("commands/{path}"), body, MOST)
    }
}

/// Looks at one command.
struct There<'a> {
    remote: &'a Remote,
    id: String,
}

impl Source for There<'_> {
    fn look(&mut self, after: i64, mark: &str) -> Result<Progress> {
        let look = Look {
            id: self.id.clone(),
            after,
            mark: mark.into(),
        };
        // Looking again does no harm, while sending a command again would.
        patiently(|| self.remote.send("look", &look))
            .with_context(|| format!("asking {}", self.remote.server.address()))
    }
}

pub fn run(command: Command) -> Result<u8> {
    let is_json = |format: Format| matches!(format, Format::Json);
    match command {
        Command::Run {
            command,
            hosts,
            yes,
            stream,
            timeout,
            wait,
            sensitive,
            output: format,
            at,
        } => {
            let json = is_json(format);
            if json {
                output::data_only();
            }
            if command == "-" && at.token_file.as_ref().is_some_and(|f| f.as_os_str() == "-") {
                bail!("only one of the command and the access token can come from standard input");
            }
            let command = match command.as_str() {
                "-" => {
                    let mut text = String::new();
                    let mut input = std::io::stdin().take(MOST_TEXT as u64 + 1);
                    input
                        .read_to_string(&mut text)
                        .context("reading the command from standard input")?;
                    text
                }
                _ => command,
            };
            // It should not even get to the server.
            check_text(&command)?;
            let remote = Remote::new(at)?;
            let exact = !hosts.iter().any(|host| host.contains('*'));
            let found: Vec<FoundHost> = remote.ask("hosts", &WantedHosts { hosts })?;
            confirm(&found, exact, yes)?;
            let new = NewCommand {
                command,
                hosts: found.into_iter().map(|host| host.name).collect(),
                sensitive,
                wait: wait.as_secs(),
                timeout: timeout.as_secs(),
            };
            let made: MadeCommand = match remote.send("run", &new) {
                // Whether it got there is not known. A script must not take this for a command that was not sent.
                Err(Failure::Unreachable(why)) => {
                    complain!(
                        "{} the command may have been sent, but the server did not say so; look at `caravel command list` before \
                         sending it again: {why}",
                        output::error()
                    );
                    return Ok(NOT_SHOWN);
                }
                made => made.with_context(|| format!("asking {}", remote.server.address()))?,
            };
            let mut there = There {
                remote: &remote,
                id: made.id.as_str().into(),
            };
            let how = How { stream, json };
            Ok(after_sending(&made.id, follow(&mut there, how)))
        }
        Command::List { output, at } => {
            let listed: Vec<Listed> = Remote::new(at)?.ask("list", &())?;
            follow::list(&listed, is_json(output))?;
            Ok(0)
        }
        Command::Show { id, output, at } => {
            let (id, remote) = (start_of_id(&id)?, &Remote::new(at)?);
            follow::show(&mut There { remote, id }, is_json(output))?;
            Ok(0)
        }
        Command::Cancel { id, at } => {
            let id = start_of_id(&id)?;
            let made: MadeCommand = Remote::new(at)?.ask("cancel", &NamedCommand { id })?;
            say_canceled(&made.id);
            Ok(0)
        }
    }
}
