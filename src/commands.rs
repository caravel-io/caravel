//! Commands that the server sends to this host. `docs/dev/SERVER_SECURITY.md` has the design, and what it has to hold out against.
//!
//! A command is a file with the name of its ID, in `state/commands`, which is written before anything else happens and never made twice.
//! `caravel agent command ID` runs it, in a process that has nothing to do with the agent any more, and leaves the output and the result
//! beside it. The connection only passes on what is in these files, so it can end and come back at any time.

use std::fs::{self, DirBuilder, File};
use std::io::{ErrorKind, Read as _, Seek as _, SeekFrom, Write as _};
use std::os::fd::{AsFd as _, OwnedFd};
use std::os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _};
use std::os::unix::process::{CommandExt as _, ExitStatusExt as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::thread::{self, sleep};
use std::time::{Duration, Instant};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::commands::{
    Done, End, Id, MOST_AT_ONCE, MOST_KEPT, MOST_TIME, MOST_WAIT, Order, Stream,
};
use nix::fcntl::{FcntlArg, OFlag, fcntl};
use nix::poll::{PollFd, PollFlags, poll};
use nix::sys::signal::{Signal, killpg};
use nix::unistd::{Pid, Uid};
use serde_json::json;

use crate::command::{PATH, detached};
use crate::config;
use crate::output;
use crate::resource::common::clean_environment;
use crate::state;

/// How long the files are kept, and how many in any case.
const KEEP: Duration = Duration::from_secs(90 * 86400);
// Or one could go while its command could still come, which would then run twice.
const _: () = assert!(KEEP.as_secs() > MOST_WAIT + MOST_TIME);
const KEEP_LAST: usize = 1000;
/// Output of all commands that the server does not have yet.
const MOST_OUTPUT: u64 = 100 * 1024 * 1024;
/// Time that a process group has to end after SIGTERM.
const GRACE: Duration = Duration::from_secs(2);

/// Has the text in the environment, so that it is not in the list of processes, and takes it out before anything else runs.
const SHELL: &str = r#"c=$CARAVEL_COMMAND; unset CARAVEL_COMMAND; eval "$c""#;

/// Where this program is, from before an upgrade could replace it.
static PROGRAM: OnceLock<PathBuf> = OnceLock::new();

/// Called when the connection begins.
pub fn remember_program() -> Result<()> {
    let program = std::env::current_exe().context("finding this program")?;
    let _ = PROGRAM.set(program);
    Ok(())
}

/// The files of all commands.
#[derive(Clone)]
pub struct Folder(PathBuf);

/// What there is to say about a command.
pub enum Standing {
    /// There is no such ID here.
    None,
    Running,
    Done(Done),
}

impl Folder {
    pub fn of(state: &Path) -> Self {
        Self(state::file(state, "commands"))
    }

    fn file(&self, id: &Id, what: &str) -> PathBuf {
        self.0.join(format!("{}{what}", id.as_str()))
    }

    pub fn printed(&self, id: &Id, stream: Stream) -> PathBuf {
        match stream {
            Stream::Stdout => self.file(id, ".out"),
            Stream::Stderr => self.file(id, ".err"),
        }
    }

    fn make(&self) -> Result<()> {
        let mut builder = DirBuilder::new();
        let made = builder.recursive(true).mode(0o700).create(&self.0);
        made.with_context(|| format!("making {}", self.0.display()))
    }

    /// Write down an ID with its command, through to the disk. `None` if it is there already: whatever became of it, it never runs again.
    /// The lock on the file says that something is on it.
    fn claim(&self, id: &Id, text: &str) -> Result<Option<File>> {
        self.make()?;
        let path = self.file(id, "");
        let context = || format!("writing {}", path.display());
        let mut file = match private(&path) {
            Ok(file) => file,
            Err(e) if e.kind() == ErrorKind::AlreadyExists => return Ok(None),
            Err(e) => return Err(e).with_context(context),
        };
        file.try_lock()
            .context("locking it")
            .with_context(context)?;
        file.write_all(text.as_bytes()).with_context(context)?;
        file.sync_all().with_context(context)?;
        File::open(&self.0)
            .and_then(|folder| folder.sync_all())
            .with_context(context)?;
        Ok(Some(file))
    }

    fn result(&self, id: &Id) -> Result<Option<Done>> {
        state::read(&self.file(id, ".done"))
    }

    fn write_result(&self, id: &Id, done: &Done) -> Result<()> {
        let path = self.file(id, ".done");
        let context = || format!("writing {}", path.display());
        let mut new = tempfile::Builder::new()
            .prefix(".done-")
            .tempfile_in(&self.0)
            .with_context(context)?;
        new.write_all(&serde_json::to_vec(done)?)
            .with_context(context)?;
        new.as_file().sync_all().with_context(context)?;
        new.persist(&path).with_context(context)?;
        Ok(())
    }

    /// Whether anything still has the lock of a command.
    fn is_running(&self, id: &Id) -> bool {
        let file = File::open(self.file(id, ""));
        file.is_ok_and(|file| matches!(file.try_lock_shared(), Err(fs::TryLockError::WouldBlock)))
    }

    /// How a command stands. One that neither runs nor has a result ended with the machine, or was killed.
    pub fn standing(&self, id: &Id) -> Result<Standing> {
        if let Some(done) = self.result(id)? {
            return Ok(Standing::Done(done));
        }
        if !self.file(id, "").exists() {
            return Ok(Standing::None);
        }
        if self.is_running(id) {
            return Ok(Standing::Running);
        }
        // It may have ended between the two.
        if let Some(done) = self.result(id)? {
            return Ok(Standing::Done(done));
        }
        let why = "this host stopped, or the command was killed, before there was a result";
        let done = Done::because(End::Unknown, why);
        self.write_result(id, &done)?;
        Ok(Standing::Done(done))
    }

    /// Never run this ID, which the server says that it sent, and which is not here.
    pub fn rule_out(&self, id: &Id) -> Result<Done> {
        let text = json!({"never_came": true}).to_string();
        let claimed = self.claim(id, &text)?;
        let why = "this host does not know of it; the connection may have ended on the way";
        let done = Done::because(End::Unknown, why);
        if claimed.is_some() {
            self.write_result(id, &done)?;
        }
        Ok(done)
    }

    /// Have a command stopped, wherever it runs.
    pub fn stop(&self, id: &Id) -> Result<()> {
        if self.file(id, "").exists() && self.result(id)?.is_none() {
            match private(&self.file(id, ".stop")) {
                Err(e) if e.kind() != ErrorKind::AlreadyExists => return Err(e.into()),
                _ => {}
            }
        }
        Ok(())
    }

    /// Have all of them stopped, as this host does not belong to the server any more.
    pub fn stop_all(&self) -> Result<()> {
        for (id, _) in self.all()? {
            if self.is_running(&id) {
                say!(
                    "stopping command {}, as the server removed this host",
                    id.short()
                );
                self.stop(&id)?;
            }
        }
        Ok(())
    }

    /// The server has the result, so only the ID and what came with it stay.
    pub fn forget_output(&self, id: &Id) {
        for what in [".out", ".err", ".stop"] {
            let _ = fs::remove_file(self.file(id, what));
        }
    }

    /// All commands with the time that they came, the newest first.
    fn all(&self) -> Result<Vec<(Id, std::time::SystemTime)>> {
        let entries = match fs::read_dir(&self.0) {
            Ok(entries) => entries,
            Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
            Err(e) => return Err(e).with_context(|| format!("reading {}", self.0.display())),
        };
        let mut all = vec![];
        for entry in entries {
            let entry = entry?;
            if let Some(Ok(id)) = entry.file_name().to_str().map(Id::parse) {
                all.push((id, entry.metadata()?.modified()?));
            }
        }
        all.sort_by_key(|(_, time)| std::cmp::Reverse(*time));
        Ok(all)
    }

    /// Delete what is old, and output that there is no room for. Returns how many run.
    fn tidy(&self) -> Result<usize> {
        let all = self.all()?;
        let (mut running, mut output) = (0, 0);
        for (n, (id, time)) in all.iter().enumerate() {
            if !self.file(id, ".done").exists() && self.is_running(id) {
                running += 1;
                continue;
            }
            if n >= KEEP_LAST && time.elapsed().is_ok_and(|age| age > KEEP) {
                // The ID last.
                for what in [".out", ".err", ".stop", ".done", ""] {
                    let _ = fs::remove_file(self.file(id, what));
                }
                continue;
            }
            for stream in [Stream::Stdout, Stream::Stderr] {
                output += fs::metadata(self.printed(id, stream)).map_or(0, |meta| meta.len());
            }
            // The result says how much there was.
            if output > MOST_OUTPUT {
                self.forget_output(id);
            }
        }
        Ok(running)
    }

    /// Take a command from the server: write it down, say so in the journal, and start it. Whatever keeps it from starting is a result
    /// too, and never a success.
    pub fn take(&self, order: &Order) -> Result<()> {
        // Right before each start, so that a change of the settings counts at once.
        let refusal = match config::read() {
            Err(_) => Some("the settings of this host hold a mistake".to_string()),
            Ok(config) => match config.server {
                Some(server) if server.orchestration => None,
                _ => Some("this host takes no commands, by `orchestration` in its settings".into()),
            },
        };
        let running = self.tidy()?;
        let refusal = refusal.or_else(|| {
            let busy = format!("{MOST_AT_ONCE} commands run on this host already");
            (running >= MOST_AT_ONCE).then_some(busy)
        });
        let refusal =
            refusal.or_else(|| (order.start_within == 0).then(|| "it came too late".into()));
        let Some(claimed) = self.claim(&order.id, &serde_json::to_string_pretty(order)?)? else {
            return Ok(());
        };
        let text = match order.sensitive {
            true => "(sensitive)".into(),
            // With its line breaks to be seen, or two commands would look like one.
            false => output::plain(&order.command.replace('\n', "\\n"), usize::MAX),
        };
        let (id, who) = (order.id.short(), output::plain(&order.who, 200));
        if let Some(why) = refusal {
            say!("refused command {id} from the server, by {who}: {text}: {why}");
            return self.write_result(&order.id, &Done::because(End::Refused, why));
        }
        say!("command {id} from the server, by {who}: {text}");
        if let Err(e) = self.start(&order.id, claimed) {
            let why = format!("it could not be started: {e:#}");
            complain!("{} command {id}: {why}", output::warning());
            self.write_result(&order.id, &Done::because(End::Refused, why))?;
        }
        Ok(())
    }

    /// Start the process that runs a command. It has the lock from now on, as its standard input.
    fn start(&self, id: &Id, lock: File) -> Result<()> {
        let program = PROGRAM.get().context("the program is not known")?;
        let mut command = own_scope(id, program);
        command.args(["agent", "command", id.as_str()]);
        if let Some(chosen) = config::chosen() {
            command.arg("--config").arg(std::path::absolute(chosen)?);
        }
        let mut child = command
            .process_group(0)
            .stdin(lock)
            .stdout(Stdio::null())
            .spawn()
            .context("starting a process")?;
        // This has the file too.
        drop(command);
        let (folder, id) = (self.clone(), id.clone());
        thread::spawn(move || {
            let status = child.wait();
            // Nothing has begun without this file.
            if !folder.printed(&id, Stream::Stdout).exists()
                && matches!(folder.result(&id), Ok(None))
            {
                let how = status.map_or_else(|e| e.to_string(), |status| status.to_string());
                let why = format!("it could not be started ({how}); the journal may say more");
                let _ = folder.write_result(&id, &Done::because(End::Refused, why));
            }
        });
        Ok(())
    }
}

/// This program, apart from the agent. With systemd, all that a service started is killed when it stops, unless it is in a scope of its
/// own, and a command may well be there to restart or upgrade the agent.
fn own_scope(id: &Id, program: &Path) -> Command {
    let has_systemd = Path::new("/run/systemd/system").is_dir();
    if !has_systemd || !Uid::effective().is_root() {
        return Command::new(program);
    }
    let mut command = Command::new("systemd-run");
    command
        .env("PATH", PATH)
        .args(["--scope", "--quiet", "--collect"])
        .arg(format!("--unit=caravel-command-{}", id.as_str()))
        .arg("--")
        .arg(program);
    command
}

/// A new file, for its owner only.
fn private(path: &Path) -> std::io::Result<File> {
    File::options()
        .create_new(true)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

// --- in the process that runs a command ------------------------------------------

/// `caravel agent command ID`: run a command that was taken, and write down how it went.
pub fn run(id: &str) -> Result<bool> {
    let id = Id::parse(id)?;
    let folder = Folder::of(&state::dir()?);
    let text = fs::read(folder.file(&id, "")).context("there is no such command here")?;
    let order: Order = serde_json::from_slice(&text).context("this command cannot be run")?;
    // The first one to make this file runs it, and there is no second one.
    let stdout = match private(&folder.printed(&id, Stream::Stdout)) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => bail!("this command has begun already"),
        file => file.context("making a file for its output"),
    };
    let ready = stdout.and_then(|stdout| {
        let stderr = private(&folder.printed(&id, Stream::Stderr));
        Ok((stdout, stderr.context("making a file for its output")?))
    });
    let done = match ready {
        _ if folder.result(&id)?.is_some() => bail!("this command is over already"),
        Ok((stdout, stderr)) => execute(&folder, &order, stdout, stderr),
        Err(e) => Done::because(End::Refused, format!("{e:#}")),
    };
    folder.write_result(&id, &done)?;
    Ok(true)
}

fn execute(folder: &Folder, order: &Order, stdout: File, stderr: File) -> Done {
    let stop = folder.file(&order.id, ".stop");
    if stop.exists() {
        return Done::because(End::Canceled, "it was canceled before it started");
    }
    let mut shell = detached("/bin/sh");
    shell
        .args(["-c", SHELL])
        .env_clear()
        .envs(clean_environment(None))
        .env("CARAVEL_COMMAND", &order.command)
        .current_dir("/")
        .stdin(Stdio::null());
    let started = || -> Result<(Child, Printing, Printing)> {
        let (out, to_out) = Printing::to(stdout)?;
        let (err, to_err) = Printing::to(stderr)?;
        let child = shell.stdout(to_out).stderr(to_err).spawn();
        Ok((child.context("running /bin/sh")?, out, err))
    };
    let (mut child, out, err) = match started() {
        Ok(started) => started,
        Err(e) => return Done::because(End::Refused, format!("{e:#}")),
    };
    // Only the command may have the other ends of the pipes, or there is never an end.
    drop(shell);
    let start = Instant::now();
    let limit = Duration::from_secs(order.timeout);
    let (status, end) = loop {
        match child.try_wait() {
            Ok(Some(status)) => break (Some(status), End::Exited),
            Ok(None) => {}
            Err(_) => break (None, End::Unknown),
        }
        let end = match (stop.exists(), start.elapsed() >= limit) {
            (true, _) => Some(End::Canceled),
            (_, true) => Some(End::TimedOut),
            _ => None,
        };
        if let Some(end) = end {
            stop_group(&mut child);
            break (None, end);
        }
        // Short commands should not wait for this, and long ones not keep the processor awake.
        sleep((start.elapsed() / 10).clamp(Duration::from_millis(2), Duration::from_millis(100)));
    };
    let duration_ms = u64::try_from(start.elapsed().as_millis()).unwrap_or(u64::MAX);
    let stopped = matches!(end, End::TimedOut | End::Canceled);
    let ((stdout, all_out), (stderr, all_err)) = (out.finish(stopped), err.finish(stopped));
    let error = match end {
        End::TimedOut => Some(format!("it ran for more than {} s", order.timeout)),
        _ if !all_out || !all_err => Some("not all of its output could be written down".into()),
        _ => None,
    };
    Done {
        end,
        code: status.and_then(code),
        error,
        stdout,
        stderr,
        duration_ms,
    }
}

/// As a shell says it: 128 and the number of the signal, if one ended it.
fn code(status: ExitStatus) -> Option<i32> {
    status.code().or(status.signal().map(|signal| 128 + signal))
}

/// Stop a command with all that it started, apart from what has a process group of its own by now.
fn stop_group(child: &mut Child) {
    let group = Pid::from_raw(child.id().cast_signed());
    let _ = killpg(group, Signal::SIGTERM);
    let end = Instant::now() + GRACE;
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

/// What a command prints to one stream, on its way to a file. All of it is read and counted, and only the first part kept, so that it can
/// neither fill the disk nor be held up.
struct Printing {
    ended: Arc<AtomicBool>,
    reading: thread::JoinHandle<(u64, bool, Option<File>)>,
}

impl Printing {
    fn to(file: File) -> Result<(Self, Stdio)> {
        let (reader, writer) = std::io::pipe()?;
        let reader = File::from(OwnedFd::from(reader));
        set_blocking(&reader, false)?;
        let ended = Arc::<AtomicBool>::default();
        let flag = Arc::clone(&ended);
        let reading = thread::spawn(move || copy(reader, file, &flag));
        Ok((Self { ended, reading }, writer.into()))
    }

    /// How much there was, and whether the first part of it could be kept. If the command ended by itself, what it left in the background
    /// can go on printing, which goes nowhere. If it was `stopped`, whatever escaped that ends as soon as it prints, as nobody reads it.
    fn finish(self, stopped: bool) -> (u64, bool) {
        self.ended.store(true, Ordering::Release);
        let Ok((size, all, rest)) = self.reading.join() else {
            return (0, false);
        };
        if let Some(reader) = rest
            && !stopped
            && set_blocking(&reader, true).is_ok()
        {
            // Without a reader, a daemon that the command started would be killed as soon as it prints.
            let _ = Command::new("cat")
                .env("PATH", PATH)
                .current_dir("/")
                .process_group(0)
                .stdin(reader)
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn();
        }
        (size, all)
    }
}

/// Copy until nobody can write any more, or until the command has `ended` and the pipe is empty.
fn copy(mut from: File, mut to: File, ended: &AtomicBool) -> (u64, bool, Option<File>) {
    let mut buffer = vec![0; 64 * 1024];
    let (mut size, mut kept, mut all) = (0_u64, 0_u64, true);
    let mut after = 0_u64;
    loop {
        // Before reading, so that nothing that it printed last is missed.
        let last = ended.load(Ordering::Acquire);
        match from.read(&mut buffer) {
            Ok(0) => return (size, all, None),
            Ok(n) => {
                size += n as u64;
                let part = usize::try_from(MOST_KEPT - kept).unwrap_or(0).min(n);
                if all && part > 0 {
                    // A full disk is no reason to stop the command.
                    all = to.write_all(&buffer[..part]).is_ok();
                    kept += part as u64;
                }
                // Something in the background that never stops printing is not waited for.
                after += if last { n as u64 } else { 0 };
                if after > MOST_KEPT {
                    return (size, all, Some(from));
                }
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) if e.kind() == ErrorKind::WouldBlock && last => return (size, all, Some(from)),
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                let mut wait = [PollFd::new(from.as_fd(), PollFlags::POLLIN)];
                let _ = poll(&mut wait, 20_u16);
            }
            Err(_) => return (size, false, None),
        }
    }
}

fn set_blocking(file: &File, blocking: bool) -> Result<()> {
    let mut flags = OFlag::from_bits_truncate(fcntl(file, FcntlArg::F_GETFL)?);
    flags.set(OFlag::O_NONBLOCK, !blocking);
    fcntl(file, FcntlArg::F_SETFL(flags))?;
    Ok(())
}

/// A part of what a command printed, as far as it is there.
pub fn part(path: &Path, from: u64, most: usize) -> Result<Vec<u8>> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(vec![]),
        Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
    };
    if file.metadata()?.size() <= from {
        return Ok(vec![]);
    }
    file.seek(SeekFrom::Start(from))?;
    let mut part = vec![];
    file.take(most as u64).read_to_end(&mut part)?;
    Ok(part)
}

#[cfg(test)]
mod tests {
    use std::time::SystemTime;

    use super::*;

    fn folder() -> (tempfile::TempDir, Folder) {
        let dir = tempfile::tempdir().unwrap();
        let folder = Folder::of(dir.path());
        (dir, folder)
    }

    /// A command that is over, and came this long ago.
    fn over(folder: &Folder, days: u64) -> Id {
        let id = Id::random().unwrap();
        drop(folder.claim(&id, "{}").unwrap().unwrap());
        let done = Done::because(End::Exited, "");
        folder.write_result(&id, &done).unwrap();
        let time = SystemTime::now() - Duration::from_secs(days * 86400);
        let file = File::options()
            .write(true)
            .open(folder.file(&id, ""))
            .unwrap();
        file.set_modified(time).unwrap();
        id
    }

    #[test]
    fn an_id_is_used_once_also_if_it_only_comes_later() {
        let (_dir, folder) = folder();
        let id = Id::random().unwrap();
        assert!(matches!(folder.standing(&id).unwrap(), Standing::None));
        assert_eq!(folder.rule_out(&id).unwrap().end, End::Unknown);
        // The command was on its way all the time.
        assert!(folder.claim(&id, "{}").unwrap().is_none());
        let Standing::Done(done) = folder.standing(&id).unwrap() else {
            panic!("it is not over");
        };
        assert_eq!(done.end, End::Unknown);

        // Whoever took one and is gone cannot say how it ended.
        let id = Id::random().unwrap();
        let taken = folder.claim(&id, "{}").unwrap().unwrap();
        assert!(matches!(folder.standing(&id).unwrap(), Standing::Running));
        assert!(folder.claim(&id, "{}").unwrap().is_none());
        drop(taken);
        let Standing::Done(done) = folder.standing(&id).unwrap() else {
            panic!("it is not over");
        };
        assert_eq!(done.end, End::Unknown);
    }

    #[test]
    fn old_ids_go_but_never_the_last_thousand() {
        let (_dir, folder) = folder();
        let old: Vec<Id> = (0..3).map(|n| over(&folder, 200 + n)).collect();
        folder.tidy().unwrap();
        assert_eq!(folder.all().unwrap().len(), 3);
        // One could still come for 7 days, so those that are not old stay, however many there are.
        for _ in 0..KEEP_LAST + 1 {
            over(&folder, 8);
        }
        folder.tidy().unwrap();
        assert_eq!(folder.all().unwrap().len(), KEEP_LAST + 1);
        assert!(old.iter().all(|id| !folder.file(id, ".done").exists()));
    }

    #[test]
    fn output_that_waits_has_a_limit_and_the_oldest_goes() {
        let (_dir, folder) = folder();
        let ids: Vec<Id> = (0..3).map(|n| over(&folder, 3 - n)).collect();
        for id in &ids {
            let file = private(&folder.printed(id, Stream::Stdout)).unwrap();
            file.set_len(MOST_OUTPUT / 2).unwrap();
        }
        folder.tidy().unwrap();
        let left = ids
            .iter()
            .map(|id| folder.printed(id, Stream::Stdout).exists());
        assert_eq!(left.collect::<Vec<_>>(), [false, true, true]);
        // How it went is still known.
        assert!(
            matches!(folder.standing(&ids[0]).unwrap(), Standing::Done(done) if done.end == End::Exited)
        );
    }
}
