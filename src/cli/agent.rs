//! `caravel agent`: apply this host's manifest again and again.

use std::fs;
use std::path::Path;
use std::process::Command as Program;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use clap::Subcommand;
use nix::unistd::Uid;
use serde::Serialize;
use time::OffsetDateTime;

use super::Format;
use crate::agent::{self, LastRun, Pause, Source, UNIT};
use crate::command;
use crate::config;
use crate::module::git::short as short_commit;
use crate::output;
use crate::report::{Mode, Status};
use crate::state::{self, readable, short};

const HELP: &str = r#"Set up the agent as a systemd service, and start it.

  sudo caravel agent install

This writes /etc/caravel/config.toml if there is none yet. Set `manifest` in it, and
try it with `sudo caravel agent once`. The agent reads the file again before every
run, so there is no need to restart it.

You can run this again, for example after moving the caravel program."#;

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
    Once,
    /// Have the agent change nothing, and only report what it would change
    Pause {
        /// End it by itself after this time, such as 30m, 2h or 1d
        #[arg(long = "for", value_name = "TIME", value_parser = state::time)]
        time: Option<Duration>,
        /// Why, for others who look at the status
        reason: Option<String>,
    },
    /// Have the agent make changes again
    Resume,
    /// Run the agent here. The systemd service does this
    Run,
}

pub fn run(command: Command) -> Result<bool> {
    match command {
        Command::Install => install(),
        Command::Status { output } => status(output),
        Command::Once => {
            command::handle_signals()?;
            agent::once()
        }
        Command::Pause { time, reason } => {
            let pause = Pause {
                reason,
                until: time.map(|time| agent::now() + time),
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
    /// Why the settings cannot be read.
    config_error: Option<String>,
    paused: Option<Pause>,
    last_run: Option<LastRun>,
}

fn status(format: Format) -> Result<bool> {
    let folder = agent::folder()?;
    let process = agent::process(&folder)?;
    let (config, config_error) = match config::read() {
        Ok(config) => (Some(config), None),
        Err(e) => (None, Some(format!("{e:#}"))),
    };
    let state = State {
        running: process.is_some(),
        version: process.as_ref().map(|p| p.version.clone()),
        started_at: process.as_ref().and_then(|p| p.started_at),
        next_run_at: process.as_ref().and_then(|p| p.next_run_at),
        interval_seconds: config.as_ref().map(|c| c.interval().as_secs()),
        source: match config.as_ref().and_then(|c| c.source.as_ref()) {
            Some(source) => Some(Source::of(&source.pin()?)),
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
        let old = match last.is_some_and(|last| last.offline) {
            true => "; git could not be reached, so there may be newer code",
            false => "",
        };
        let (git, branch) = (&source.git, &source.branch);
        say!("source: {git}, {branch}{}{old}", commit.unwrap_or_default());
    }
    if let Some(last) = &state.last_run {
        say!("last run: {}", describe(last));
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

/// Such as `10:30, 2 changed, 40 unchanged`.
fn describe(run: &LastRun) -> String {
    let at = readable(run.finished_at);
    if let Some(error) = &run.error {
        return format!("{at}, failed: {error}");
    }
    if run.manifest.is_none() {
        return format!("{at}, nothing to apply");
    }
    let s = &run.summary;
    let mut parts = vec![at];
    if run.status == Status::Failed && s.failed == 0 {
        parts.push("failed".into());
    }
    let main = match run.mode {
        Mode::Apply => (s.changed, "changed"),
        Mode::Check => (s.would_change, "would change"),
    };
    parts.push(format!("{} {}", main.0, main.1));
    for (n, what) in [
        (s.unchanged, "unchanged"),
        (s.failed, "failed"),
        (s.skipped, "skipped"),
    ] {
        if n > 0 {
            parts.push(format!("{n} {what}"));
        }
    }
    parts.join(", ")
}

/// What `config.toml` starts as.
const STARTER: &str = r#"# Caravel configuration for this machine.
#
# This file is read by `caravel apply` and by the Caravel agent. The agent reads
# it again before every run, so changes take effect without a restart. All
# settings are optional.
#
# There are more settings than the ones below, such as the locations of custom
# facts and of the key for secrets. The full reference is at
# https://caravel-io.github.io/caravel/reference/config-toml/

# Path to the manifest to apply. This can be a local file on this machine, or a
# file in a remote git repository. For git, see
# https://caravel-io.github.io/caravel/guide/agent/#get-the-code-from-git
# manifest = "/opt/my-config/manifests/role/web.cvl"

# How often the agent applies the manifest. (Default: 30min)
# interval = "30min"

# Longest random delay before the first run after the agent starts. This keeps
# many machines from all fetching their code at the same time. (Default: 0)
# splay = "0"
"#;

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

fn install() -> Result<bool> {
    if !Path::new("/run/systemd/system").is_dir() {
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
            output::write_file(file, STARTER.as_bytes(), 0o644)?;
            say!("created {}", file.display());
        }
    }
    let program = std::env::current_exe().context("finding caravel itself")?;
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
            bail!("the agent did not start; see `journalctl -u {UNIT}`");
        }
        command::pause(Duration::from_millis(100))?;
    }
    say!("the agent is running, as {UNIT}");
    Ok(true)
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
        assert!(STARTER.lines().all(|line| line.len() <= 80));
        let examples = STARTER.lines().filter_map(|l| l.strip_prefix("# "));
        let examples: Vec<_> = examples.filter(|l| l.contains(" = ")).collect();
        assert_eq!(examples.len(), 3);
        for text in [STARTER, &examples.join("\n")] {
            let config = config::parse(Path::new("config.toml"), text).unwrap();
            assert_eq!(config.interval(), Duration::from_secs(30 * 60));
            assert_eq!(config.splay(), Duration::ZERO);
        }
    }
}
