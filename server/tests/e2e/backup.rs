//! `caravel-server backup`, while the server is busy.

use std::os::unix::fs::MetadataExt;
use std::sync::atomic::{AtomicBool, Ordering};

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

#[test]
fn a_backup_disturbs_nobody_and_can_be_restored() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let client = Client::of(&server, &host);
    let is_done = AtomicBool::new(false);
    let count = std::thread::scope(|scope| {
        let backups = scope.spawn(|| {
            let mut count = 0;
            while !is_done.load(Ordering::Relaxed) {
                let file = server.path(&format!("{count}.tar.gz"));
                server
                    .run(&["backup", file.to_str().unwrap()])
                    .says("saved ");
                count += 1;
            }
            count
        });
        let mut said = vec![];
        for n in 0..60 {
            let mut report = report(&format!("00000000-0000-0000-0000-{n:012}"));
            // Large, so that the copy takes a moment.
            report["facts"]["text"] = "x".repeat(500_000).into();
            said.push(client.status("reports", &pack(&report)));
        }
        is_done.store(true, Ordering::Relaxed);
        assert!(said.iter().all(|status| *status == 204), "{said:?}");
        backups.join().unwrap()
    });
    assert!(count > 3, "only {count} backups");

    let mut runs = 0;
    for n in 0..count {
        let file = server.path(&format!("{n}.tar.gz"));
        assert_eq!(fs::metadata(&file).unwrap().mode() & 0o777, 0o600);
        let restored = restore(&server, &file);
        let mode = fs::metadata(restored.path("data")).unwrap().mode();
        assert_eq!(mode & 0o777, 0o700);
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
    let mut restored = restore(&server, &server.path(&format!("{}.tar.gz", count - 1)));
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
fn an_older_backup_stays_if_a_new_one_fails() {
    let server = Server::new();
    let lock = fs::File::options()
        .create(true)
        .append(true)
        .open(server.path("data/backup.lock"))
        .unwrap();
    // As another backup that takes long.
    lock.lock().unwrap();
    let file = server.path("b.tar.gz");
    fs::write(&file, "the last one").unwrap();
    let args = ["backup", file.to_str().unwrap()];
    server.run(&args).fails_with("another backup is being made");
    assert_eq!(fs::read_to_string(&file).unwrap(), "the last one");
    drop(lock);
    server.run(&args).says("saved ");
    let folder = server.dir.path().to_str().unwrap();
    server.run(&["backup", folder]).fails_with("is a folder");
}
