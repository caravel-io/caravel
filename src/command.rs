//! The one way to run external programs.
//!
//! Output goes to unlinked temporary files rather than pipes, so a background process
//! that keeps them open cannot block the run. Each command gets its own process group,
//! which is killed as a whole on timeout or interrupt.

use std::cell::Cell;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::Pid;
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;

/// How much of each output stream is kept.
const CAPTURE: u64 = 1024 * 1024;
/// How much of the end of a stream goes into error messages.
const TAIL: u64 = 2000;
/// Time a process group has to exit after SIGTERM.
const GRACE: Duration = Duration::from_secs(2);
/// The same for a command that should not be stopped at all, when it takes far too long.
const LONG_GRACE: Duration = Duration::from_secs(60);

/// Someone asked to stop: start nothing new.
static INTERRUPTED: AtomicBool = AtomicBool::new(false);
/// They asked again: stop what is running too, even if that does damage.
static FORCED: AtomicBool = AtomicBool::new(false);

thread_local! {
    /// Whether [`to_the_end`] is running.
    static PATIENT: Cell<bool> = const { Cell::new(false) };
}

/// Turn the first signal to stop into an orderly end, so that a report is still written. The second
/// one no longer waits for anything, and the third exits immediately.
pub fn handle_signals() -> Result<()> {
    let mut wanted = vec![SIGINT, SIGQUIT, SIGTERM];
    if !hangups_ignored() {
        wanted.push(SIGHUP);
    }
    let mut signals = Signals::new(wanted)?;
    thread::spawn(move || {
        let mut asked = 0;
        for signal in signals.forever() {
            INTERRUPTED.store(true, Ordering::Relaxed);
            // Losing a connection can send several hangups, also along with another signal, and
            // nobody asked for those.
            if signal != SIGHUP {
                asked += 1;
            }
            match asked {
                0 | 1 => {}
                2 => FORCED.store(true, Ordering::Relaxed),
                _ => std::process::exit(128 + signal),
            }
        }
    });
    Ok(())
}

/// Whether Caravel was started with `nohup`, and so should go on.
fn hangups_ignored() -> bool {
    let status = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
    let mut lines = status.lines();
    let mask = lines.find_map(|line| line.strip_prefix("SigIgn:"));
    let mask = mask.and_then(|mask| u64::from_str_radix(mask.trim(), 16).ok());
    mask.is_some_and(|mask| mask & (1 << (SIGHUP - 1)) != 0)
}

pub fn interrupted() -> bool {
    INTERRUPTED.load(Ordering::Relaxed)
}

/// How often someone asked to stop, as far as that makes a difference.
pub fn times_interrupted() -> usize {
    usize::from(interrupted()) + usize::from(FORCED.load(Ordering::Relaxed))
}

/// Do `work` without stopping its commands at the first signal, for what would do damage if it
/// ended halfway, such as installing a package.
pub fn to_the_end<T>(work: impl FnOnce() -> T) -> T {
    let before = PATIENT.replace(true);
    let result = work();
    PATIENT.set(before);
    result
}

/// Sleep that ends early, with an error, if the run is interrupted.
pub fn pause(duration: Duration) -> Result<()> {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        if interrupted() {
            bail!("interrupted");
        }
        let left = end.saturating_duration_since(Instant::now());
        // The agent waits for a long time, and should not keep the processor awake.
        let step = if duration.as_secs() < 5 { 50 } else { 1000 };
        sleep(Duration::from_millis(step).min(left));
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

fn stop(child: &mut Child, grace: Duration) {
    let group = Pid::from_raw(child.id() as i32);
    let _ = killpg(group, Signal::SIGTERM);
    let end = Instant::now() + grace;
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
    let patient = PATIENT.get();
    let must_stop = || match patient {
        true => FORCED.load(Ordering::Relaxed),
        false => interrupted(),
    };
    if must_stop() {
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
    let mut told = interrupted();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if must_stop() {
            stop(&mut child, GRACE);
            bail!("interrupted while running {program}");
        }
        if !told && interrupted() {
            told = true;
            complain!(
                "stopping: waiting for {program} to finish; pressing Ctrl+C again would stop it \
                 halfway"
            );
        }
        if let Some(limit) = timeout
            && start.elapsed() >= limit
        {
            stop(&mut child, if patient { LONG_GRACE } else { GRACE });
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
