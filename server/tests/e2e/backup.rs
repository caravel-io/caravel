//! `caravel-server backup`, while the server is busy.

use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};

use caravel_protocol::module::{HostedModule, Stored};

use super::hosting::{ask, sha256, token, upload, version};
use super::*;

/// Unpack a backup and make its settings fit the new place.
fn restore(server: &Server, file: &Path) -> Server {
    let dir = TempDir::new().unwrap();
    let tar = Command::new("tar")
        .args(["-xzf", file.to_str().unwrap(), "-C"])
        .arg(dir.path())
        .output()
        .unwrap();
    assert!(tar.status.success(), "{tar:?}");
    let old = server.dir.path().strip_prefix("/").unwrap();
    let restored = Server {
        dir: TempDir::new().unwrap(),
        port: free_port(),
        web: free_port(),
        running: None,
    };
    fs::rename(dir.path().join(old).join("data"), restored.path("data")).unwrap();
    let settings = fs::read_to_string(dir.path().join(old).join("server.toml")).unwrap();
    let settings = settings
        .replace(
            server.dir.path().to_str().unwrap(),
            restored.dir.path().to_str().unwrap(),
        )
        .replace(&server.port.to_string(), &restored.port.to_string())
        .replace(&server.web.to_string(), &restored.web.to_string());
    fs::write(restored.path("server.toml"), settings).unwrap();
    restored
}

fn module(n: usize) -> (HostedModule, Vec<u8>) {
    // Not to be compressed, so that it takes a moment.
    let code: Vec<u8> = (0..4000u32)
        .flat_map(|i| hex::decode(sha256(format!("{n} {i}").as_bytes())).unwrap())
        .collect();
    (version(&format!("v1.0.{n}"), &code), code)
}

/// Says so also if the test fails, as the other thread would go on for ever.
struct Done<'a>(&'a AtomicBool);

impl Drop for Done<'_> {
    fn drop(&mut self) {
        self.0.store(true, Ordering::Relaxed);
    }
}

#[test]
fn a_backup_disturbs_nobody_and_can_be_restored() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let secret = token(&server, &host, "ci", &["--publish", "web"]);
    let client = Client::of(&server, &host);
    // Without a break, for as long as others work.
    const ROUNDS: usize = 12;
    let is_done = AtomicBool::new(false);
    let made = std::thread::scope(|scope| {
        let backups = scope.spawn(|| {
            let mut n = 0;
            while n < 6 || !is_done.load(Ordering::Relaxed) {
                let file = server.path(&format!("{n}.tar.gz"));
                server
                    .run(&["backup", file.to_str().unwrap()])
                    .says("saved ");
                n += 1;
            }
            n
        });
        let done = Done(&is_done);
        for count in 0..ROUNDS {
            let (head, code) = module(count);
            let body = upload(&serde_json::to_value(&head).unwrap(), &[&code]);
            let (status, said) = ask(&server, &secret, "modules/publish", &body);
            assert_eq!(status, 200, "{said}");
            let report = report(&format!("00000000-0000-0000-0000-{count:012}"));
            assert_eq!(client.status("reports", &pack(&report)), 204);
            if count % 2 == 1 {
                let old = format!("v1.0.{}", count - 1);
                server
                    .run(&["modules", "remove", "web", &old, "--yes"])
                    .ok();
            }
        }
        drop(done);
        backups.join().unwrap()
    });

    let mut runs = 0;
    for n in 0..made {
        let file = server.path(&format!("{n}.tar.gz"));
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        let restored = restore(&server, &file);
        assert_eq!(
            fs::metadata(restored.path("data")).unwrap().mode() & 0o777,
            0o700
        );
        let verified = restored.run(&["modules", "verify"]).ok();
        assert!(!verified.contains("missing"), "{verified}");
        let hosts = restored.run(&["hosts"]).ok();
        assert!(hosts.contains("web1  managed"), "{hosts}");
        let audit = restored.run(&["audit"]).ok();
        assert!(audit.contains("make backup"), "{audit}");
        let shown = restored.run(&["hosts", "show", "web1", "--output", "json"]);
        let shown: Value = serde_json::from_str(&shown.ok()).unwrap();
        let seen = shown["runs"].as_array().unwrap().len();
        assert!(seen >= runs, "a later backup has less");
        runs = seen;
    }
    // The host does not notice that it is another machine.
    let mut restored = restore(&server, &server.path(&format!("{}.tar.gz", made - 1)));
    restored.start();
    let client = Client::of(&restored, &host);
    let last = report("00000000-0000-0000-0001-000000000000");
    assert_eq!(client.status("reports", &pack(&last)), 204);
    // Nothing is left of the work.
    let left = fs::read_dir(server.path("data")).unwrap();
    let left: Vec<_> = left.map(|e| e.unwrap().file_name()).collect();
    assert!(!left.iter().any(|name| name == "backup.db"), "{left:?}");
}

#[test]
fn only_deleting_waits_for_a_backup() {
    let (server, laptop) = (Server::new(), Host::new());
    let secret = token(&server, &laptop, "ci", &["--publish", "web"]);
    let publish = |n: usize| {
        let (head, code) = module(n);
        let body = upload(&serde_json::to_value(&head).unwrap(), &[&code]);
        assert_eq!(ask(&server, &secret, "modules/publish", &body).0, 200);
        let Stored { sha256, .. } = head.code;
        server.path("data/modules").join(sha256)
    };
    let first = publish(1);
    // As a backup that takes long.
    let lock = fs::File::options()
        .create(true)
        .append(true)
        .open(server.path("data/backup.lock"))
        .unwrap();
    lock.lock().unwrap();
    let second = publish(2);
    server
        .run(&["modules", "remove", "web", "v1.0.1", "--yes"])
        .ok();
    assert!(first.exists() && second.exists());
    let file = server.path("b.tar.gz");
    fs::write(&file, "the last one").unwrap();
    let args = ["backup", file.to_str().unwrap()];
    server.run(&args).fails_with("another backup is being made");
    assert_eq!(fs::read_to_string(&file).unwrap(), "the last one");
    // Not by dropping it: a program that another test is starting has a copy of it for a moment.
    lock.unlock().unwrap();
    server
        .run(&["modules", "remove", "web", "v1.0.2", "--yes"])
        .ok();
    assert!(!first.exists() && !second.exists());

    // A mount that is gone is an error, and the rest can be saved without it.
    fs::rename(server.path("data/modules"), server.path("away")).unwrap();
    server
        .run(&args)
        .fails_with("`--no-modules` makes a backup");
    server
        .run(&["backup", file.to_str().unwrap(), "--no-modules"])
        .says("saved ");
    let folder = server.dir.path().to_str().unwrap();
    server.run(&["backup", folder]).fails_with("is a folder");
}
