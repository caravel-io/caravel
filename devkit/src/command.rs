//! The one way to run external programs.
//!
//! In a module: `command::run_ok(clean_command("nginx").arg("-t"), command::MINUTES)`, which fails if the
//! command does. [`run`] leaves that to you.
//!
//! What a program prints is kept until the program itself ends, so a background process that goes on
//! cannot block the run. Each command gets its own process group,
//! which is killed as a whole on timeout or interrupt. One from [`detached`] gets no terminal either.

use std::cell::Cell;
use std::ffi::OsString;
use std::fs::File;
use std::io::{ErrorKind, Read, Seek, SeekFrom, Write};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::fs::PermissionsExt as _;
use std::os::unix::process::{CommandExt, ExitStatusExt as _};
use std::path::Path;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::thread::{self, JoinHandle, sleep};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use nix::errno::Errno;
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::poll::{PollFd, PollFlags, poll};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Pid, Uid};
use signal_hook::consts::{SIGHUP, SIGINT, SIGQUIT, SIGTERM};
use signal_hook::iterator::Signals;

use crate::units;

/// The `PATH` given to programs, rather than whatever Caravel was started with.
pub const PATH: &str = "/usr/local/sbin:/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin";

/// A timeout for a command that should not take long, as `Exec` has.
pub const MINUTES: Option<Duration> = Some(Duration::from_secs(300));

/// How much of each output stream is kept.
const CAPTURE: u64 = 1024 * 1024;
/// A command that prints more than this is stopped, or one that never ends would fill the disk. This is `max_output` in
/// `config.toml`, which Caravel gives to the programs of modules too.
static MOST_OUTPUT: AtomicU64 = AtomicU64::new(MOST_OUTPUT_DEFAULT);
#[doc(hidden)]
pub const MOST_OUTPUT_DEFAULT: u64 = 1_000_000_000;

#[doc(hidden)]
pub fn most_output() -> u64 {
    MOST_OUTPUT.load(Ordering::Relaxed)
}

#[doc(hidden)]
pub fn set_most_output(bytes: u64) {
    MOST_OUTPUT.store(bytes, Ordering::Relaxed);
}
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

/// This is the program of a module, which Caravel itself can stop.
static IN_MODULE: AtomicBool = AtomicBool::new(false);

/// Have the program of a module stop its own commands when Caravel stops it.
pub(crate) fn in_module() -> Result<()> {
    IN_MODULE.store(true, Ordering::Relaxed);
    handle_signals()
}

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
    let start = Instant::now();
    while start.elapsed() < duration {
        if interrupted() {
            bail!("interrupted");
        }
        let left = duration.saturating_sub(start.elapsed());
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
    /// The exit code, or 128 and the number of the signal that ended it, as a shell says it.
    pub fn code(&self) -> Option<i32> {
        let status = self.status;
        status.code().or(status.signal().map(|signal| 128 + signal))
    }

    /// What happened, for an error message: the exit code, and what [`Output::explain`] gives.
    pub fn failure(&self) -> String {
        match self.explain() {
            text if text.is_empty() => format!("({}), without a message", self.status),
            text => format!("({}): {text}", self.status),
        }
    }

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
    let (mut start, mut end) = (part(0, CAPTURE)?, part(length.saturating_sub(TAIL), TAIL)?);
    if length > CAPTURE {
        start.truncate(whole_until(&start));
    }
    if length > TAIL {
        end.drain(..whole_from(&end));
    }
    Ok((start, end))
}

/// Where the first whole line of a text begins that was cut off before, or the first whole word if it
/// is one line. Half a secret would not be recognized as one, and so be shown.
fn whole_from(text: &str) -> usize {
    let after = |found: Option<usize>| found.map(|at| at + 1);
    let line = after(text.find('\n')).filter(|at| *at < text.len());
    line.or_else(|| after(text.find(' '))).unwrap_or(text.len())
}

/// The same for a text that was cut off at its end. In one that is a single endless word, only the last
/// 4 KiB can be half a secret.
fn whole_until(text: &str) -> usize {
    let last = text.floor_char_boundary(text.len().saturating_sub(4096));
    let line = text[last..].rfind('\n').map(|at| last + at + 1);
    line.or_else(|| text[last..].rfind(' ').map(|at| last + at))
        .unwrap_or(last)
}

/// Gives a program a session of its own. Part of util-linux.
const SETSID: &str = "/usr/bin/setsid";

/// A command without the terminal that Caravel was started from. Otherwise one that runs as another
/// user could read what is typed there, and one that asks for a password would wait for ever, as
/// nobody sees it.
pub fn detached(program: &str) -> Command {
    if !Path::new(SETSID).exists() {
        return Command::new(program);
    }
    let mut command = Command::new(SETSID);
    command.arg(program);
    command
}

/// The program and arguments of a command, without what Caravel put in front of it.
fn words(command: &Command) -> Vec<String> {
    let all = std::iter::once(command.get_program()).chain(command.get_args());
    let mut words: Vec<String> = all
        .map(|word| word.to_string_lossy().into_owned())
        .collect();
    if words[0] == SETSID {
        words.remove(0);
    }
    if words[0] == SETPRIV
        && let Some(end) = words.iter().position(|word| word == "--")
    {
        words.drain(..=end);
    }
    words
}

/// Changes user without a login session. Part of util-linux.
pub(crate) const SETPRIV: &str = "/usr/bin/setpriv";

fn stop(child: &mut Child, grace: Duration) {
    // Caravel gives the program of a module as long, which must be enough for this too.
    let grace = match IN_MODULE.load(Ordering::Relaxed) {
        true => grace.min(GRACE / 2),
        false => grace,
    };
    let group = Pid::from_raw(child.id() as i32);
    let _ = killpg(group, Signal::SIGTERM);
    let end = Instant::now() + grace;
    // The shell can be gone long before what it started.
    while Instant::now() < end
        && (matches!(child.try_wait(), Ok(None)) || killpg(group, None::<Signal>).is_ok())
    {
        sleep(Duration::from_millis(20));
    }
    let _ = killpg(group, Signal::SIGKILL);
    // It has no group of its own yet if `setsid` did not get to that.
    let _ = child.kill();
    let _ = child.wait();
}

/// Run a command to completion with no stdin. `timeout` of `None` waits forever.
pub fn run(command: &mut Command, timeout: Option<Duration>) -> Result<Output> {
    run_with(command, Stdio::null(), timeout)
}

/// Like [`run`], and `watch` can stop it with an error, such as when it has written too much. It is called often, so it
/// has to be quick.
pub fn run_watched(
    command: &mut Command,
    timeout: Option<Duration>,
    watch: &mut dyn FnMut() -> Result<()>,
) -> Result<Output> {
    collect(command, Stdio::null(), timeout, watch)
}

/// Like [`run`], failing if the command does. The error shows its arguments, so they must
/// not hold anything secret.
pub fn run_ok(command: &mut Command, timeout: Option<Duration>) -> Result<Output> {
    let output = run(command, timeout)?;
    if !output.status.success() {
        bail!("{} failed {}", words(command).join(" "), output.failure());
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

/// Where to look for programs. Never where a user says if Caravel runs as root, as `su` and
/// `sudo -E` keep the user's `PATH`, which can lead to programs of theirs.
pub fn search_path() -> OsString {
    let own = std::env::var_os("PATH").filter(|_| !Uid::effective().is_root());
    own.unwrap_or_else(|| PATH.into())
}

/// Fill in what a program should have, unless `command` says otherwise.
fn complete_environment(command: &mut Command) {
    let has = |command: &Command, name: &str| command.get_envs().any(|(n, _)| n == name);
    if !has(command, "PATH") {
        command.env("PATH", search_path());
    }
    // systemd does not tell a service where its home is, and git needs it to find its settings.
    if std::env::var_os("HOME").is_none()
        && !has(command, "HOME")
        && let Some(home) = std::env::home_dir()
    {
        command.env("HOME", home);
    }
}

fn run_with(command: &mut Command, stdin: Stdio, timeout: Option<Duration>) -> Result<Output> {
    collect(command, stdin, timeout, &mut || Ok(()))
}

fn collect(
    command: &mut Command,
    stdin: Stdio,
    timeout: Option<Duration>,
    watch: &mut dyn FnMut() -> Result<()>,
) -> Result<Output> {
    let slow = if PATIENT.get() { LONG_GRACE } else { GRACE };
    let (status, stdout, stderr) = finish(command, stdin, timeout, slow, watch)?;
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

/// What a program of a module did with a question.
pub struct Answer {
    pub status: ExitStatus,
    pub stdout: Vec<u8>,
    /// The end of what it printed for people.
    pub stderr: String,
}

/// Run a program that reads `input` and answers on standard output, both of any length up to
/// `limit` bytes. Neither is ever in a file that has a name, as they may hold a secret.
pub fn exchange(
    command: &mut Command,
    input: &[u8],
    limit: u64,
    timeout: Duration,
) -> Result<Answer> {
    let mut stdin = unnamed_file()?;
    stdin.write_all(input)?;
    stdin.seek(SeekFrom::Start(0))?;
    let (status, mut stdout, stderr) =
        finish(command, stdin.into(), Some(timeout), GRACE, &mut || Ok(()))?;
    if stdout.seek(SeekFrom::End(0))? > limit {
        bail!("it answered with more than {} MB", limit / 1024 / 1024);
    }
    stdout.seek(SeekFrom::Start(0))?;
    let mut answer = vec![];
    stdout.read_to_end(&mut answer)?;
    Ok(Answer {
        status,
        stdout: answer,
        stderr: read_back(stderr)?.1,
    })
}

/// A file in memory, or one that is deleted already where that cannot be.
fn unnamed_file() -> Result<File> {
    #[cfg(target_os = "linux")]
    {
        use nix::sys::memfd::{MFdFlags, memfd_create};
        if let Ok(file) = memfd_create("caravel", MFdFlags::MFD_CLOEXEC) {
            return Ok(file.into());
        }
    }
    Ok(tempfile::tempfile()?)
}

/// Run a command that people watch, such as a compiler, with everything it prints for them on the
/// screen. Returns what it wrote to standard output, if it succeeded. Ctrl+C stops it.
pub fn watch(command: &mut Command) -> Result<Vec<u8>> {
    let program = command.get_program().to_string_lossy().into_owned();
    let output = command
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .output()
        .with_context(|| format!("running {program}"))?;
    if !output.status.success() {
        bail!("{program} failed ({})", output.status);
    }
    Ok(output.stdout)
}

/// What a program prints, on its way from a pipe to a file without a name.
///
/// The program cannot get the file itself: `/dev/stderr` is then that file, and a shell that writes to it empties it first.
struct Capture {
    file: File,
    size: Arc<AtomicU64>,
    /// The program has ended, so what is in the pipe is all there is.
    ended: Arc<AtomicBool>,
    copying: Option<JoinHandle<Result<Option<File>>>>,
}

impl Capture {
    /// Also returns what the program has to write to.
    fn new() -> Result<(Self, Stdio)> {
        let dir = std::env::temp_dir();
        let file = tempfile::tempfile()
            .with_context(|| format!("making a temporary file in {}", dir.display()))?;
        let (reader, writer) = std::io::pipe()?;
        let (reader, writer) = (File::from(OwnedFd::from(reader)), OwnedFd::from(writer));
        // Another user may open `/dev/stderr` again, which is this pipe. Not every system lets it be changed.
        let writer = File::from(writer);
        let _ = writer.set_permissions(std::fs::Permissions::from_mode(0o666));
        set_blocking(&reader, false)?;
        let (size, ended) = (Arc::default(), Arc::default());
        let copying = {
            let (to, size, ended) = (file.try_clone()?, Arc::clone(&size), Arc::clone(&ended));
            thread::spawn(move || copy(reader, to, &size, &ended))
        };
        let capture = Self {
            file,
            size,
            ended,
            copying: Some(copying),
        };
        Ok((capture, writer.into()))
    }

    /// All that the program printed. What it left running in the background may go on printing, which goes nowhere.
    fn finish(mut self) -> Result<File> {
        self.ended.store(true, Ordering::Release);
        let copying = self.copying.take().context("this was finished already")?;
        let Ok(rest) = copying.join() else {
            bail!("reading what a program prints went wrong");
        };
        if let Some(reader) = rest.context("keeping what a program prints")? {
            swallow(reader);
        }
        Ok(self.file.try_clone()?)
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        self.ended.store(true, Ordering::Release);
    }
}

fn set_blocking(file: &File, blocking: bool) -> Result<()> {
    let mut flags = OFlag::from_bits_truncate(fcntl(file, FcntlArg::F_GETFL)?);
    flags.set(OFlag::O_NONBLOCK, !blocking);
    fcntl(file, FcntlArg::F_SETFL(flags))?;
    Ok(())
}

/// Copy until nobody can write any more, or until the program has `ended` and the pipe is empty. The pipe is returned then,
/// as something else still has it.
fn copy(
    mut from: File,
    mut to: File,
    size: &AtomicU64,
    ended: &AtomicBool,
) -> Result<Option<File>> {
    let mut buffer = vec![0; 64 * 1024];
    loop {
        // Before reading, so that nothing it printed last is missed.
        let last = ended.load(Ordering::Acquire);
        match from.read(&mut buffer) {
            Ok(0) => return Ok(None),
            Ok(n) => {
                to.write_all(&buffer[..n])?;
                size.fetch_add(n as u64, Ordering::Relaxed);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock && last => return Ok(Some(from)),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                let mut wait = [PollFd::new(from.as_fd(), PollFlags::POLLIN)];
                match poll(&mut wait, 20u16) {
                    Ok(_) | Err(Errno::EINTR) => {}
                    Err(e) => return Err(e.into()),
                }
            }
            Err(e) => return Err(e.into()),
        }
    }
}

/// Have a `cat` read the rest. Without a reader, a daemon that a command started would be killed as soon as it prints.
fn swallow(reader: File) {
    if set_blocking(&reader, true).is_ok() {
        let _ = Command::new("cat")
            .env("PATH", PATH)
            .current_dir("/")
            .process_group(0)
            .stdin(reader)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
    }
}

/// Run a command to its end, with files for what it prints. `slow` is the time it gets to stop
/// after its timeout.
fn finish(
    command: &mut Command,
    stdin: Stdio,
    timeout: Option<Duration>,
    slow: Duration,
    watch: &mut dyn FnMut() -> Result<()>,
) -> Result<(ExitStatus, File, File)> {
    let patient = PATIENT.get();
    let must_stop = || match patient {
        true => FORCED.load(Ordering::Relaxed),
        false => interrupted(),
    };
    if must_stop() {
        bail!("interrupted");
    }
    let ((stdout, to_stdout), (stderr, to_stderr)) = (Capture::new()?, Capture::new()?);
    let program = words(command).swap_remove(0);
    complete_environment(command);
    // `setsid` makes a group as well, and would run the program in the background if it had one.
    if command.get_program() != SETSID {
        command.process_group(0);
    }
    let child = command
        .stdin(stdin)
        .stdout(to_stdout)
        .stderr(to_stderr)
        .spawn()
        .with_context(|| format!("running {program}"));
    // Only the program may have these now, or there is never an end.
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let mut child = child?;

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
        let printed = |to: &Capture| to.size.load(Ordering::Relaxed);
        if printed(&stdout).max(printed(&stderr)) > most_output() {
            stop(&mut child, GRACE);
            bail!(
                "{program} was stopped, as it printed more than {}, which is max_output in the settings; send the output to a file or \
                 /dev/null",
                units::show_size(most_output())
            );
        }
        if let Err(error) = watch() {
            stop(&mut child, GRACE);
            return Err(error);
        }
        if !told && interrupted() {
            told = true;
            let _ = writeln!(
                std::io::stderr(),
                "stopping: waiting for {program} to finish; pressing Ctrl+C again would stop it \
                 halfway"
            );
        }
        if let Some(limit) = timeout
            && start.elapsed() >= limit
        {
            stop(&mut child, slow);
            bail!("{program} timed out after {} s", limit.as_secs());
        }
        sleep(wait);
        wait = (wait * 2).min(Duration::from_millis(50));
    };

    Ok((status, stdout.finish()?, stderr.finish()?))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sh(code: &str) -> Command {
        let mut command = detached("/bin/sh");
        command.args(["-c", code]);
        command
    }

    #[test]
    fn half_a_line_is_left_out_where_output_was_cut() {
        assert_eq!(&"cret\nnext"[whole_from("cret\nnext")..], "next");
        assert_eq!(&"cret and more"[whole_from("cret and more")..], "and more");
        assert_eq!(whole_from("cret"), 4);
        assert_eq!(&"one\nsec"[..whole_until("one\nsec")], "one\n");
        assert_eq!(whole_until("sec"), 0);
        assert_eq!(whole_until(&"é".repeat(3000)), 1904);
        let out = run(&mut sh("printf 'password%2000s\\nend' x"), MINUTES).unwrap();
        assert_eq!(out.explain(), "end");
    }

    #[test]
    fn what_a_shell_started_gets_time_to_stop() {
        let dir = tempfile::TempDir::new().unwrap();
        let done = dir.path().join("done");
        let code = "sh -c 'trap \"sleep 0.3; touch $0; exit\" TERM; while :; do sleep 0.05; done' FILE; true";
        let code = code.replace("FILE", &done.display().to_string());
        let error = run(&mut sh(&code), Some(Duration::from_millis(300)));
        assert!(error.is_err_and(|e| e.to_string().contains("/bin/sh timed out")));
        assert!(done.exists());
    }

    #[test]
    fn a_watched_command_can_be_stopped() {
        let start = Instant::now();
        let mut watch = || match start.elapsed() > Duration::from_millis(200) {
            true => bail!("enough"),
            false => Ok(()),
        };
        let error = run_watched(&mut sh("sleep 30"), MINUTES, &mut watch);
        assert!(error.is_err_and(|e| e.to_string() == "enough"));
        assert!(start.elapsed() < Duration::from_secs(10));
    }

    #[test]
    fn output_may_be_opened_again() {
        let code = "echo a >&2; echo b >/dev/stderr; echo c; echo d | tee /dev/stderr; echo e >/dev/stdout; exit 3";
        let out = run(&mut sh(code), MINUTES).unwrap();
        assert_eq!(
            (out.stdout.as_str(), out.stderr.as_str()),
            ("c\nd\ne\n", "a\nb\nd\n")
        );
        assert_eq!(out.code(), Some(3));
        let killed = run(&mut sh("kill -TERM $$; sleep 5"), MINUTES).unwrap();
        assert_eq!(killed.code(), Some(143));
    }

    #[test]
    fn all_of_a_long_output_is_read() {
        let out = run(&mut sh("yes 1234567 | head -c 8000000; echo end"), MINUTES).unwrap();
        assert!(out.stdout.starts_with("1234567\n1234567\n"));
        assert!(out.stdout_tail.ends_with("end\n"));
    }

    /// A daemon that a command starts does not hold up the run, and can go on printing.
    #[test]
    fn what_goes_on_in_the_background_is_not_waited_for_nor_killed() {
        let dir = tempfile::TempDir::new().unwrap();
        let done = dir.path().join("done");
        let code = format!(
            "(sleep 0.5; echo x; echo x >&2; sleep 0.1; echo y && touch {}) & echo started",
            done.display()
        );
        let start = Instant::now();
        let out = run(&mut sh(&code), MINUTES).unwrap();
        assert!(start.elapsed() < Duration::from_millis(450));
        assert_eq!(out.stdout, "started\n");
        assert!(!done.exists());
        while !done.exists() {
            assert!(start.elapsed() < Duration::from_secs(20), "it was killed");
            sleep(Duration::from_millis(20));
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_detached_command_has_no_terminal_and_no_wrapper_in_messages() {
        let mut command = sh("ps -o tty= -p $$ 2>/dev/null; : </dev/tty");
        assert!(!run(&mut command, MINUTES).unwrap().status.success());
        let error = run_ok(&mut sh("exit 4"), MINUTES).map(|_| ()).unwrap_err();
        let error = error.to_string();
        assert_eq!(
            error,
            "/bin/sh -c exit 4 failed (exit status: 4), without a message"
        );
    }
}
