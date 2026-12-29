//! `caravel agent`: apply this host's manifest again and again.

use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::Command as Program;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages::{self as protocol, Fingerprint};
use clap::Subcommand;
use nix::unistd::Uid;
use serde::Serialize;
use time::OffsetDateTime;

use super::Format;
use crate::agent::{self, Choice, LastRun, Pause, Source, UNIT};
use crate::command;
use crate::commands;
use crate::config::{self, Server};
use crate::module::git::short as short_commit;
use crate::output;
use crate::report::{Mode, Status};
use crate::resource::selinux;
use crate::state;
use crate::time::{length, now, readable, short};
use crate::upgrade;
use crate::uplink::{self, Link, enroll};

const HELP: &str = r#"Set up the agent as a systemd service, and start it.

  sudo caravel agent install

This writes /etc/caravel/config.toml if there is none yet. Set `manifest` in it, and
try it with `sudo caravel agent once`. The agent reads the file again before every
run, so there is no need to restart it.

You can run this again, for example after moving the caravel program."#;

const ENROLL: &str = r#"Join a caravel-server, which then gets the reports of this host.

  sudo caravel agent enroll caravel.example.org --psk-file /root/psk

With the pre-shared key of the server, this host is in at once, and the key also
proves that it is the right server. The key is not kept, so remove the file.

Without the key, an admin has to approve this host on the server. The agent keeps
asking until then. This shows the fingerprint of the server and asks whether it is
right; in a script, give it with --fingerprint.

This sets [server] in /etc/caravel/config.toml. If there is no agent yet, it is
installed, as with `caravel agent install`."#;

const ONCE: &str = "Do now what the agent does on each run.

It applies the manifest in the settings, or only reports what would change if the agent is paused.

  sudo caravel agent once --check --diff --branch new-page
  sudo caravel agent once --branch new-page

The first shows what the code in the branch new-page would change here, and the second applies it.
Both leave the settings as they are, so the next run of the agent uses its own branch again. To have
the agent stay on another branch, set `branch` in /etc/caravel/config.toml.";

const UPGRADE: &str = "Change to the version of Caravel in the settings now, if this is another.

  sudo caravel config set version 0.5.1
  sudo caravel agent upgrade

The agent does this by itself before its next run, unless it is paused. The package comes from the server in
[server], which must have that version: `caravel-server releases` on it lists those. This host checks that the
people who make Caravel signed it, and that it works here, before it installs it.";

#[derive(Subcommand)]
pub enum Command {
    /// Set up the agent as a systemd service, and start it
    #[command(long_about = HELP)]
    Install,
    /// Show what the agent is doing
    Status {
        /// How to print
        #[arg(long, value_enum, default_value = "text")]
        output: Format,
    },
    /// Do now what the agent does on each run
    #[command(long_about = ONCE)]
    Once {
        /// Only report what would change, also while the agent is paused. The status goes on
        /// showing the last real run
        #[arg(long)]
        check: bool,
        /// Show text diffs of file content changes on screen
        #[arg(long)]
        diff: bool,
        /// Use this branch of the [source] for this run, instead of the one in the settings
        #[arg(long, value_name = "NAME")]
        branch: Option<String>,
    },
    /// Have the agent change nothing, and only report what it would change
    Pause {
        /// End it by itself after this time, such as 30m, 2h or 1d
        #[arg(long = "for", value_name = "TIME", value_parser = length)]
        time: Option<Duration>,
        /// Why, for others who look at the status
        reason: Option<String>,
    },
    /// Have the agent make changes again
    Resume,
    /// Run the agent here. The systemd service does this
    Run,
    /// Join a caravel-server, which then gets the reports of this host
    #[command(long_about = ENROLL)]
    Enroll {
        /// Name or IP address of the server
        host: String,
        /// Port of the server
        #[arg(long, default_value_t = protocol::PORT)]
        port: u16,
        /// What to call this host, instead of its own name
        #[arg(long)]
        name: Option<String>,
        /// A file with the pre-shared key of the server, or - to read it from standard input
        #[arg(long, value_name = "FILE")]
        psk_file: Option<PathBuf>,
        /// The fingerprint of the server's CA, to know that it is the right server
        #[arg(long, value_parser = Fingerprint::parse)]
        fingerprint: Option<Fingerprint>,
    },
    /// Change to the version of Caravel in the settings now, if this is another
    #[command(long_about = UPGRADE)]
    Upgrade,
    /// Say which version this is, if it works here. The version before it runs this
    #[command(hide = true)]
    Ready,
    /// Send reports to the server, and take commands from it. The agent starts this by itself
    Connect,
    /// Run a command that the server sent. The connection starts this by itself
    #[command(hide = true)]
    Command {
        /// ID of the command
        id: String,
    },
}

pub fn run(command: Command) -> Result<bool> {
    match command {
        Command::Install => install(),
        Command::Status { output } => status(output),
        Command::Once {
            check,
            diff,
            branch,
        } => {
            command::handle_signals()?;
            agent::once(&Choice {
                check,
                diff,
                branch,
            })
        }
        Command::Pause { time, reason } => {
            let pause = Pause {
                reason,
                until: time.map(|time| now() + time),
            };
            pause.write(&agent::folder()?)?;
            say!("{pause}");
            Ok(true)
        }
        Command::Resume => {
            match Pause::end(&agent::folder()?)? {
                true => say!("resumed; the next run makes changes again"),
                false => say!("the agent was not paused"),
            }
            Ok(true)
        }
        Command::Run => {
            command::handle_signals()?;
            agent::run()
        }
        Command::Enroll {
            host,
            port,
            name,
            psk_file,
            fingerprint,
        } => {
            let server = Server {
                host,
                port,
                // Joining sends nothing yet, and the settings have the real one.
                package_info: true,
                orchestration: true,
            };
            server.check()?;
            enroll(enroll::Options {
                server,
                name,
                psk_file,
                fingerprint,
            })
        }
        Command::Upgrade => {
            command::handle_signals()?;
            upgrade::run()
        }
        Command::Ready => upgrade::ready(),
        // Without handling signals: there is nothing here that must not be stopped.
        Command::Connect => uplink::connect(),
        Command::Command { id } => commands::run(&id),
    }
}

/// What `caravel agent status` shows.
#[derive(Serialize)]
struct State {
    running: bool,
    /// Of the agent that is running.
    version: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    started_at: Option<OffsetDateTime>,
    /// `None` during a run too.
    #[serde(with = "time::serde::rfc3339::option")]
    next_run_at: Option<OffsetDateTime>,
    /// What it is set to apply.
    manifest: Option<std::path::PathBuf>,
    /// Where it gets that from, if not from this machine.
    source: Option<Source>,
    interval_seconds: Option<u64>,
    /// The version of Caravel in the settings, if this is another.
    wanted_version: Option<String>,
    /// Why the last try to change to it did not work.
    upgrade_error: Option<String>,
    /// Why the settings cannot be read.
    config_error: Option<String>,
    paused: Option<Pause>,
    /// How it stands with the server, if there is one in the settings.
    server: Option<ServerLink>,
    last_run: Option<LastRun>,
}

#[derive(Serialize)]
struct ServerLink {
    host: String,
    port: u16,
    #[serde(flatten)]
    link: Link,
}

fn status(format: Format) -> Result<bool> {
    let folder = agent::folder()?;
    let process = agent::process(&folder)?;
    let (config, config_error) = match config::read() {
        Ok(config) => (Some(config), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    let wanted_version = config.as_ref().and_then(upgrade::wanted).map(String::from);
    let state = State {
        upgrade_error: match &wanted_version {
            Some(version) => upgrade::error(&folder, version)?,
            None => None,
        },
        wanted_version,
        running: process.is_some(),
        version: process.as_ref().map(|p| p.version.clone()),
        started_at: process.as_ref().and_then(|p| p.started_at),
        next_run_at: process.as_ref().and_then(|p| p.next_run_at),
        interval_seconds: config.as_ref().map(|c| c.interval().as_secs()),
        source: match config.as_ref().and_then(|c| c.source.as_ref()) {
            Some(source) => Some(Source::of(&source.pin()?)),
            None => None,
        },
        server: match config.as_ref().and_then(|c| c.server.clone()) {
            Some(Server { host, port, .. }) => Some(ServerLink {
                host,
                port,
                link: uplink::link(&folder)?,
            }),
            None => None,
        },
        manifest: config.and_then(|c| c.manifest),
        config_error,
        paused: Pause::read(&folder)?,
        last_run: agent::last_run(&folder)?,
    };
    match format {
        Format::Json => {
            output::data(format!("{}\n", serde_json::to_string_pretty(&state)?).as_bytes())?
        }
        Format::Text => print(&state),
    }
    Ok(true)
}

fn print(state: &State) {
    match (&state.version, state.started_at) {
        (Some(version), Some(started)) => {
            say!("running since {}, version {version}", readable(started));
        }
        _ => say!("not running; `sudo caravel agent install` starts it"),
    }
    if let Some(version) = &state.wanted_version {
        match &state.upgrade_error {
            Some(error) => say!("version {version} is set, but could not be installed: {error}"),
            None => say!("version {version} is set, and this is {}", upgrade::OWN),
        }
    }
    if let Some(pause) = &state.paused {
        say!("{pause}");
    }
    if let Some(error) = &state.config_error {
        say!("settings: {error}");
    } else {
        match &state.manifest {
            Some(manifest) => say!("manifest: {}", manifest.display()),
            None => say!("manifest: none; {}", agent::no_manifest()),
        }
    }
    if let Some(source) = &state.source {
        // The commit is that of the last run, which may have had other settings.
        let last = state.last_run.as_ref();
        let last = last.filter(|last| last.source.as_ref() == Some(source));
        let commit = last.and_then(|last| last.commit.as_deref());
        let commit = commit.map(|commit| format!(" ({})", short_commit(commit)));
        let old = match last {
            Some(last) if last.refused.is_some() => {
                "; git did not give the code, so there may be newer code"
            }
            Some(last) if last.offline => "; git could not be reached, so there may be newer code",
            _ => "",
        };
        let (git, branch) = (&source.git, &source.branch);
        say!("source: {git}, {branch}{}{old}", commit.unwrap_or_default());
    }
    if let Some(last) = &state.last_run {
        say!("last run: {}", describe(last, state.source.as_ref()));
    }
    if let Some(server) = &state.server {
        say!("server: {}, {}", server.host, server.link);
    }
    if state.running {
        match state.next_run_at {
            Some(next) => {
                let every = state.interval_seconds.map(Duration::from_secs);
                let every = every.map(|e| format!(", then every {}", short(e)));
                say!("next run: {}{}", readable(next), every.unwrap_or_default());
            }
            None => say!("next run: going on now"),
        }
    }
}

/// Such as `10:30, 2 changed, 40 unchanged`. `usual` is where the settings say the code is.
fn describe(run: &LastRun, usual: Option<&Source>) -> String {
    let mut at = readable(run.finished_at);
    if let Some(source) = run.source.as_ref().filter(|s| Some(*s) != usual) {
        let commit = run.commit.as_deref().map(short_commit);
        let commit = commit.map(|commit| format!(" ({commit})"));
        at += &format!(", branch {}{}", source.branch, commit.unwrap_or_default());
    }
    if let Some(error) = &run.error {
        let refused = run.refused.iter().map(|refused| format!("; {refused}"));
        return format!("{at}, failed: {error}{}", refused.collect::<String>());
    }
    if run.manifest.is_none() {
        return format!("{at}, nothing to apply");
    }
    let s = &run.summary;
    let mut parts = vec![at];
    if run.status == Status::Failed && s.failed == 0 && run.refused.is_none() {
        parts.push("failed".into());
    }
    let main = match run.mode {
        Mode::Apply => Status::Changed,
        Mode::Check => Status::WouldChange,
    };
    parts.push(format!("{} {}", s.count(main), main.word()));
    parts.extend(s.counts(
        &[Status::Unchanged, Status::Failed, Status::Skipped],
        run.status,
    ));
    parts.extend((run.refused.iter()).map(|refused| format!("failed: {refused}")));
    parts.join(", ")
}

fn unit(program: &Path) -> Result<String> {
    // systemd gives these a meaning in a command.
    let quote = |path: &Path| -> Result<String> {
        let text = path.to_str().context("the path is not valid UTF-8")?;
        if text.contains(['"', '\\', '\n']) {
            bail!("systemd cannot run {text:?}; move it to a path with plain characters");
        }
        Ok(format!(
            "\"{}\"",
            text.replace('%', "%%").replace('$', "$$")
        ))
    };
    let mut start = format!("{} agent run", quote(program)?);
    if let Some(chosen) = config::chosen() {
        start += &format!(" --config {}", quote(&std::path::absolute(chosen)?)?);
    }
    Ok(format!(
        "# Written by `caravel agent install`.
[Unit]
Description=Caravel agent
Documentation=https://caravel-io.github.io/caravel/guide/agent/
Wants=network-online.target
After=network-online.target

[Service]
ExecStart={start}
Restart=on-failure
RestartSec=30
# Only the agent is asked to stop, and it lets a package manager finish first.
KillMode=mixed
TimeoutStopSec=15min

[Install]
WantedBy=multi-user.target
"
    ))
}

fn enroll(options: enroll::Options) -> Result<bool> {
    if config::chosen().is_none() && !Uid::effective().is_root() {
        bail!("this needs root; use sudo");
    }
    enroll::enroll(options)?;
    let installed = Path::new("/etc/systemd/system").join(UNIT).exists();
    if Uid::effective().is_root() && has_systemd() && !installed {
        return install();
    }
    Ok(true)
}

fn has_systemd() -> bool {
    Path::new("/run/systemd/system").is_dir()
}

/// Refuse a file that another user can change or replace, as the agent does what it says, as root.
fn check_owner(file: &Path) -> Result<()> {
    let real = file
        .canonicalize()
        .with_context(|| format!("finding {}", file.display()))?;
    for part in real.ancestors() {
        let meta = part.metadata()?;
        // In a sticky directory such as /tmp, only the owner of a file can replace it.
        let sticky = part != real && meta.mode() & 0o1000 != 0;
        if meta.uid() != 0 || meta.mode() & 0o002 != 0 && !sticky {
            bail!(
                "the agent runs as root, but another user can change {}, and so what it does; use \
                 a {} that only root can change",
                part.display(),
                file.file_name().unwrap_or_default().display()
            );
        }
    }
    Ok(())
}

fn install() -> Result<bool> {
    if !has_systemd() {
        bail!(
            "this needs systemd, which is not running here; have something else start \
             `caravel agent run`"
        );
    }
    if !Uid::effective().is_root() {
        bail!("this needs root; use sudo");
    }
    let file = config::path();
    match file.exists() {
        // The agent would only say that it holds a mistake in its log.
        true => drop(config::read()?),
        false => {
            if let Some(folder) = file.parent() {
                fs::create_dir_all(folder)
                    .with_context(|| format!("creating {}", folder.display()))?;
            }
            output::write_file(file, config::STARTER.as_bytes(), 0o644)?;
            say!("created {}", file.display());
        }
    }
    let program = std::env::current_exe().context("finding caravel itself")?;
    check_owner(file)?;
    check_owner(&program)?;
    // One that was moved here from a home folder still has the label from there.
    caravel_devkit::file::label(&program)?;
    let path = Path::new("/etc/systemd/system").join(UNIT);
    let text = unit(&program)?;
    let changed = fs::read_to_string(&path).ok().as_ref() != Some(&text);
    if changed {
        output::write_file(&path, text.as_bytes(), 0o644)?;
        systemctl(&["daemon-reload"])?;
    }
    systemctl(&["enable", "--quiet", UNIT])?;
    // Leaves an agent alone that runs as it should, as it may be busy.
    systemctl(&[if changed { "restart" } else { "start" }, UNIT])?;
    // systemd is content once the process exists.
    let state = state::dir()?;
    let mut tries = 0;
    while agent::process(&state)?.is_none() {
        tries += 1;
        if tries > 100 {
            bail!(
                "the agent did not start; {}see `journalctl -u {UNIT}`",
                selinux_hint(&program)
            );
        }
        command::pause(Duration::from_millis(100))?;
    }
    say!("the agent is running, as {UNIT}");
    Ok(true)
}

/// SELinux lets systemd start programs with these types only, and other places have other types.
fn selinux_hint(program: &Path) -> String {
    match selinux::type_at(program) {
        Some(kind) if !(kind == "bin_t" || kind == "usr_t" || kind.ends_with("_exec_t")) => {
            format!(
                "SELinux may not let systemd start {}, so move it to /usr/local/bin and run this \
                 again, or ",
                program.display()
            )
        }
        _ => String::new(),
    }
}

fn systemctl(args: &[&str]) -> Result<()> {
    // Longer than the service may take to stop.
    let timeout = Some(Duration::from_secs(16 * 60));
    command::run_ok(Program::new("systemctl").args(args), timeout).map(drop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_starter_fits_a_terminal_and_its_examples_work() {
        assert!(config::STARTER.lines().all(|line| line.len() <= 80));
        let examples = config::STARTER.lines().filter_map(|l| l.strip_prefix("# "));
        let examples: Vec<_> = examples.filter(|l| l.contains(" = ")).collect();
        assert_eq!(examples.len(), 3);
        for text in [config::STARTER, &examples.join("\n")] {
            let config = config::parse(Path::new("config.toml"), text).unwrap();
            assert_eq!(config.interval(), Duration::from_secs(30 * 60));
            assert_eq!(config.splay(), Duration::ZERO);
        }
    }
}
