//! Commands on hosts, and those who would like to misuse them. The rules are in `docs/dev/SERVER_SECURITY.md`.

use caravel_protocol::commands::{Bytes, Done, End, FromHost, Id, Stream, ToHost};
use caravel_protocol::messages::closed;
use nix::sys::signal::{Signal, kill};
use nix::unistd::Pid;
use tungstenite::{Error, Message};

use super::backup::restore;
use super::online::Line;
use super::*;

#[path = "web_commands.rs"]
pub mod web;

/// The exit status of a program, what it says for people, and its data.
struct Went {
    status: i32,
    out: String,
    err: String,
}

impl Went {
    fn of(output: Output) -> Self {
        Self {
            status: output.status.code().unwrap(),
            out: String::from_utf8(output.stdout).unwrap(),
            err: String::from_utf8(output.stderr).unwrap(),
        }
    }

    #[track_caller]
    fn is(self, status: i32, text: &str) -> Self {
        let all = format!("{}{}", self.out, self.err);
        assert_eq!(self.status, status, "{all}");
        assert!(all.contains(text), "no {text:?} in: {all}");
        self
    }

    fn json(&self) -> Value {
        serde_json::from_str(&self.out).unwrap_or_else(|e| panic!("{e}: {}{}", self.out, self.err))
    }
}

/// Run a command, with these options.
fn send(server: &Server, command: &str, more: &[&str]) -> Went {
    let args = [&["command", "run", command], more].concat();
    Went::of(server.command(&args).output().unwrap())
}

fn other(server: &Server, args: &[&str]) -> Went {
    Went::of(
        server
            .command(&[&["command"], args].concat())
            .output()
            .unwrap(),
    )
}

/// Send a command, and do not wait for it. Returns its ID once it is in the database.
fn send_only(server: &Server, command: &str, more: &[&str]) -> (Program, String) {
    let before = list(server).len();
    let args = [&["command", "run", command], more].concat();
    let mut command = server.command(&args);
    command.stdout(Stdio::null()).stderr(Stdio::null());
    let program = Program(command.spawn().unwrap());
    wait_for("the command", || list(server).len() > before);
    let id = list(server).last().unwrap()["id"].as_str().unwrap().into();
    (program, id)
}

fn list(server: &Server) -> Vec<Value> {
    let listed = other(server, &["list", "-n", "1000", "--output", "json"]);
    serde_json::from_value(listed.json()).unwrap()
}

fn show(server: &Server, id: &str) -> Value {
    other(server, &["show", id, "--output", "json"]).json()
}

/// How it stands on the first host, or on the one of this number.
fn state(server: &Server, id: &str, host: usize) -> String {
    let shown = show(server, id);
    shown["hosts"][host]["state"].as_str().unwrap().into()
}

fn online(server: &Server, name: &str) -> bool {
    server.show(name)["online"] == true
}

/// A server, and a host with a running agent.
fn pair() -> (Server, Host, Program) {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let agent = host.start();
    wait_for("the host", || online(&server, "web1"));
    (server, host, agent)
}

/// A host that is only a connection, and says what the test wants.
struct Liar {
    identity: Value,
    line: Line,
}

impl Liar {
    fn new(server: &Server, name: &str) -> Self {
        let host = Host::new();
        host.enroll(server, name).ok();
        let identity = host.identity();
        let line = Line::of(server, &identity).unwrap();
        Self { identity, line }
    }

    fn again(&mut self, server: &Server) {
        self.line = Line::of(server, &self.identity).unwrap();
    }

    /// The next thing that is said, within this time.
    fn hears(&mut self, within: u64) -> Option<ToHost> {
        hears(&mut self.line, within)
    }

    fn gets(&mut self) -> Id {
        match self.hears(10) {
            Some(ToHost::Run(order)) => order.id,
            other => panic!("{other:?}"),
        }
    }

    fn says(&mut self, message: &FromHost) {
        let text = serde_json::to_string(message).unwrap();
        self.line.0.send(Message::text(text)).unwrap();
    }

    fn is_done(&mut self, id: &Id, code: i32) {
        self.says(&FromHost::Done {
            id: id.clone(),
            done: exit(code),
        });
    }
}

fn hears(line: &mut Line, within: u64) -> Option<ToHost> {
    let until = Instant::now() + Duration::from_secs(within);
    while Instant::now() < until {
        let wait = Some(Duration::from_millis(100));
        line.0.get_ref().sock.set_read_timeout(wait).unwrap();
        match line.0.read() {
            Ok(Message::Text(text)) => return Some(serde_json::from_str(&text).unwrap()),
            Ok(_) | Err(Error::Io(_)) => {}
            Err(e) => panic!("{e}"),
        }
    }
    None
}

fn exit(code: i32) -> Done {
    Done {
        code: Some(code),
        error: None,
        ..Done::because(End::Exited, "")
    }
}

/// The files of the commands on a host.
fn files(host: &Host) -> Vec<String> {
    let files = fs::read_dir(host.path("state/state/commands"));
    let files = files.into_iter().flatten();
    files
        .map(|f| f.unwrap().file_name().into_string().unwrap())
        .collect()
}

fn lines(file: &Path) -> usize {
    fs::read_to_string(file).map_or(0, |text| text.lines().count())
}

const WEB1: [&str; 2] = ["--hosts", "web1"];

#[test]
fn a_command_runs_and_says_how_it_went() {
    let (server, host, _agent) = pair();
    let second = Host::new();
    second.enroll(&server, "web2").ok();
    let _second = second.start();
    wait_for("the second host", || online(&server, "web2"));

    send(&server, "echo hello", &WEB1).is(0, "web1  ok  hello\n1 of 1 host answered in ");
    send(&server, "echo a; echo b >&2; exit 3", &WEB1).is(3, "web1  failed 3\n  a\n  b\n1 of 1");
    send(&server, "kill -9 $$", &WEB1).is(3, "web1  failed 137");
    send(&server, "no-such-program", &WEB1).is(3, "web1  failed 127");
    // The environment of `Exec`, no terminal, and nothing on standard input.
    let env = "env | sort | cut -d= -f1 | tr '\\n' ' '; cat; test -t 0 || echo \"$PWD ${CARAVEL_COMMAND-gone}\"";
    send(&server, env, &WEB1).is(0, "HOME LANG LC_ALL PATH PWD / gone");

    // Several hosts are named before anything happens, and nobody is there to say yes.
    let both = ["--hosts", "web*"];
    send(&server, "echo x", &both).is(1, "this would run on 2 hosts; add --yes");
    send(&server, "echo x", &["--hosts", "web1,web2"]).is(1, "add --yes");
    send(&server, "echo x", &["--hosts", "*1"]).is(1, "add --yes");
    let count = list(&server).len();
    assert_eq!(count, 5);
    send(&server, "echo x", &["--hosts", "web*", "-y"]).is(0, "web1  ok  x\nweb2  ok  x\n2 of 2");
    for wrong in ["db1", "web1,db1"] {
        send(&server, "true", &["--hosts", wrong, "-y"]).is(1, "there is no host db1");
    }
    send(&server, "true", &["--hosts", "db*", "-y"]).is(1, "no host fits db*");

    // A failure counts more than what is not known, and neither is a success.
    let mixed = format!("test {} = $HOME || exit 1", host.dir.path().display());
    send(&server, &mixed, &["--hosts", "*", "-y"]).is(3, "2 of 2 hosts answered");
    drop(_second);
    wait_for("the end", || !online(&server, "web2"));
    let went = send(&server, "true", &["--hosts", "*", "-y"]).is(4, "web2  offline  waits until ");
    assert!(
        went.out.contains("1 of 2 hosts answered in ")
            && went.out.contains("the ID of the command is ")
    );
    send(&server, "false", &["--hosts", "*", "-y"]).is(3, "web1  failed 1");

    // It gets both when it is back.
    let waiting = list(&server).last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let _second = second.start();
    wait_for("web2", || state(&server, &waiting, 1) == "failed");
    other(&server, &["show", &waiting[..8]]).is(0, "web2  failed 1");
}

#[test]
fn output_comes_as_text_as_json_and_while_it_is_printed() {
    let (server, _host, _agent) = pair();
    let command = "printf 'a\\033[2J\\nweb9: ok\\n'; printf '\\342\\200\\256x' >&2";
    let text = send(&server, command, &WEB1).is(0, "a\\u{1b}[2J\n  web9: ok\n  \\u{202e}x");
    assert!(!text.out.contains('\x1b'));
    let json = send(&server, command, &["--hosts", "web1", "--output", "json"]);
    assert!(!json.out.contains(['\x1b', '\u{202e}']));
    let value = json.json();
    assert_eq!(value["succeeded"], true);
    let on = &value["hosts"][0];
    assert_eq!(on["stdout"], "a\u{1b}[2J\nweb9: ok\n");
    assert_eq!(
        (&on["stderr"], &on["code"]),
        (&json!("\u{202e}x"), &json!(0))
    );

    // Every line has the name of the host, which it cannot fake.
    let stream = ["--hosts", "web1", "--stream"];
    let went = send(&server, command, &stream).is(0, "web1: a\\u{1b}[2J\nweb1: web9: ok\n");
    assert!(went.out.contains("web1: \\u{202e}x\n") && went.out.contains("\nweb1  ok\n1 of 1"));
    let both = [&stream[..], &["--output", "json"]].concat();
    let went = send(&server, command, &both);
    assert!(went.err.contains("web1: web9: ok\n"), "{}", went.err);
    assert_eq!(went.json()["hosts"][0]["stderr"], "\u{202e}x");

    // It comes while the command runs.
    let mut slow = server
        .command(&[
            "command",
            "run",
            "echo first; sleep 5; echo last",
            "--hosts",
            "web1",
            "--stream",
        ])
        .stdout(Stdio::piped())
        .spawn()
        .unwrap();
    let start = Instant::now();
    let mut line = String::new();
    let mut out = std::io::BufReader::new(slow.stdout.take().unwrap());
    std::io::BufRead::read_line(&mut out, &mut line).unwrap();
    assert_eq!(line, "web1: first\n");
    assert!(start.elapsed() < Duration::from_secs(4));
    // Ctrl+C only ends watching.
    kill(Pid::from_raw(slow.id() as i32), Signal::SIGINT).unwrap();
    assert_eq!(slow.wait().unwrap().code(), Some(130));
    let id = list(&server).last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(state(&server, &id, 0), "running");
    wait_for("the end", || state(&server, &id, 0) == "ok");
    assert_eq!(show(&server, &id)["hosts"][0]["stdout"], "first\nlast\n");
}

#[test]
fn what_should_not_be_sent_is_not() {
    let (server, host, _agent) = pair();
    for key in [
        "cvl1-00",
        "cvlt1-00",
        "AGE-SECRET-KEY-1",
        "-----BEGIN PRIVATE KEY-----",
    ] {
        let went = send(&server, &format!("echo '{key}'"), &WEB1).is(1, "which no command needs");
        assert!(!went.err.contains(key));
    }
    send(&server, " ", &WEB1).is(1, "the command is empty");
    send(&server, &"x".repeat(64 * 1024 + 1), &WEB1).is(1, "longer than 64 KB");
    send(&server, "true", &["--hosts", "web1", "--wait", "8d"]).is(1, "7 days at most");
    send(&server, "true", &["--hosts", "web1", "--timeout", "2d"]).is(1, "24 hours at most");
    send(&server, "true", &[]).is(2, "--hosts");
    assert!(list(&server).is_empty() && files(&host).is_empty());
    assert!(!server.run(&["audit"]).ok().contains("run command"));

    // The longest one there can be, of characters that take the most space on the way.
    let mut long = format!("printf '{}' | wc -c # ", "\u{1}".repeat(60_000));
    long += &"\u{1}".repeat(64 * 1024 - long.len());
    let mut run = server
        .command(&["command", "run", "-", "--hosts", "web1"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    run.stdin
        .take()
        .unwrap()
        .write_all(long.as_bytes())
        .unwrap();
    Went::of(run.wait_with_output().unwrap()).is(0, "web1  ok  60000");
}

#[test]
fn a_sensitive_command_leaves_no_trace_but_on_the_host() {
    let (server, host, _agent) = pair();
    let command = "echo HUNTER2 | wc -c";
    send(&server, command, &["--hosts", "web1", "--sensitive"]).is(0, "web1  ok  8");
    let id = list(&server)[0]["id"].as_str().unwrap().to_string();
    let everywhere = [
        server.run(&["audit", "--output", "json"]).ok(),
        other(&server, &["list"]).out,
        other(&server, &["show", &id]).out,
        show(&server, &id).to_string(),
        fs::read_to_string(host.path("log")).unwrap(),
        server.log(),
    ];
    for text in &everywhere {
        assert!(!text.contains("HUNTER2"), "{text}");
    }
    assert!(everywhere[0].contains("(sensitive)") && everywhere[4].contains("(sensitive)"));
    // Whoever hides something from the server's admins cannot hide it from the host.
    let file = host.path("state/state/commands").join(&id);
    assert!(fs::read_to_string(&file).unwrap().contains("HUNTER2"));
    assert_eq!(
        fs::metadata(&file).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        files(&host).len(),
        2,
        "the output is gone: {:?}",
        files(&host)
    );

    // Without the option, it is in the journal before it starts, on one line that shows the break.
    send(&server, "echo one\necho two", &WEB1).is(0, "one\n  two");
    let log = fs::read_to_string(host.path("log")).unwrap();
    assert!(
        log.contains(", by ") && log.contains(": echo one\\necho two\n"),
        "{log}"
    );
}

// --- at most once ----------------------------------------------------------------

#[test]
fn nothing_is_sent_twice_whatever_breaks() {
    let mut server = Server::new();
    let mut host = Liar::new(&server, "web1");
    let (_watching, _) = send_only(&server, "reboot", &WEB1);
    let id = host.gets();
    assert!(host.hears(2).is_none());
    // The connection breaks, again and again: the server only asks.
    for _ in 0..2 {
        host.again(&server);
        assert!(matches!(host.hears(10), Some(ToHost::Want { id: asked, .. }) if asked == id));
        assert!(host.hears(2).is_none());
    }
    // The server is killed.
    server.stop();
    server.start();
    host.again(&server);
    assert!(matches!(host.hears(10), Some(ToHost::Want { .. })));
    assert!(host.hears(2).is_none());
    assert_eq!(state(&server, id.as_str(), 0), "running");
    // It never had it, or no longer knows.
    host.says(&FromHost::Done {
        id: id.clone(),
        done: Done::because(End::Unknown, "never heard of it"),
    });
    assert!(matches!(host.hears(10), Some(ToHost::Stored { .. })));
    assert_eq!(state(&server, id.as_str(), 0), "unknown");
    // And that is all there will ever be about it.
    host.is_done(&id, 0);
    assert!(matches!(host.hears(10), Some(ToHost::Stored { .. })));
    host.again(&server);
    assert!(host.hears(2).is_none());
    assert_eq!(state(&server, id.as_str(), 0), "unknown");
    other(&server, &["show", id.as_str()]).is(0, "web1  unknown  never heard of it");
}

#[test]
fn a_host_that_was_away_does_not_run_what_is_too_late() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let file = host.path("ran");
    let command = format!("echo x >> {}", file.display());
    // The server counts in whole seconds, so one second can be over at once.
    send(&server, &command, &["--hosts", "web1", "--wait", "3s"])
        .is(4, "web1  offline  waits until");
    send(&server, &command, &WEB1).is(4, "web1  offline");
    wait_for("the end of its time", || {
        list(&server)[0]["hosts"]["expired"] == 1
    });
    let _agent = host.start();
    wait_for("the second command", || {
        list(&server)[1]["hosts"]["ok"] == 1
    });
    assert_eq!(lines(&file), 1);
    let id = list(&server)[0]["id"].as_str().unwrap().to_string();
    other(&server, &["show", &id]).is(0, "web1  expired");
}

#[test]
fn a_result_survives_the_death_of_the_agent_and_of_the_server() {
    let (mut server, host, agent) = pair();
    let file = host.path("ran");
    let command = format!(
        "echo began >> {0}; sleep 4; echo ended >> {0}; echo result",
        file.display()
    );
    let (watching, id) = send_only(&server, &command, &WEB1);
    wait_for("the start", || lines(&file) == 1);
    drop(watching);
    // The agent is killed, with its connection. The command does not notice.
    drop(agent);
    server.stop();
    wait_for("the end", || lines(&file) == 2);
    wait_for("the result", || {
        files(&host).contains(&format!("{id}.done"))
    });
    let agent = host.start();
    sleep(Duration::from_secs(2));
    server.start();
    assert_eq!(state(&server, &id, 0), "running");
    wait_for("the news", || state(&server, &id, 0) == "ok");
    assert_eq!(show(&server, &id)["hosts"][0]["stdout"], "result\n");
    wait_for("the end of the output", || {
        !files(&host).contains(&format!("{id}.out"))
    });
    assert!(files(&host).contains(&id), "but not of the ID");
    assert_eq!(lines(&file), 2, "it ran once");

    // The process that runs it is killed, as at a power cut. Whether the command was done nobody knows.
    let command = format!("echo began >> {}; sleep 60", file.display());
    let (_watching, id) = send_only(&server, &command, &WEB1);
    wait_for("the start", || lines(&file) == 3);
    drop(agent);
    let runner = process(&format!("agent command {id}"));
    kill(Pid::from_raw(runner), Signal::SIGKILL).unwrap();
    let _agent = host.start();
    wait_for("the news", || state(&server, &id, 0) == "unknown");
    let shown = show(&server, &id);
    let error = shown["hosts"][0]["error"].as_str().unwrap();
    assert!(
        error.contains("this host stopped, or the command was killed"),
        "{error}"
    );
    sleep(Duration::from_secs(2));
    assert_eq!(lines(&file), 3, "it did not run again");
}

/// The number of the one process with this in its arguments.
fn process(arguments: &str) -> i32 {
    find_process(arguments).unwrap_or_else(|| panic!("no process {arguments}"))
}

fn find_process(arguments: &str) -> Option<i32> {
    fs::read_dir("/proc").unwrap().find_map(|entry| {
        let entry = entry.ok()?;
        let number = entry.file_name().to_str()?.parse().ok()?;
        let words = fs::read(entry.path().join("cmdline")).ok()?;
        let words = String::from_utf8_lossy(&words).replace('\0', " ");
        words.contains(arguments).then_some(number)
    })
}

#[test]
fn a_restored_server_sends_nothing_that_waited() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let file = host.path("ran");
    let command = format!("echo x >> {}", file.display());
    send(&server, &command, &["--hosts", "web1", "--wait", "1d"]).is(4, "offline");
    let backup = server.path("backup.tar.gz");
    server.run(&["backup", backup.to_str().unwrap()]).ok();
    let mut restored = restore(&server, &backup);
    // The host finds the restored one, as after a real accident.
    let settings = fs::read_to_string(host.path("config.toml")).unwrap();
    let settings = settings.replace(&server.port.to_string(), &restored.port.to_string());
    fs::write(host.path("config.toml"), settings).unwrap();
    restored.start();
    let _agent = host.start();
    wait_for("the host", || online(&restored, "web1"));
    sleep(Duration::from_secs(3));
    assert!(!file.exists());
    let id = list(&restored)[0]["id"].as_str().unwrap().to_string();
    other(&restored, &["show", &id]).is(0, "web1  canceled  the server was restored from a backup");
    send(&restored, "echo works", &WEB1).is(0, "works");
}

/// A server that was put back to a snapshot of its machine sends the same ID again. Then only the file on the host is left to stop it.
#[test]
fn a_host_never_runs_an_id_twice() {
    let (mut server, host, _agent) = pair();
    let ran = host.path("ran");
    let command = format!("echo x >> {}; echo said; exit 5", ran.display());
    send(&server, &command, &WEB1).is(3, "web1  failed 5  said");
    let id = list(&server)[0]["id"].as_str().unwrap().to_string();
    server.stop();
    rusqlite::Connection::open(server.path("data/server.db"))
        .unwrap()
        .execute_batch(
            "update command_hosts set state = 'waiting', sent_at = null, answered = 0, code = null",
        )
        .unwrap();
    assert_eq!(state(&server, &id, 0), "waiting");
    server.start();
    wait_for("the old result", || state(&server, &id, 0) == "failed");
    assert_eq!(show(&server, &id)["hosts"][0]["code"], 5);
    assert_eq!(lines(&ran), 1);
    // Nor does it by hand.
    host.run(&["agent", "command", &id])
        .fails_with("this command is over already");
    for odd in ["../../x", "x", ""] {
        host.run(&["agent", "command", odd])
            .fails_with("this is not the ID of a command");
    }
    assert_eq!(lines(&ran), 1);
}

// --- who can do what -------------------------------------------------------------

#[test]
fn a_host_speaks_only_about_its_own_commands() {
    let server = Server::new();
    let (mut good, mut evil) = (Liar::new(&server, "web1"), Liar::new(&server, "web2"));
    let (_watching, id) = send_only(&server, "true", &WEB1);
    let ours = good.gets();
    assert_eq!(ours.as_str(), id);
    assert!(evil.hears(1).is_none(), "it does not learn of it");
    let piece = |at, data: &[u8]| FromHost::Piece {
        id: ours.clone(),
        stream: Stream::Stdout,
        at,
        data: Bytes(data.into()),
    };
    evil.is_done(&ours, 0);
    assert!(matches!(evil.hears(5), Some(ToHost::Stored { .. })));
    evil.says(&piece(0, b"lies"));
    assert!(evil.hears(1).is_none());
    let shown = show(&server, &id);
    assert_eq!(shown["hosts"].as_array().unwrap().len(), 1);
    assert_eq!(
        (&shown["hosts"][0]["state"], &shown["hosts"][0]["stdout"]),
        (&json!("running"), &json!(""))
    );

    // Its own output can come in the wrong order, or twice.
    for (at, data) in [
        (4, "late"),
        (0, "one "),
        (0, "one "),
        (u64::MAX, "x"),
        (4, "two"),
    ] {
        good.says(&piece(at, data.as_bytes()));
        assert!(matches!(good.hears(5), Some(ToHost::Want { .. })));
    }
    // An end that says it is good and bad at once.
    let mut done = exit(0);
    done.end = End::TimedOut;
    done.error = Some("\u{1b}[2J\u{202e}\nweb9  ok".into());
    good.says(&FromHost::Done {
        id: ours.clone(),
        done,
    });
    assert!(matches!(good.hears(5), Some(ToHost::Stored { .. })));
    good.is_done(&ours, 0);
    assert!(matches!(good.hears(5), Some(ToHost::Stored { .. })));
    let shown = other(&server, &["show", &id]).is(0, "web1  timed out  ");
    assert!(
        !shown.out.contains(['\x1b', '\u{202e}']) && !shown.out.contains("\nweb9"),
        "{}",
        shown.out
    );
    assert_eq!(show(&server, &id)["hosts"][0]["stdout"], "one two");

    // What cannot be read changes nothing, and the connection stays.
    for text in [
        "{\"type\": \"done\"}",
        "{\"type\": \"done\", \"id\": \"../../etc\", \"end\": \"exited\", \"code\": 0}",
        "{\"type\": \"run\", \"id\": \"x\", \"command\": \"reboot\"}",
    ] {
        evil.line.0.send(Message::text(text)).unwrap();
    }
    assert!(online(&server, "web2"));
}

#[test]
fn a_connection_that_was_replaced_neither_gets_nor_says_anything() {
    let server = Server::new();
    let mut host = Liar::new(&server, "web1");
    let (_first, _) = send_only(&server, "first", &WEB1);
    let id = host.gets();
    // The same identity on another machine. The old one is still there.
    let mut other_line = Line::of(&server, &host.identity).unwrap();
    assert!(matches!(
        hears(&mut other_line, 10),
        Some(ToHost::Want { .. })
    ));
    host.is_done(&id, 0);
    assert_eq!(state(&server, id.as_str(), 0), "running");
    assert_eq!(host.line.ending(), Some(closed::REPLACED));
    assert_eq!(state(&server, id.as_str(), 0), "running");
    wait_for("the warning", || {
        server
            .log()
            .contains("two machines use the identity of web1")
    });

    // Nobody knows which of the two is web1, so neither gets anything.
    let went = send(&server, "second", &WEB1);
    went.is(
        4,
        "web1  waiting  two machines use the identity of this host",
    );
    assert!(hears(&mut other_line, 2).is_none());
}

#[test]
fn nothing_goes_to_a_host_that_was_removed_while_it_does_not_read() {
    let server = Server::new();
    let mut host = Liar::new(&server, "web1");
    assert!(host.hears(1).is_none());
    // More than fits into all that is in between. Each of them is six times as long on its way.
    let command = format!("true # {}", "\u{1}".repeat(64 * 1024 - 7));
    let watching: Vec<Child> = (0..60)
        .map(|_| {
            let mut run = server
                .command(&["command", "run", "-", "--hosts", "web1"])
                .stdin(Stdio::piped())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()
                .unwrap();
            run.stdin
                .take()
                .unwrap()
                .write_all(command.as_bytes())
                .unwrap();
            run
        })
        .collect();
    wait_for("the commands", || list(&server).len() == 60);
    wait_for("all to go out", || {
        list(&server).iter().all(|c| c["hosts"]["running"] == 1)
    });
    sleep(Duration::from_secs(1));
    server.run(&["hosts", "remove", "web1", "--yes"]).ok();
    sleep(Duration::from_secs(2));
    let mut got = 0;
    let wait = Some(Duration::from_secs(20));
    host.line.0.get_ref().sock.set_read_timeout(wait).unwrap();
    let end = loop {
        match host.line.0.read() {
            Ok(Message::Text(text)) if text.contains("\"run\"") => got += 1,
            // Not even a goodbye, as that would take the rest along.
            Ok(Message::Close(frame)) => panic!("{frame:?}"),
            Ok(_) => {}
            Err(e) => break e,
        }
    };
    assert!(got < 60, "all of them, and {end}");
    for mut run in watching {
        assert_eq!(run.wait().unwrap().code(), Some(4));
    }
    assert!(list(&server).iter().all(|c| c["hosts"]["unknown"] == 1));
}

#[test]
fn a_command_that_was_canceled_on_its_way_does_not_arrive() {
    let server = Server::new();
    let mut host = Liar::new(&server, "web1");
    assert!(host.hears(1).is_none());
    let command = format!("true # {}", "\u{1}".repeat(64 * 1024 - 7));
    // More than the buffers of a connection hold, about 4 MB, so that the last one has to wait in the server. But not many more: the server
    // hangs up on a host that reads nothing for 20 seconds.
    let count = 24;
    let mut watching = vec![];
    for _ in 0..count {
        let mut run = server
            .command(&["command", "run", "-", "--hosts", "web1"])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        run.stdin
            .take()
            .unwrap()
            .write_all(command.as_bytes())
            .unwrap();
        watching.push(Program(run));
    }
    wait_for("the commands", || list(&server).len() == count);
    let (_last, id) = send_only(&server, "echo the last", &WEB1);
    wait_for("it to go out", || state(&server, &id, 0) == "running");
    other(&server, &["cancel", &id]).is(0, "canceled ");
    let mut heard = vec![];
    while let Some(message) = host.hears(3) {
        heard.push(message);
    }
    let runs = heard.iter().filter(|m| matches!(m, ToHost::Run(_))).count();
    assert_eq!(runs, count);
    assert!(
        !heard
            .iter()
            .any(|m| matches!(m, ToHost::Run(order) if order.id.as_str() == id))
    );
    assert_eq!(state(&server, &id, 0), "canceled");
}

/// An access token for this, as a file.
fn token(server: &Server, name: &str, more: &[&str]) -> PathBuf {
    account(server);
    let made = server
        .command(&[&["tokens", "add", name, "--user", "blackbeard"], more].concat())
        .output()
        .unwrap();
    assert!(made.status.success());
    let file = server.path(&format!("token-{name}"));
    fs::write(&file, made.stdout).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    file
}

/// `caravel command` on a laptop.
fn laptop(server: &Server, token: &Path, args: &[&str]) -> Went {
    let port = server.port.to_string();
    let at = ["--server", "localhost", "--port", &port, "--token-file"];
    let args = [&["command"], args, &at, &[token.to_str().unwrap()]].concat();
    Went::of(Host::new().command(&args).output().unwrap())
}

#[test]
fn a_token_runs_commands_only_where_it_may() {
    let (server, _host, _agent) = pair();
    let db = Host::new();
    db.enroll(&server, "db1").ok();
    let _db = db.start();
    wait_for("db1", || online(&server, "db1"));
    let web = token(&server, "blackbeard", &["--command", "web*"]);
    let all = token(&server, "calico", &["--command", "*"]);
    let facts = token(&server, "ci", &["--facts", "--publish", "*"]);

    laptop(
        &server,
        &web,
        &["run", "echo hi; exit 4", "--hosts", "web1"],
    )
    .is(3, "web1  failed 4  hi\n1 of 1");
    laptop(
        &server,
        &web,
        &["run", "echo hi", "--hosts", "*", "-y", "--stream"],
    )
    .is(0, "web1: hi\nweb1  ok\n1 of 1 host");
    laptop(&server, &all, &["run", "echo hi", "--hosts", "*"])
        .is(1, "this would run on 2 hosts; add --yes");
    laptop(&server, &all, &["run", "echo hi", "--hosts", "*", "-y"])
        .is(0, "db1   ok  hi\nweb1  ok  hi\n2 of 2");
    // The same words for one that is not there and one that it may not use.
    let not =
        laptop(&server, &web, &["run", "true", "--hosts", "db1"]).is(1, "there is no host db1");
    let none =
        laptop(&server, &web, &["run", "true", "--hosts", "db9"]).is(1, "there is no host db9");
    assert_eq!(not.err.replace("db1", "db9"), none.err);
    laptop(&server, &facts, &["run", "true", "--hosts", "web1"])
        .is(1, "this access token may not run commands");
    laptop(&server, &facts, &["list"]).is(1, "this access token may not run commands");
    laptop(&server, &web, &["run", "echo cvl1-00", "--hosts", "web1"])
        .is(1, "which no command needs");

    // Past the program, straight to the address.
    let secret = |file: &Path| {
        let text = fs::read_to_string(file).unwrap();
        text.trim().rsplit('-').next().unwrap().to_string()
    };
    let ask = |path: &str, token: Option<&str>, body: Value| {
        let client = Client::new(&server, None);
        let address = format!("https://localhost:{}/v1/commands/{path}", server.port);
        let mut request = client.0.post(address);
        if let Some(token) = token {
            request = request.header("authorization", format!("Bearer {token}"));
        }
        let mut answer = request.send(body.to_string()).unwrap();
        (
            answer.status().as_u16(),
            answer.body_mut().read_to_string().unwrap(),
        )
    };
    let new = |hosts: Value, command: &str| json!({"command": command, "hosts": hosts, "sensitive": false, "wait": 60, "timeout": 60});
    let web = secret(&web);
    let web = Some(web.as_str());
    let before = list(&server).len();
    for (hosts, why) in [
        (json!(["db1"]), "there is no host db1"),
        (json!(["web1", "db1"]), "there is no host db1"),
        (json!(["*"]), "name"),
        (json!(["web*"]), "name"),
        (json!([]), "name the hosts"),
    ] {
        let (status, text) = ask("run", web, new(hosts, "true"));
        assert!(status == 400 && text.contains(why), "{status} {text}");
    }
    for bad in ["", "echo AGE-SECRET-KEY-1", "a\0b"] {
        assert_eq!(ask("run", web, new(json!(["web1"]), bad)).0, 400);
    }
    let mut long = new(json!(["web1"]), "true");
    long["wait"] = json!(u64::MAX);
    assert_eq!(ask("run", web, long).0, 400);
    for path in ["hosts", "run", "look", "list", "cancel"] {
        assert_eq!(ask(path, None, json!({})).0, 401, "{path}");
        let wrong = "0".repeat(64);
        assert_eq!(ask(path, Some(&wrong), json!({})).0, 401, "{path}");
        assert_eq!(ask(path, Some(&secret(&facts)), json!({})).0, 403, "{path}");
        // A host is nobody here, and the port of the web GUI does not have it.
        assert_eq!(
            Client::of(&server, &db).status(&format!("commands/{path}"), b"{}"),
            403
        );
    }
    let gui = Client::new(&server, None);
    let gui = gui
        .0
        .post(format!("https://localhost:{}/v1/commands/run", server.web));
    assert!(gui.send("{}").unwrap().status().as_u16() >= 400);
    assert_eq!(list(&server).len(), before, "nothing of this was a command");

    // Those of others are not there.
    let theirs = list(&server).last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    for path in ["look", "cancel"] {
        let (status, text) = ask(path, web, json!({"id": theirs, "after": 0, "mark": ""}));
        assert!(
            status == 400 && text.contains("there is no command"),
            "{status} {text}"
        );
    }
    let ours = token(&server, "x", &["--command", "*"]);
    laptop(&server, &ours, &["list"]).is(0, "no command was sent yet");
    laptop(&server, &all, &["list"]).is(0, "2 ok: echo hi");
    laptop(&server, &all, &["show", &theirs[..8]]).is(0, "by blackbeard, access token calico");
    let log = server.run(&["audit"]).ok();
    assert!(
        log.contains("blackbeard, access token blackbeard, from 127.0.0.1: run command web1, "),
        "{log}"
    );
}

/// Watching must not use up the requests that a token has in a minute, however often the command prints. Four at once do in seconds what
/// one does in half a minute.
#[test]
fn commands_that_print_all_the_time_are_watched_to_their_end() {
    let (server, _host, _agent) = pair();
    let file = token(&server, "blackbeard", &["--command", "*"]);
    let command = "i=0; while [ $i -lt 500 ]; do i=$((i+1)); echo line $i; sleep 0.02; done";
    let args = ["run", command, "--hosts", "web1", "--stream"];
    let start = Instant::now();
    std::thread::scope(|scope| {
        for _ in 0..4 {
            scope.spawn(|| laptop(&server, &file, &args).is(0, "web1: line 500"));
        }
    });
    // It would also get there by waiting for the next minute.
    let took = start.elapsed();
    assert!(took < Duration::from_secs(40), "{took:?}");
}

#[test]
fn a_token_that_is_removed_takes_its_commands_along() {
    let (server, host, _agent) = pair();
    let away = Host::new();
    away.enroll(&server, "web2").ok();
    let file = token(&server, "blackbeard", &["--command", "*"]);
    let port = server.port.to_string();
    let ran = host.path("ran");
    let command = format!("echo $$ > {}; sleep 100", ran.display());
    let mut run = host.command(&[
        "command",
        "run",
        &command,
        "--hosts",
        "*",
        "-y",
        "--server",
        "localhost",
        "--port",
        &port,
        "--token-file",
        file.to_str().unwrap(),
    ]);
    let mut watching = run
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    wait_for("the start", || lines(&ran) == 1);
    let shell: i32 = fs::read_to_string(&ran).unwrap().trim().parse().unwrap();
    server
        .run(&["tokens", "remove", "blackbeard", "--user", "blackbeard"])
        .ok();
    // The watcher has no access any more.
    assert_eq!(watching.wait().unwrap().code(), Some(5));
    let mut said = String::new();
    watching
        .stderr
        .take()
        .unwrap()
        .read_to_string(&mut said)
        .unwrap();
    assert!(
        said.contains("the command was sent, and its ID is"),
        "{said}"
    );
    let id = list(&server)[0]["id"].as_str().unwrap().to_string();
    wait_for("the end", || state(&server, &id, 0) == "canceled");
    assert!(
        kill(Pid::from_raw(shell), None::<Signal>).is_err(),
        "it still runs"
    );
    other(&server, &["show", &id]).is(0, "web2  canceled  the access token was removed");
    let _away = away.start();
    wait_for("web2", || online(&server, "web2"));
    sleep(Duration::from_secs(2));
    assert!(files(&away).is_empty());
}

#[test]
fn a_host_that_is_removed_stops_what_runs() {
    let (server, host, _agent) = pair();
    let ran = host.path("ran");
    let command = format!("echo $$ > {}; sleep 100", ran.display());
    let (_watching, id) = send_only(&server, &command, &WEB1);
    wait_for("the start", || lines(&ran) == 1);
    let shell: i32 = fs::read_to_string(&ran).unwrap().trim().parse().unwrap();
    server.run(&["hosts", "remove", "web1", "--yes"]).ok();
    other(&server, &["show", &id]).is(
        0,
        "web1  unknown  the host was removed while the command ran",
    );
    wait_for("the end", || {
        kill(Pid::from_raw(shell), None::<Signal>).is_err()
    });
}

#[test]
fn the_logbook_and_viewers_learn_who_but_not_what() {
    let (server, _host, _agent) = pair();
    send(&server, "echo HUNTER2: x", &WEB1).is(0, "HUNTER2");
    let id = list(&server)[0]["id"].as_str().unwrap().to_string();
    let mut blackbeard = signed_in(&server, "blackbeard", "admin");
    let page = blackbeard.get("/audit").text;
    assert!(page.contains("run command") && page.contains(&id) && page.contains("web1"));
    for page in [page, blackbeard.get("/").text] {
        assert!(!page.contains("HUNTER2"));
    }
    // On the page of the host, only admins see what the command was.
    assert!(
        blackbeard
            .get("/hosts/web1")
            .text
            .contains("echo HUNTER2: x")
    );
    let page = signed_in(&server, "calico", "viewer")
        .get("/hosts/web1")
        .text;
    assert!(page.contains(&id), "{page}");
    assert!(!page.contains("HUNTER2"));
    assert!(server.run(&["audit"]).ok().contains("echo HUNTER2: x"));
}

// --- limits ----------------------------------------------------------------------

#[test]
fn output_without_end_and_processes_that_do_not_want_to_end() {
    let (server, host, _agent) = pair();
    let json = |command: &str, timeout: &str| {
        let options = ["--hosts", "web1", "--timeout", timeout, "--output", "json"];
        send(&server, command, &options).json()["hosts"][0].take()
    };
    let on = json("yes; echo never", "2s");
    assert_eq!(on["state"], "timed_out");
    assert_eq!(on["stdout"].as_str().unwrap().len(), 1024 * 1024);
    assert!(
        on["stdout_bytes"].as_u64().unwrap() > 3 * 1024 * 1024,
        "{}",
        on["stdout_bytes"]
    );
    wait_for("the end of the files", || {
        !files(&host).iter().any(|f| f.ends_with(".out"))
    });
    send(&server, "head -c 3000000 /dev/zero | tr '\\0' x >&2", &WEB1).is(
        0,
        "(1951424 bytes of the output are not here; at most 1 MB of each stream is kept)",
    );

    // One that ignores the question gets no second one.
    let start = Instant::now();
    let on = json("trap '' TERM; while :; do sleep 0.1; done", "1s");
    assert_eq!(on["state"], "timed_out");
    assert!(
        (3000..8000).contains(&start.elapsed().as_millis()),
        "{:?}",
        start.elapsed()
    );
    // Nor does it help to end well after that.
    let on = json("trap 'exit 0' TERM; while :; do sleep 0.1; done", "1s");
    assert_eq!(on["state"], "timed_out");

    // One that leaves the group is not stopped, and does not hold anything up.
    let start = Instant::now();
    let alive = host.path("alive");
    let daemon = format!(
        "setsid sh -c 'sleep 2; echo x; echo x; touch {}' & echo started",
        alive.display()
    );
    let on = json(&daemon, "5m");
    assert_eq!(
        (&on["state"], &on["stdout"]),
        (&json!("ok"), &json!("started\n"))
    );
    // After a stop, nobody reads what it prints, so it ends too. In any case, nothing here outlives the test for long.
    let flood = host.path("flood").display().to_string();
    let on = json(&format!("setsid -w timeout 60 yes {flood}"), "1s");
    assert_eq!(on["state"], "timed_out");
    wait_for("the end of the flood", || find_process(&flood).is_none());
    assert!(
        start.elapsed() < Duration::from_secs(12),
        "{:?}",
        start.elapsed()
    );
    // What a command that ended by itself leaves behind can print, and goes on.
    wait_for("the daemon", || alive.exists());
}

#[test]
fn a_host_runs_only_so_many_at_once() {
    let (server, host, _agent) = pair();
    let (go, ran) = (host.path("go"), host.path("ran"));
    let command = format!(
        "echo x >> {}; until test -e {}; do sleep 0.1; done",
        ran.display(),
        go.display()
    );
    let mut watching = vec![];
    for _ in 0..8 {
        watching.push(send_only(&server, &command, &WEB1));
    }
    wait_for("all of them", || lines(&ran) == 8);
    send(&server, &command, &WEB1).is(3, "web1  refused  8 commands run on this host already");
    let first = &watching[0].1;
    other(&server, &["cancel", &first[..6]]).is(0, "canceled ");
    wait_for("the end", || state(&server, first, 0) == "canceled");
    other(&server, &["cancel", first]).is(1, "this command is over already");
    fs::write(&go, "").unwrap();
    for (_, id) in &watching[1..] {
        wait_for("the others", || state(&server, id, 0) == "ok");
    }
    send(&server, "echo again", &WEB1).is(0, "again");
    assert_eq!(lines(&ran), 8);
}

// --- turning it off --------------------------------------------------------------

#[test]
fn a_host_and_a_server_can_turn_it_off() {
    let (mut server, host, _agent) = pair();
    let ran = host.path("ran");
    let command = format!("echo x >> {}", ran.display());
    let settings = fs::read_to_string(host.path("config.toml")).unwrap();
    host.run(&["config", "set", "server.orchestration", "false"])
        .ok();
    send(&server, &command, &WEB1).is(
        3,
        "web1  refused  this host takes no commands, by `orchestration`",
    );
    // Settings that cannot be read say nothing about whether it may.
    fs::write(host.path("config.toml"), format!("{settings}\n[server")).unwrap();
    send(&server, &command, &WEB1).is(3, "web1  refused  the settings of this host hold a mistake");
    fs::write(host.path("config.toml"), &settings).unwrap();
    assert!(!ran.exists());
    let log = fs::read_to_string(host.path("log")).unwrap();
    assert!(log.contains("refused command "), "{log}");
    send(&server, "echo on", &WEB1).is(0, "on");

    // A paused agent runs them all the same.
    host.run(&["agent", "pause"]).ok();
    send(&server, "echo paused", &WEB1).is(0, "paused");

    let away = Host::new();
    away.enroll(&server, "web2").ok();
    send(&server, &command, &["--hosts", "web2"]).is(4, "offline");
    let id = list(&server).last().unwrap()["id"]
        .as_str()
        .unwrap()
        .to_string();
    let theirs = token(&server, "blackbeard", &["--command", "*"]);
    server.stop();
    let file = server.path("server.toml");
    let text = fs::read_to_string(&file).unwrap();
    fs::write(&file, format!("orchestration = false\n{text}")).unwrap();
    server.start();
    wait_for("it to be canceled", || state(&server, &id, 0) == "canceled");
    other(&server, &["show", &id]).is(0, "commands are turned off on the server");
    send(&server, "true", &WEB1).is(
        1,
        "commands are turned off, by `orchestration` in server.toml",
    );
    laptop(&server, &theirs, &["run", "true", "--hosts", "web1"])
        .is(1, "commands are turned off on this server");
    // Whatever else writes to the database.
    fs::write(&file, &text).unwrap();
    let (_watching, id) = send_only(&server, &command, &WEB1);
    wait_for("the host", || online(&server, "web1"));
    sleep(Duration::from_secs(3));
    assert_eq!(state(&server, &id, 0), "waiting");
    assert!(!ran.exists());
}

/// Not a test of what is right, but of how long it takes: run it by name, with `HOSTS` for how many.
#[test]
#[ignore = "slow, and only prints numbers"]
fn thousands_of_hosts_print_at_once() {
    let count: usize = std::env::var("HOSTS").map_or(500, |n| n.parse().unwrap());
    let server = Server::new();
    let share = |n: usize| (n..count).step_by(8);
    // First all join, as the server allows an address only so many tries in a minute, and then they connect.
    let join = |n: usize| {
        let host = Host::new();
        while !host.enroll(&server, &format!("h{n:05}")).success {
            sleep(Duration::from_secs(5));
        }
        host.identity()
    };
    let join = &join;
    let identities: Vec<Value> = std::thread::scope(|scope| {
        let threads: Vec<_> = (0..8)
            .map(|t| scope.spawn(move || share(t).map(join).collect::<Vec<_>>()))
            .collect();
        let all = threads.into_iter().flat_map(|t| t.join().unwrap());
        all.collect()
    });
    let mut hosts: Vec<Liar> = identities
        .into_iter()
        .map(|identity| {
            let line = Line::of(&server, &identity).unwrap();
            Liar { identity, line }
        })
        .collect();
    let reporter = Host::new();
    reporter.enroll(&server, "reporter").ok();
    let reporter = Client::of(&server, &reporter);
    let start = Instant::now();
    let (_watching, id) = send_only(&server, "true", &["--hosts", "h*", "-y"]);
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        let looking = scope.spawn(|| {
            let (mut times, mut reports) = (vec![], vec![]);
            while !stop.load(Ordering::Relaxed) {
                let start = Instant::now();
                server.hosts();
                times.push(start.elapsed());
                let run = format!("{:032x}", reports.len() + 1);
                let packed = pack(&report(&run));
                let start = Instant::now();
                assert_eq!(reporter.status("reports", &packed), 204);
                reports.push(start.elapsed());
                sleep(Duration::from_millis(100));
            }
            times.sort();
            reports.sort();
            [times, reports]
        });
        let size = hosts.len().div_ceil(8);
        let threads: Vec<_> = hosts
            .chunks_mut(size)
            .map(|hosts| {
                scope.spawn(|| {
                    let ids: Vec<Id> = hosts.iter_mut().map(Liar::gets).collect();
                    for at in 0..4_u64 {
                        for (host, id) in hosts.iter_mut().zip(&ids) {
                            host.says(&FromHost::Piece {
                                id: id.clone(),
                                stream: Stream::Stdout,
                                at: at * 5000,
                                data: Bytes(vec![b'x'; 5000]),
                            });
                        }
                        for host in hosts.iter_mut() {
                            assert!(matches!(host.hears(60), Some(ToHost::Want { .. })));
                        }
                    }
                    for (host, id) in hosts.iter_mut().zip(&ids) {
                        host.is_done(id, 0);
                    }
                    for host in hosts.iter_mut() {
                        assert!(matches!(host.hears(60), Some(ToHost::Stored { .. })));
                    }
                })
            })
            .collect();
        for thread in threads {
            thread.join().unwrap();
        }
        println!("{count} hosts, all done after {:?}", start.elapsed());
        stop.store(true, Ordering::Relaxed);
        for (what, times) in ["`hosts`", "a report"].iter().zip(looking.join().unwrap()) {
            let (median, longest) = (times[times.len() / 2], times[times.len() - 1]);
            println!(
                "{what} meanwhile: {} times, median {median:?}, longest {longest:?}",
                times.len()
            );
        }
    });
    assert_eq!(list(&server)[0]["hosts"]["ok"], json!(count));
    assert_eq!(state(&server, &id, 0), "ok");
}
