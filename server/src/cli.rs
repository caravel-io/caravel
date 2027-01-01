//! The command line of the server. It works on the database directly, as the user of the service.

use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages::{Fingerprint, host_name};
use caravel_protocol::output::{self, plain};
use caravel_protocol::time::{readable, with_date};
use caravel_protocol::{complain, say};
use clap::{Args, Parser, Subcommand, ValueEnum};
use serde_json::Value;
use time::OffsetDateTime;

use crate::accounts;
use crate::backup;
use crate::ca::Ca;
use crate::commands;
use crate::db::{By, Db, Host, State, has_no_end};
use crate::http;
use crate::installing;
use crate::joining::read_psk;
use crate::modules::{self, cli::Modules};
use crate::online;
use crate::packages;
use crate::releases::{self, Releases};
use crate::rights::{Action, Rights, Role};
use crate::settings::{self, Settings};
use crate::setup;
use crate::text::{ago, describe, json};
use crate::tokens::{self, NewToken};
use crate::upgrade_self;
use crate::web::certificate;

/// The server for Caravel: hosts join it, and it keeps their reports.
#[derive(Parser)]
#[command(version, about)]
pub struct Cli {
    #[command(subcommand)]
    pub command: Command,
    /// Use this file for the settings, instead of /etc/caravel/server.toml
    #[arg(long, global = true, value_name = "FILE")]
    pub config: Option<PathBuf>,
}

#[derive(Subcommand)]
pub enum Command {
    /// Set up the server: its CA, database, pre-shared key and settings
    Init {
        /// Names or IP addresses that hosts use to reach this server
        #[arg(required = true, value_name = "NAME")]
        names: Vec<String>,
    },
    /// Run the server here. The systemd service does this
    Run,
    /// List the hosts, also with `--output json`, let them in, and remove them
    #[command(args_conflicts_with_subcommands = true)]
    Hosts {
        #[command(subcommand)]
        command: Option<Hosts>,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Run commands on hosts, and see how they went
    #[command(subcommand)]
    Command(commands::cli::Command),
    /// Show the packages that hosts have installed, as of their last reports. Needs the name of a package,
    /// `--hosts`, or both
    Packages {
        /// Name of the package. `*` stands for any text, as in 'openssl*'
        #[arg(required_unless_present = "hosts")]
        name: Option<String>,
        /// Only these hosts. Separate several with commas; `web*` is every host whose name starts with
        /// `web`
        #[arg(long, value_name = "NAMES", value_delimiter = ',')]
        hosts: Vec<String>,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// List who can sign in to the web GUI, add people, and remove them
    #[command(args_conflicts_with_subcommands = true)]
    Admins {
        #[command(subcommand)]
        command: Option<Admins>,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// List the access tokens, make one, and remove them. `caravel validate --server` and `caravel
    /// module publish` need one
    #[command(args_conflicts_with_subcommands = true)]
    Tokens {
        #[command(subcommand)]
        command: Option<Tokens>,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// List the modules that the server keeps, add versions, remove them, and get new releases of others
    #[command(args_conflicts_with_subcommands = true)]
    Modules {
        #[command(subcommand)]
        command: Option<Modules>,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// List the versions of Caravel that hosts can get here, get new ones, and remove them
    #[command(args_conflicts_with_subcommands = true)]
    Releases {
        #[command(subcommand)]
        command: Option<Releases>,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Upgrade this server to the newest version of caravel-server, if it is from a package
    ///
    /// It gets the package from GitHub, checks who signed it, and tries it with the settings and the database before it installs it. The
    /// server then starts again. Hosts connect again by themselves.
    Upgrade {
        /// Started by systemd, as the web GUI asked for it
        #[arg(long, hide = true)]
        requested: bool,
    },
    /// Say whether this version works with the settings and the database here. Another version runs it before it installs this one
    #[command(hide = true)]
    Ready,
    /// Print the command that installs Caravel on a host and has it join this server
    ///
    /// Run it on the host. It holds no secret, and is the same for all hosts. Add `-s -- --psk-file FILE` at its end for a host that has the
    /// pre-shared key in a file. Without that, the host waits for approval. It needs `curl`, and a version of Caravel on this server: see
    /// `caravel-server releases`.
    InstallCommand {
        /// Print one that first checks that the script is the one of this server
        #[arg(long)]
        verify: bool,
        /// The name or IP address under which hosts reach this server. The first of `names` in server.toml, unless given
        name: Option<String>,
    },
    /// The pre-shared key, with which hosts join without approval
    #[command(subcommand)]
    Psk(PskCommand),
    /// Show what admins did, the newest last
    Audit {
        /// How many of the newest entries
        #[arg(long, short = 'n', value_name = "NUMBER", default_value_t = 50)]
        lines: u32,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Save everything that the server needs to be set up again. It goes on working meanwhile
    ///
    /// The file is a `tar.gz` with the database, the CA, the pre-shared key, the modules and `server.toml`. Only its owner
    /// can read it. Whoever has it can pose as your server.
    Backup {
        /// File to write, or - for standard output. One that is there is replaced once the new one is complete
        file: PathBuf,
        /// Leave out the files of the modules
        #[arg(long)]
        no_modules: bool,
    },
    /// Show the fingerprint of the CA, for hosts that join without the pre-shared key
    Fingerprint,
}

#[derive(Subcommand)]
pub enum Hosts {
    /// Show one host and its last runs
    Show {
        /// Name of the host
        name: String,
        /// How to print. The JSON also has the facts
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Let a host in that waits
    Approve {
        /// Name of the host
        name: String,
        /// The fingerprint that the host shows. Without it, this asks whether it is right
        #[arg(long, value_parser = Fingerprint::parse)]
        fingerprint: Option<Fingerprint>,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Do not let a host in that waits
    Refuse {
        /// Name of the host
        name: String,
        /// Which one, if several wait under this name
        #[arg(long, value_parser = Fingerprint::parse)]
        fingerprint: Option<Fingerprint>,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Upgrade Caravel on hosts to the newest version that this server has
    ///
    /// `caravel-server releases` lists the versions. Each host gets the package from here, checks who signed it, and goes on with the new
    /// version. It is a command like those of `caravel-server command run`, and has the same exit status.
    ///
    /// A host that has this version already, or a newer one, counts as a success, and gets nothing. One that cannot be upgraded is left out, with
    /// the reason: it has not sent a report yet, has a version before 0.9.0, or got Caravel from elsewhere than a package. That is only a
    /// failure if none of the hosts is upgraded or up to date.
    Upgrade {
        /// The hosts. Separate several with commas; `web*` is every host whose name starts with `web`, and `'*'` is all
        #[arg(value_name = "HOSTS", value_delimiter = ',', required = true)]
        hosts: Vec<String>,
        /// Do not ask. Without it, this shows the hosts and asks, unless one host was named in full
        #[arg(long, short)]
        yes: bool,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Remove a host that has joined, and its runs. It is out at once. Asks first
    Remove {
        /// Name of the host
        name: String,
        /// Do not ask
        #[arg(long, short)]
        yes: bool,
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
}

#[derive(Subcommand)]
pub enum Admins {
    /// Let someone sign in. Prints a link to set a password, which works once, within a day
    Add {
        /// What they sign in as
        name: String,
        /// What they may do
        #[arg(long, value_enum, default_value = "admin")]
        role: Role,
    },
    /// Take away someone's password and sign them out, and print a new link to set one
    Reset {
        /// Name of the admin
        name: String,
    },
    /// Remove someone, who is signed out at once
    Remove {
        /// Name of the admin
        name: String,
    },
}

#[derive(Subcommand)]
pub enum Tokens {
    /// Make a token and print it, once. It is a secret
    Add {
        /// What it is for, such as `ci` or `laptop`
        name: String,
        /// The account that it belongs to, from `caravel-server admins`. It goes with the account, and may never do more
        #[arg(long, default_value = setup::FIRST)]
        user: String,
        #[command(flatten)]
        may: May,
        /// How long it works, such as `90d`, or `forever` for one that has no end. A year unless given, and 30 days if it can run commands
        #[arg(long = "for", value_name = "TIME", value_parser = tokens::lifetime)]
        time: Option<Duration>,
    },
    /// Remove a token, which no longer works from then on
    Remove {
        /// Name of the token
        name: String,
        /// The account that it belongs to
        #[arg(long, default_value = setup::FIRST)]
        user: String,
    },
}

/// What a new token may do. Nothing else, and there is no default.
#[derive(Args)]
#[group(required = true, multiple = true)]
pub struct May {
    /// Let it read the facts of all hosts, or only of some, as in `--facts='web*'`. Separate several
    /// with commas
    #[arg(long, value_name = "HOSTS", num_args = 0..=1, require_equals = true,
        default_missing_value = "*", value_delimiter = ',')]
    facts: Vec<String>,
    /// Let it publish new versions of these modules, as in `--publish apache`. `*` stands for any
    /// text. It cannot replace or remove a version
    #[arg(long, value_name = "MODULES", value_delimiter = ',')]
    publish: Vec<String>,
    /// Let it run commands as root on these hosts, as in `--command 'web*'`, for `caravel command run --server`. It sees only commands of
    /// its own
    #[arg(long, value_name = "HOSTS", value_delimiter = ',')]
    command: Vec<String>,
}

impl May {
    fn rights(&self) -> Result<Rights> {
        let mut rights = Rights::default();
        rights.allow(Action::ReadFacts, &self.facts)?;
        rights.allow(Action::PublishModule, &self.publish)?;
        rights.allow(Action::RunCommands, &self.command)?;
        Ok(rights)
    }
}

#[derive(Subcommand)]
pub enum PskCommand {
    /// Print the key
    Show,
    /// Make a new key. The old one no longer works, and hosts that have joined do not notice
    Rotate,
}

/// How a command prints its result.
#[derive(Clone, Copy, PartialEq, ValueEnum)]
pub enum Format {
    Text,
    Json,
}

/// Returns the exit status, which is 0 for nearly everything that is not an error.
pub fn run(cli: Cli) -> Result<u8> {
    if let Command::Command(command) = cli.command {
        let file = cli.config.unwrap_or_else(|| settings::PATH.into());
        let (settings, by) = begin(&file)?;
        let db = Db::of(&settings)?;
        return commands::cli::run(&db, &by, &settings, command);
    }
    if let Command::Hosts {
        command: Some(Hosts::Upgrade { hosts, yes, output }),
        ..
    } = cli.command
    {
        let file = cli.config.unwrap_or_else(|| settings::PATH.into());
        let (settings, by) = begin(&file)?;
        let db = Db::of(&settings)?;
        let json = output == Format::Json;
        return commands::cli::upgrade(&db, &by, &settings, hosts, yes, json);
    }
    run_plain(cli).map(|()| 0)
}

/// Read the settings and give up root, before anything is opened.
fn begin(file: &Path) -> Result<(Settings, By)> {
    let settings = Settings::read(file)?;
    // While it is still known who that is.
    let by = By {
        who: caravel_protocol::report::run_by(),
        way: "command line".into(),
    };
    setup::become_owner(&settings.state_dir)?;
    Ok((settings, by))
}

fn run_plain(cli: Cli) -> Result<()> {
    let file = cli.config.unwrap_or_else(|| settings::PATH.into());
    if let Command::Init { names } = cli.command {
        return setup::init(&file, &names);
    }
    // It stays root, as it installs a package.
    if let Command::Upgrade { requested } = cli.command {
        return upgrade_self::run(&file, requested);
    }
    if let Command::Backup {
        file: to,
        no_modules,
    } = &cli.command
        && to != Path::new("-")
    {
        return backup::to_file(&file, to, *no_modules);
    }
    let (settings, by) = begin(&file)?;
    match cli.command {
        // Done above.
        Command::Init { .. } | Command::Command(_) | Command::Upgrade { .. } => Ok(()),
        Command::Ready => {
            Db::check(&settings.database())?;
            say!("caravel-server {}", upgrade_self::OWN);
            Ok(())
        }
        Command::Run => http::run(settings),
        Command::Hosts { command, output } => {
            let db = Db::of(&settings)?;
            match command {
                None => list(&db, &settings, output),
                Some(command) => hosts(&db, &by, &settings, command),
            }
        }
        Command::Admins { command, output } => {
            let db = Db::of(&settings)?;
            match command {
                None => list_admins(&db, output),
                Some(command) => admins(&db, &by, &settings, command),
            }
        }
        Command::Tokens { command, output } => {
            let db = Db::of(&settings)?;
            match command {
                None => list_tokens(&db, output),
                Some(command) => change_tokens(&db, &by, &settings, command),
            }
        }
        Command::Modules { command, output } => {
            let db = Db::of(&settings)?;
            modules::cli::run(&db, &by, &settings, command, output)
        }
        Command::Releases { command, output } => {
            let db = Db::of(&settings)?;
            releases::run(&db, &by, &settings, command, output)
        }
        Command::InstallCommand { verify, name } => {
            let name = name.unwrap_or_else(|| settings.names[0].clone());
            if !settings.names.contains(&name) {
                bail!(
                    "hosts do not accept this server as {name:?}; `names` in server.toml has {}",
                    settings.names.join(", ")
                );
            }
            if Db::of(&settings)?.releases()?.is_empty() {
                complain!(
                    "{} the server has no version of Caravel to install yet; `caravel-server releases sync` gets the newest",
                    output::warning()
                );
            }
            let ca = Ca::read(&settings.state_dir)?;
            let commands = installing::commands(&settings, &ca, &name);
            let command = match verify {
                true => commands.verified,
                false => commands.simple,
            };
            output::data(format!("{command}\n").as_bytes())
        }
        Command::Packages {
            name,
            hosts,
            output,
        } => {
            let db = Db::of(&settings)?;
            packages::show(&db, name.as_deref(), &hosts, output)
        }
        Command::Psk(PskCommand::Show) => {
            let db = Db::of(&settings)?;
            let psk = db.noted(&by, "show psk", "", || read_psk(&settings.psk()))?;
            let psk = psk.context("there is no key; `caravel-server psk rotate` makes one")?;
            output::data(format!("{}\n", psk.text()).as_bytes())
        }
        Command::Psk(PskCommand::Rotate) => {
            let ca = Ca::read(&settings.state_dir)?;
            let db = Db::of(&settings)?;
            db.noted(&by, "rotate psk", "", || setup::rotate(&settings, &ca))?;
            say!("there is a new pre-shared key, and the old one no longer works");
            Ok(())
        }
        Command::Audit { lines, output } => audit(&Db::of(&settings)?, lines, output),
        Command::Backup { no_modules, .. } => backup::to_stdout(&settings, &file, &by, no_modules),
        Command::Fingerprint => {
            let fingerprint = Ca::read(&settings.state_dir)?.fingerprint();
            output::data(format!("{fingerprint}\n").as_bytes())
        }
    }
}

fn list(db: &Db, settings: &Settings, format: Format) -> Result<()> {
    let mut hosts = db.hosts()?;
    online::mark(&mut hosts, online::ask(&settings.state_dir));
    if format == Format::Json {
        return json(&hosts);
    }
    if hosts.is_empty() {
        say!("no host has joined yet");
        return Ok(());
    }
    let mut rows = vec![
        [
            "NAME",
            "STATE",
            "LAST RUN",
            "SYSTEM",
            "CARAVEL",
            "LAST SEEN",
        ]
        .map(String::from),
    ];
    for host in &hosts {
        let state = match (host.state, host.replaces) {
            (State::Managed, _) => "managed",
            (State::Refused, _) => "refused",
            (State::Waiting, false) => "waiting",
            (State::Waiting, true) => "waiting, name is taken",
        };
        let or_none = |text: &Option<String>| plain(text.as_deref().unwrap_or("-"), 30);
        rows.push([
            host.name.clone(),
            state.into(),
            host.last_run.as_ref().map_or("-".into(), describe),
            or_none(&host.system),
            or_none(&host.version),
            online::seen(host),
        ]);
    }
    table(&rows);
    Ok(())
}

pub(crate) fn table<const N: usize>(rows: &[[String; N]]) {
    let width = |n: usize| rows.iter().map(|r| r[n].chars().count()).max().unwrap_or(0);
    let widths: Vec<usize> = (0..N).map(width).collect();
    for row in rows {
        let cells = row
            .iter()
            .zip(&widths)
            .map(|(cell, width)| format!("{cell:<width$}"));
        say!("{}", cells.collect::<Vec<_>>().join("  ").trim_end());
    }
}

fn list_admins(db: &Db, format: Format) -> Result<()> {
    let admins = db.admins()?;
    if format == Format::Json {
        return json(&admins);
    }
    if admins.is_empty() {
        say!("nobody can sign in yet");
        return Ok(());
    }
    let mut rows = vec![["NAME", "ROLE", "PASSWORD", "LAST SIGN-IN"].map(String::from)];
    for admin in admins {
        let password = match (admin.has_password, admin.link_until) {
            _ if admin.oidc => "at the provider".into(),
            (true, _) => "set".into(),
            (false, Some(until)) if until > OffsetDateTime::now_utc() => {
                format!("not set, link works until {}", readable(until))
            }
            _ => "not set, link has expired".into(),
        };
        let role = match admin.role {
            Role::Admin => "admin",
            Role::Viewer => "viewer",
        };
        let seen = match admin.seen_at {
            Some(at) => ago(at),
            None if admin.oidc => "refused by the provider since".into(),
            None => "-".into(),
        };
        rows.push([admin.name, role.into(), password, seen]);
    }
    table(&rows);
    Ok(())
}

fn admins(db: &Db, by: &By, settings: &Settings, command: Admins) -> Result<()> {
    if let Admins::Remove { name } = command {
        let name = accounts::name(&name)?;
        if !db.remove_admin(by, &name)? {
            bail!("there is no admin {name}");
        }
        say!("removed {name}");
        return Ok(());
    }
    let secret = accounts::secret()?;
    let link = accounts::hash(&secret);
    let name = match command {
        Admins::Add { name, role } => {
            let name = accounts::name(&name)?;
            if !db.add_admin(by, &name, role, &link)? {
                bail!("there is an admin {name} already");
            }
            say!("added {name}");
            name
        }
        Admins::Reset { name } | Admins::Remove { name } => {
            let name = accounts::name(&name)?;
            if db
                .admins()?
                .iter()
                .any(|admin| admin.name == name && admin.oidc)
            {
                bail!(
                    "{name} signs in through the provider of [web.oidc], and has no password here"
                );
            }
            if !db.reset_admin(by, &name, &link)? {
                bail!("there is no admin {name}");
            }
            say!("the password of {name} no longer works");
            name
        }
    };
    Link::new(settings, name, secret)?.say(settings);
    Ok(())
}

/// The link with which someone sets a password.
pub struct Link {
    name: String,
    secret: String,
    /// The fingerprint of the certificate that browsers warn about.
    print: Option<String>,
}

impl Link {
    pub fn new(settings: &Settings, name: String, secret: String) -> Result<Self> {
        let print = match settings.web.enabled && settings.web.cert.is_none() {
            true => Some(certificate::fingerprint(&certificate::own(settings)?.0)),
            false => None,
        };
        Ok(Self {
            name,
            secret,
            print,
        })
    }

    pub fn say(&self, settings: &Settings) {
        if !settings.web.enabled {
            // The account can still have access tokens.
            say!("the web GUI is turned off, so there is no link to set a password");
            return;
        }
        say!(
            "{} can set a password here, once and within a day:",
            self.name
        );
        say!("  {}/welcome/{}", settings.web_address(), self.secret);
        if let Some(print) = &self.print {
            say!("the browser warns about the certificate, which has this SHA-256 fingerprint:");
            say!("  {print}");
        }
    }
}

fn list_tokens(db: &Db, format: Format) -> Result<()> {
    let tokens = db.tokens()?;
    if format == Format::Json {
        return json(&tokens);
    }
    if tokens.is_empty() {
        say!("there are no access tokens");
        return Ok(());
    }
    let mut rows = vec![["USER", "NAME", "MAY", "WORKS UNTIL", "LAST USED"].map(String::from)];
    for token in tokens {
        let until = match token.until > OffsetDateTime::now_utc() {
            true if token.other_provider => {
                "paused, its owner is from another provider than the one in server.toml".into()
            }
            true if token.paused => "paused, its owner has to sign in".into(),
            true if has_no_end(token.until) => "no end".into(),
            true => with_date(token.until),
            false => format!("expired {}", with_date(token.until)),
        };
        let used = token.used_at.map_or("-".into(), ago);
        rows.push([
            token.owner,
            token.name,
            token.rights.to_string(),
            until,
            used,
        ]);
    }
    table(&rows);
    Ok(())
}

fn change_tokens(db: &Db, by: &By, settings: &Settings, command: Tokens) -> Result<()> {
    match command {
        Tokens::Add {
            name,
            user,
            may,
            time,
        } => {
            let (name, owner) = (accounts::name(&name)?, accounts::name(&user)?);
            let rights = may.rights()?;
            let new = NewToken {
                owner: &owner,
                name: &name,
                rights: &rights,
                time,
            };
            let ca = Ca::read(&settings.state_dir)?.fingerprint();
            let made = tokens::make(db, ca, by, &new)?.map_err(anyhow::Error::msg)?;
            // Only the token goes to standard output, so that it can go straight into a file.
            complain!(
                "added {name} for {owner}, which may {rights} {}; this is the only time that it is shown",
                tokens::how_long(made.until)
            );
            output::data(format!("{}\n", made.text).as_bytes())
        }
        Tokens::Remove { name, user } => {
            let (name, owner) = (accounts::name(&name)?, accounts::name(&user)?);
            if !db.remove_token(by, &owner, &name)? {
                bail!("{owner} has no token {name}");
            }
            say!("removed {name} of {owner}");
            Ok(())
        }
    }
}

fn audit(db: &Db, lines: u32, format: Format) -> Result<()> {
    let mut entries = db.audit(None, lines)?;
    entries.reverse();
    if format == Format::Json {
        return json(&entries);
    }
    for e in &entries {
        let (at, who) = (with_date(e.at), plain(&e.who, 60));
        let mut line = format!("{at}  {who}, {}: {}", plain(&e.way, 80), e.action);
        for (before, text) in [(" ", &e.target), (", ", &e.detail)] {
            if !text.is_empty() {
                line += &format!("{before}{}", plain(text, 300));
            }
        }
        say!("{line}");
    }
    Ok(())
}

fn hosts(db: &Db, by: &By, settings: &Settings, command: Hosts) -> Result<()> {
    match command {
        // Done above.
        Hosts::Upgrade { .. } => Ok(()),
        Hosts::Show { name, output } => show(db, settings, &tidy(&name)?, output),
        Hosts::Approve {
            name,
            fingerprint,
            output,
        } => {
            let host = waiting(db, &tidy(&name)?, fingerprint)?;
            if fingerprint.is_none() {
                confirm(&host)?;
            }
            // By its number: the one that was shown, whoever else has asked since.
            if !db.approve(by, host.number)? {
                bail!("{} no longer waits", host.name);
            }
            done(&host, "approved", output)
        }
        Hosts::Refuse {
            name,
            fingerprint,
            output,
        } => {
            let host = waiting(db, &tidy(&name)?, fingerprint)?;
            if !db.refuse(by, host.number)? {
                bail!("{} no longer waits", host.name);
            }
            done(&host, "refused", output)
        }
        Hosts::Remove { name, yes, output } => {
            let name = tidy(&name)?;
            let host = db
                .named(&name)?
                .into_iter()
                .find(|h| h.state == State::Managed);
            let host = host.with_context(|| format!("there is no host {name}"))?;
            if !yes {
                confirm_removal(&host)?;
            }
            if !db.remove(by, host.number)? {
                bail!("{} is gone already", host.name);
            }
            done(&host, "removed", output)
        }
    }
}

/// The name as it is stored. This also keeps odd characters out of the messages.
fn tidy(name: &str) -> Result<String> {
    host_name(name)
}

fn done(host: &Host, what: &str, format: Format) -> Result<()> {
    match format {
        Format::Text => say!("{what} {}", host.name),
        Format::Json => {
            let (name, fingerprint) = (&host.name, &host.fingerprint);
            json(&serde_json::json!({
                "result": what, "name": name, "id": host.id, "fingerprint": fingerprint,
            }))?;
        }
    }
    Ok(())
}

/// The one host that waits under this name.
fn waiting(db: &Db, name: &str, fingerprint: Option<Fingerprint>) -> Result<Host> {
    let mut hosts = db.named(name)?;
    hosts.retain(|h| h.state != State::Managed);
    if let Some(fingerprint) = fingerprint {
        hosts.retain(|h| h.fingerprint == fingerprint.to_string());
        let host = hosts.pop();
        return host.with_context(|| format!("no host {name} with this fingerprint waits"));
    }
    match hosts.len() {
        0 => bail!("no host {name} waits"),
        1 => {}
        n => {
            let list: Vec<String> = hosts.iter().map(|h| format!("  {}", request(h))).collect();
            bail!(
                "{n} hosts wait as {name}; choose with --fingerprint:\n{}",
                list.join("\n")
            );
        }
    }
    hosts.pop().context("no host waits")
}

fn request(host: &Host) -> String {
    let (fingerprint, from) = (&host.fingerprint, &host.address);
    format!(
        "{fingerprint}, from {from}, since {}",
        readable(host.asked_at)
    )
}

fn confirm(host: &Host) -> Result<()> {
    if !output::can_ask() {
        bail!("give the fingerprint that the host shows, with --fingerprint");
    }
    let name = &host.name;
    say!("{name}: fingerprint {}", request(host));
    if host.replaces {
        say!("{name} has joined already, and this replaces it: the old one is out at once");
    }
    say!("`caravel agent status` on {name} shows the same fingerprint, if it is that host");
    if !output::agrees("Is it the same? [y/N] ", false)? {
        bail!("not approved");
    }
    Ok(())
}

fn confirm_removal(host: &Host) -> Result<()> {
    if !output::can_ask() {
        bail!(
            "this deletes the reports of {} and shuts it out; add --yes",
            host.name
        );
    }
    say!(
        "This shuts {} out at once, and deletes its reports.",
        host.name
    );
    if !output::agrees("Remove it? [y/N] ", false)? {
        bail!("not removed");
    }
    Ok(())
}

fn show(db: &Db, settings: &Settings, name: &str, format: Format) -> Result<()> {
    let mut hosts = db.named(name)?;
    online::mark(&mut hosts, online::ask(&settings.state_dir));
    let Some(host) = hosts.first() else {
        bail!("there is no host {name}");
    };
    let runs = db.runs(host.number, 10)?;
    if format == Format::Json {
        let mut value = serde_json::to_value(host)?;
        value["runs"] = serde_json::to_value(&runs)?;
        value["facts"] = db.facts(host.number)?.unwrap_or_default();
        return json(&value);
    }
    say!("{}", host.name);
    match host.joined_at {
        Some(joined) => say!("  joined       {}", readable(joined)),
        None => say!("  waiting      since {}", readable(host.asked_at)),
    }
    say!("  last seen    {}", online::seen(host));
    say!("  came from    {}", host.address);
    say!("  fingerprint  {}", host.fingerprint);
    say!("  id           {}", host.id);
    for (what, value) in [("system ", &host.system), ("caravel", &host.version)] {
        if let Some(value) = value {
            say!("  {what}      {}", plain(value, 100));
        }
    }
    for other in hosts.iter().skip(1).filter(|h| h.state == State::Waiting) {
        say!("  another host waits under this name: {}", request(other));
    }
    if !runs.is_empty() {
        say!("");
        say!("last runs");
    }
    for run in &runs {
        say!("  {}", describe(run));
        if let Some(error) = &run.error {
            say!("    failed: {}", plain(error, 500));
        }
        let resources = run.resources.as_ref().and_then(Value::as_array);
        for resource in resources.into_iter().flatten().take(20) {
            let text = |key: &str| resource[key].as_str().unwrap_or("?");
            let status = text("status").replace('_', " ");
            let what = format!("{status}: {} {}", text("type"), text("name"));
            say!("    {}", plain(&what, 110));
            if let (None, Some(error)) = (&run.error, resource["error"].as_str()) {
                say!("      {}", plain(error, 500));
            }
        }
        if let Some(more) = resources.map(|r| r.len()).filter(|n| *n > 20) {
            say!("    and {} more", more - 20);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_commands_are_consistent() {
        use clap::CommandFactory;
        Cli::command().debug_assert();
    }
}
