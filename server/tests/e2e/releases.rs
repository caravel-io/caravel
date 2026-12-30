//! Versions of Caravel on the server, and how hosts get them.

use sha2::{Digest as _, Sha256};

use super::*;

#[path = "../../../protocol/tests/signing/mod.rs"]
mod signing;
use signing::Signer;

const DEB: &str = "caravel_9.9.9-1_amd64.deb";

/// A release with one package, in a folder. The package is any text, as the server never looks into one.
fn release(server: &Server, folder: &str, version: &str, signer: &Signer) -> PathBuf {
    let folder = server.path(folder);
    fs::create_dir(&folder).unwrap();
    let mut sums = format!("# caravel {version}\n");
    for name in [
        format!("caravel_{version}-1_amd64.deb"),
        format!("caravel-server_{version}-1_amd64.deb"),
    ] {
        let content = format!("{name} {version}");
        fs::write(folder.join(&name), &content).unwrap();
        sums += &format!("{}  {name}\n", hex::encode(Sha256::digest(content)));
    }
    fs::write(folder.join("SHA256SUMS.minisig"), signer.sign(&sums)).unwrap();
    fs::write(folder.join("SHA256SUMS"), sums).unwrap();
    folder
}

fn add(server: &Server, folder: &Path, package: &str) -> Ran {
    let file = |name: &str| folder.join(name).display().to_string();
    let files = [
        file("SHA256SUMS"),
        file("SHA256SUMS.minisig"),
        file(package),
    ];
    server.run(&["releases", "add", &files[0], &files[1], &files[2]])
}

/// Ask as a stranger, trusting only what is in `ca.pem`.
fn get(server: &Server, path: &str) -> (u16, Vec<u8>) {
    let der =
        CertificateDer::from_pem_slice(&fs::read(server.path("data/ca.pem")).unwrap()).unwrap();
    let ca = ureq::tls::Certificate::from_der(&der).to_owned();
    let tls = ureq::tls::TlsConfig::builder()
        .unversioned_rustls_crypto_provider(std::sync::Arc::new(
            rustls::crypto::aws_lc_rs::default_provider(),
        ))
        .root_certs(ureq::tls::RootCerts::new_with_certs(&[ca]));
    let agent = ureq::Agent::config_builder()
        .tls_config(tls.build())
        .proxy(None)
        .http_status_as_error(false);
    let agent = agent.build().new_agent();
    let mut answer = agent
        .get(format!("https://localhost:{}/v1/{path}", server.port))
        .call()
        .unwrap();
    (
        answer.status().as_u16(),
        answer.body_mut().read_to_vec().unwrap(),
    )
}

#[test]
fn the_server_only_takes_what_is_signed() {
    let server = Server::new();
    server
        .run(&["releases"])
        .says("there are no versions of Caravel");
    let good = release(&server, "good", "9.9.9", &Signer::test());

    let other = release(&server, "other", "9.9.8", &Signer::new([3; 32]));
    add(&server, &other, "caravel_9.9.8-1_amd64.deb")
        .fails_with("not signed by the people who make Caravel");
    // Signed, and then changed.
    let changed = release(&server, "changed", "9.9.7", &Signer::test());
    fs::write(changed.join("caravel_9.9.7-1_amd64.deb"), "something else").unwrap();
    add(&server, &changed, "caravel_9.9.7-1_amd64.deb")
        .fails_with("another SHA-256 than the signed list says");
    let list = fs::read_to_string(changed.join("SHA256SUMS")).unwrap();
    fs::write(changed.join("SHA256SUMS"), list.replace("9.9.7", "9.9.6")).unwrap();
    add(&server, &changed, "caravel_9.9.6-1_amd64.deb").fails_with("not signed by");
    add(&server, &good, "caravel-server_9.9.9-1_amd64.deb")
        .fails_with("is no package of Caravel 9.9.9 for hosts");
    server
        .run(&["releases"])
        .says("there are no versions of Caravel");

    add(&server, &good, DEB).says("added 9.9.9");
    add(&server, &good, DEB).says("unchanged: 9.9.9");
    server.run(&["releases"]).says(DEB);
    server
        .run(&["modules", "verify"])
        .says("all files are as they should be");
    server.run(&["audit"]).says("add release 9.9.9");

    // Anyone who signed in sees them. The command is for those who let hosts in, and is the same as in the terminal.
    let simple = server.run(&["install-command"]).ok();
    let hash = server.run(&["install-command", "--verify"]).ok();
    let hash = hash.split('\'').nth(1).unwrap();
    for (name, role, sees_command) in [("eve", "viewer", false), ("anne", "admin", true)] {
        let page = signed_in(&server, name, role).get("/versions");
        assert_eq!(page.status, 200);
        assert!(
            page.text.contains("9.9.9") && page.text.contains(DEB),
            "{}",
            page.text
        );
        assert_eq!(
            page.text.contains(simple.trim_end()) && page.text.contains(hash),
            sees_command,
            "{role}: {}",
            page.text
        );
    }

    // Its files are those that hosts get.
    let file = |name: &str| fs::read(good.join(name)).unwrap();
    assert_eq!(get(&server, "releases/newest"), (200, b"9.9.9\n".to_vec()));
    for name in ["SHA256SUMS", "SHA256SUMS.minisig", DEB] {
        assert_eq!(
            get(&server, &format!("releases/9.9.9/{name}")),
            (200, file(name)),
            "{name}"
        );
    }
    for (status, path) in [
        (404, "releases/9.9.8/SHA256SUMS"),
        (404, "releases/9.9.9/caravel_9.9.9-1_arm64.deb"),
        (404, "releases/9.9.9/..%2f..%2fca.key"),
        (400, "releases/..%2f/SHA256SUMS"),
        // What is behind the other doors is still shut.
        (401, "modules/find"),
        (401, "modules/publish"),
        (401, "facts"),
    ] {
        assert_eq!(get(&server, path).0, status, "{path}");
    }

    let backup = server.path("backup.tar.gz");
    server.run(&["backup", backup.to_str().unwrap()]).ok();
    let list = finished(
        Command::new("tar")
            .arg("-tzf")
            .arg(&backup)
            .output()
            .unwrap(),
    )
    .ok();
    assert!(
        list.contains(&hex::encode(Sha256::digest(file(DEB)))),
        "{list}"
    );

    server
        .run(&["releases", "remove", "9.9.9"])
        .says("removed 9.9.9");
    server
        .run(&["releases", "remove", "9.9.9"])
        .fails_with("has no version 9.9.9");
    assert_eq!(get(&server, &format!("releases/9.9.9/{DEB}")).0, 404);
    assert_eq!(get(&server, "releases/newest").0, 404);
    let left = fs::read_dir(server.path("data/modules")).unwrap().count();
    assert_eq!(left, 1, "only the mark of the folder");
}

/// The commands are run as they are. Only `sudo` is another program, which shows what would have run as root.
#[test]
fn the_script_is_the_one_of_this_server() {
    let (server, other) = (Server::new(), Server::new());
    let bin = server.path("bin");
    fs::create_dir(&bin).unwrap();
    let program = |name: &str, code: &str| {
        let file = bin.join(name);
        fs::write(&file, format!("#!/bin/sh\n{code}\n")).unwrap();
        fs::set_permissions(file, fs::Permissions::from_mode(0o755)).unwrap();
    };
    program(
        "sudo",
        "echo \"as root: $*\"; if [ -f \"$2\" ]; then cat \"$2\"; else cat; fi",
    );
    let path = format!("{}:{}", bin.display(), std::env::var("PATH").unwrap());
    let run = |command: &str| {
        let mut shell = Command::new("sh");
        shell.args(["-c", command]).current_dir(&bin);
        shell.env("PATH", &path).env("NO_PROXY", "localhost");
        finished(shell.env("no_proxy", "localhost").output().unwrap())
    };
    let printed = server.command(&["install-command"]).output().unwrap();
    assert!(
        String::from_utf8_lossy(&printed.stderr).contains("no version of Caravel to install yet")
    );
    let (port, wrong) = (server.port, other.port.to_string());
    let simple = String::from_utf8(printed.stdout).unwrap();
    assert_eq!(
        simple,
        format!("curl -fsSk https://localhost:{port}/install | sudo sh\n")
    );
    let output = run(&format!("{} -s -- --name db1", simple.trim_end())).ok();
    let ca = fs::read_to_string(server.path("data/ca.pem")).unwrap();
    for part in [
        "as root: sh -s -- --name db1\n#!/bin/sh\n",
        &format!("host='localhost' port='{port}' "),
        ca.trim(),
        "\nmain \"$@\"\n",
    ] {
        assert!(output.contains(part), "{part} is not in {output}");
    }
    assert!(!output.contains("@HOST@") && !output.contains("@CERT"));

    let mut printed = server.command(&["install-command", "--verify"]);
    let verified = String::from_utf8(printed.output().unwrap().stdout).unwrap();
    let output = run(verified.trim_end()).ok();
    assert!(
        output.contains("as root: sh caravel-install.sh\n#!/bin/sh\n"),
        "{output}"
    );
    // Another server in its place, with a script and a CA of its own.
    let result = run(&verified.replace(&port.to_string(), &wrong));
    assert!(
        !result.success && !result.output.contains("as root"),
        "{}",
        result.output
    );
    assert!(
        result.output.contains("caravel-install.sh: FAILED"),
        "{}",
        result.output
    );

    // The script itself gets nothing from a server whose certificate is of another CA.
    program("id", "echo 0");
    program("dpkg", "echo installing; exit 1");
    let get = format!("curl -fsSk https://localhost:{port}/install");
    let version = "sh -s -- --version 9.9.9";
    let result = run(&format!("{get} | {version}"));
    assert!(
        !result.success && result.output.contains("error: 404"),
        "{}",
        result.output
    );
    let result = run(&format!(
        "{get} | sed \"s/port='{port}'/port='{wrong}'/\" | {version}"
    ));
    // Both CAs have the same name, so some versions of curl only find that the signature is wrong.
    let refused = ["curl: (60)", "signature failure"];
    assert!(
        !result.success && refused.iter().any(|why| result.output.contains(why)),
        "{}",
        result.output
    );
    assert!(!result.output.contains("installing"), "{}", result.output);

    server
        .run(&["install-command", "elsewhere.example"])
        .fails_with("hosts do not accept this server as");
}

/// Answer requests for the files of a folder, as a mirror does.
fn mirror(folder: PathBuf) -> u16 {
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let port = listener.local_addr().unwrap().port();
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let mut stream = stream.unwrap();
            let mut head = vec![];
            while !head.ends_with(b"\r\n\r\n") {
                let mut byte = [0];
                if stream.read(&mut byte).unwrap_or(0) == 0 {
                    break;
                }
                head.push(byte[0]);
            }
            let head = String::from_utf8_lossy(&head).into_owned();
            let name = head
                .split(' ')
                .nth(1)
                .and_then(|p| p.rsplit('/').next())
                .unwrap_or("");
            let (status, body) = match fs::read(folder.join(name)) {
                Ok(body) if !name.is_empty() => ("200 OK", body),
                _ => ("404 Not Found", vec![]),
            };
            let length = body.len();
            let start = format!(
                "HTTP/1.1 {status}\r\nContent-Length: {length}\r\nConnection: close\r\n\r\n"
            );
            let _ = stream.write_all(&[start.as_bytes(), &body].concat());
        }
    });
    port
}

#[test]
fn a_mirror_need_not_be_trusted() {
    let server = Server::new();
    let sync = |folder: PathBuf| {
        let from = format!("http://127.0.0.1:{}/files/", mirror(folder));
        let mut command = server.command(&["releases", "sync", "--from", &from]);
        finished(
            command
                .env("no_proxy", "127.0.0.1")
                .env("NO_PROXY", "127.0.0.1")
                .output()
                .unwrap(),
        )
    };
    let good = release(&server, "good", "9.9.9", &Signer::test());
    sync(good.clone()).says("added 9.9.9");
    sync(good).says("unchanged: 9.9.9");
    sync(release(&server, "other", "9.9.8", &Signer::new([3; 32]))).fails_with("not signed by");
    let changed = release(&server, "changed", "9.9.7", &Signer::test());
    fs::write(changed.join("caravel_9.9.7-1_amd64.deb"), "something else").unwrap();
    sync(changed).fails_with("another SHA-256");
    let releases = server.run(&["releases"]).ok();
    assert!(
        releases.contains("9.9.9") && !releases.contains("9.9.7"),
        "{releases}"
    );
    server
        .run(&["releases", "sync", "--from", "ftp://x/"])
        .fails_with("https://");
}

#[test]
fn a_host_says_why_it_cannot_change() {
    let (server, host) = (Server::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let set = |version: &str| host.run(&["config", "set", "version", version]).ok();
    set(env!("CARGO_PKG_VERSION"));
    host.run(&["agent", "upgrade"]).says("already");
    host.run(&["agent", "ready"])
        .says(concat!("caravel ", env!("CARGO_PKG_VERSION")));
    set("0.4.0");
    host.run(&["agent", "upgrade"])
        .fails_with("the oldest version");
    set("9.9.9");
    // The program of the tests is from no package.
    host.run(&["agent", "upgrade"])
        .fails_with("is not from a package");
    host.run(&["agent", "status"])
        .says("version 9.9.9 is set, but could not be installed");
    set(env!("CARGO_PKG_VERSION"));
    assert!(!host.run(&["agent", "status"]).ok().contains("is set"));
}
