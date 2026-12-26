//! The one way to run external programs.
//!
//! Output goes to unlinked temporary files rather than pipes, so a background process
//! that keeps them open cannot block the run. Each command gets its own process group,
//! which is killed as a whole on timeout or interrupt.

use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::thread::sleep;
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use signal_hook::consts::{SIGINT, SIGTERM};
use signal_hook::flag;

/// How much of each output stream is kept.
const CAPTURE: u64 = 1024 * 1024;
/// How much of the end of a stream goes into error messages.
const TAIL: u64 = 2000;
/// Time a process group has to exit after SIGTERM.
const GRACE: Duration = Duration::from_secs(2);

static INTERRUPTED: LazyLock<Arc<AtomicBool>> = LazyLock::new(Arc::default);

/// Turn the first SIGINT or SIGTERM into an orderly stop (so a report is still
/// written). A second one exits immediately.
pub fn handle_signals() -> Result<()> {
    for signal in [SIGINT, SIGTERM] {
        flag::register_conditional_shutdown(signal, 1, INTERRUPTED.clone())?;
        flag::register(signal, INTERRUPTED.clone())?;
    }
    Ok(())
}

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

/// Sleep that ends early, with an error, if the run is interrupted.
pub fn pause(duration: Duration) -> Result<()> {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        if interrupted() {
            bail!("interrupted");
        }
        sleep(Duration::from_millis(50).min(end.saturating_duration_since(Instant::now())));
    }
    Ok(())
}

pub struct Output {
    pub status: ExitStatus,
    /// The first [`CAPTURE`] bytes of each stream.
    pub stdout: String,
    pub stderr: String,
    stdout_tail: String,
    stderr_tail: String,
}

impl Output {
    /// The end of stderr and stdout, for an error message.
    pub fn explain(&self) -> String {
        [&self.stderr_tail, &self.stdout_tail]
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn read_back(mut file: File) -> Result<(String, String)> {
    let length = file.seek(SeekFrom::End(0))?;
    let mut part = |from: u64, limit: u64| -> Result<String> {
        file.seek(SeekFrom::Start(from))?;
        let mut bytes = vec![];
        (&mut file).take(limit).read_to_end(&mut bytes)?;
        Ok(String::from_utf8_lossy(&bytes).into_owned())
    };
    Ok((part(0, CAPTURE)?, part(length.saturating_sub(TAIL), TAIL)?))
}

fn stop(child: &mut Child) {
    let group = Pid::from_raw(child.id() as i32);
    let _ = killpg(group, Signal::SIGTERM);
    let end = Instant::now() + GRACE;
    while Instant::now() < end && matches!(child.try_wait(), Ok(None)) {
        sleep(Duration::from_millis(20));
    }
    // Also catches group members that outlived the direct child.
    let _ = killpg(group, Signal::SIGKILL);
    let _ = child.wait();
}

/// Run a command to completion with no stdin. `timeout` of `None` waits forever.
pub fn run(command: &mut Command, timeout: Option<Duration>) -> Result<Output> {
    run_with(command, Stdio::null(), timeout)
}

/// Like [`run`], failing if the command does. The error shows its arguments, so they must
/// not hold anything secret.
pub fn run_ok(command: &mut Command, timeout: Option<Duration>) -> Result<Output> {
    let output = run(command, timeout)?;
    if !output.status.success() {
        let shown: Vec<_> = std::iter::once(command.get_program())
            .chain(command.get_args())
            .map(|a| a.to_string_lossy())
            .collect();
        bail!(
            "{} failed ({}): {}",
            shown.join(" "),
            output.status,
            output.explain()
        );
    }
    Ok(output)
}

/// What git prints when run in `dir`, or `None` if it fails.
pub fn git(dir: &Path, args: &[&str]) -> Result<Option<String>> {
    let mut git = Command::new("git");
    git.arg("-C").arg(dir).args(args);
    let output = run(&mut git, Some(Duration::from_secs(30)))?;
    Ok(output.status.success().then_some(output.stdout))
}

/// Run a command that reads `input`, for what must not show in the list of processes. It
/// must be short enough for a pipe to hold, which is at least 4 KiB.
pub fn run_with_input(
    command: &mut Command,
    input: &str,
    timeout: Option<Duration>,
) -> Result<Output> {
    if input.len() > 4096 {
        bail!("input is too long");
    }
    let (reader, mut writer) = std::io::pipe()?;
    writer.write_all(input.as_bytes())?;
    drop(writer);
    run_with(command, reader.into(), timeout)
}

fn run_with(command: &mut Command, stdin: Stdio, timeout: Option<Duration>) -> Result<Output> {
    if interrupted() {
        bail!("interrupted");
    }
    let stdout = tempfile::tempfile()?;
    let stderr = tempfile::tempfile()?;
    let program = command.get_program().to_string_lossy().into_owned();
    let mut child = command
        .stdin(stdin)
        .stdout(stdout.try_clone()?)
        .stderr(stderr.try_clone()?)
        .process_group(0)
        .spawn()
        .with_context(|| format!("running {program}"))?;

    let start = Instant::now();
    let mut wait = Duration::from_millis(1);
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if interrupted() {
            stop(&mut child);
            bail!("interrupted while running {program}");
        }
        if let Some(limit) = timeout
            && start.elapsed() >= limit
        {
            stop(&mut child);
            bail!("{program} timed out after {} s", limit.as_secs());
        }
        sleep(wait);
        wait = (wait * 2).min(Duration::from_millis(50));
    };

    let (stdout, stdout_tail) = read_back(stdout)?;
    let (stderr, stderr_tail) = read_back(stderr)?;
    Ok(Output {
        status,
        stdout,
        stderr,
        stdout_tail,
        stderr_tail,
    })
}
