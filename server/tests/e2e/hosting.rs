//! Modules that the server keeps: publishing them, using them, and trying to misuse them.

use std::collections::BTreeMap;
use std::os::unix::fs::{MetadataExt, symlink};

use caravel_protocol::module::{HostedModule, Stored};
use caravel_protocol::package::pack;
use sha2::{Digest, Sha256};

use super::*;

const LOGIN: &str = r#"--- A sign for the login screen.
---
--- ```lua
--- caravel.web.Login{ path = "/etc/issue" }
--- ```
export type Params = {
  --- Where it goes.
  path: string,
}

return function(params: Params)
  caravel.core.File{ path = params.path, content = "ahoy VERSION\n" }
end
"#;

pub fn sha256(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// Make a token on the server, and give it to a computer.
pub fn token(server: &Server, on: &Host, name: &str, may: &[&str]) -> String {
    account(server);
    let made = server
        .command(&[&["tokens", "add", name, "--user", "blackbeard"], may].concat())
        .output()
        .unwrap();
    assert!(made.status.success(), "{made:?}");
    let text = String::from_utf8(made.stdout).unwrap();
    // Hidden, as whatever is beside a module could be a part of it.
    let file = on.path(&format!(".{name}"));
    fs::write(&file, &text).unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    text.trim().rsplit('-').next().unwrap().into()
}

/// A computer with the source of the module `web`, whose pages are built.
fn author(version: &str) -> Host {
    let author = Host::new();
    write_module(&author, version);
    author
}

fn write_module(author: &Host, version: &str) {
    fs::write(author.path("Caravel.toml"), "[module]\nname = \"web\"\n").unwrap();
    let login = LOGIN.replace("VERSION", version);
    fs::write(author.path("Login.cvl"), login).unwrap();
    author.run(&["module", "build"]).ok();
    // What is no part of the module, and must not be in its package.
    for name in ["config.toml", "state", "x.cvl"] {
        let _ = fs::remove_file(author.path(name));
        let _ = fs::remove_dir_all(author.path(name));
    }
}

impl Server {
    fn folder(&self) -> PathBuf {
        self.path("data/modules")
    }

    /// The files in the folder, without its mark.
    fn files(&self) -> Vec<String> {
        let names = fs::read_dir(self.folder()).unwrap();
        let names = names.map(|e| e.unwrap().file_name().into_string().unwrap());
        names.filter(|name| name != ".caravel-modules").collect()
    }

    fn versions(&self) -> usize {
        let list = self.run(&["modules", "--output", "json"]).ok();
        let list: Value = serde_json::from_str(&list).unwrap();
        list["versions"].as_array().unwrap().len()
    }

    fn set(&self, more: &str) {
        let file = self.path("server.toml");
        let text = fs::read_to_string(&file).unwrap();
        fs::write(file, text + more).unwrap();
    }
}

impl Host {
    fn publish(&self, server: &Server, tag: &str, token: &str) -> Ran {
        let (port, token) = (server.port.to_string(), self.path(token));
        let token = token.to_str().unwrap();
        self.run(&[
            "module",
            "publish",
            "--server",
            "localhost",
            "--port",
            &port,
            "--tag",
            tag,
            "--token-file",
            token,
        ])
    }

    /// Make this the project that uses `web`.
    fn uses(&self) {
        fs::write(self.path("Caravel.toml"), "").unwrap();
        let out = self.path("issue");
        let code = format!("caravel.web.Login{{ path = {out:?} }}\n");
        fs::write(self.path("init.cvl"), code).unwrap();
    }

    fn add(&self, server: &Server, tag: &str, more: &[&str]) -> Ran {
        let port = server.port.to_string();
        let at = ["--server", "localhost", "--port", &port];
        let args = [&["module", "add", "web"], &at[..], &["--tag", tag]].concat();
        self.run(&[&args, more].concat())
    }

    fn cached(&self) -> PathBuf {
        self.path(".cache/caravel")
    }
}

/// Ask with a token and a body, without `caravel`.
pub fn ask(server: &Server, secret: &str, path: &str, body: &[u8]) -> (u16, String) {
    let client = Client::new(server, None);
    let request = (client.0)
        .post(format!("https://localhost:{}/v1/{path}", client.1))
        .header("authorization", format!("Bearer {secret}"));
    let mut answer = request.send(body).unwrap();
    let status = answer.status().as_u16();
    (
        status,
        answer.body_mut().read_to_string().unwrap_or_default(),
    )
}

pub fn version(tag: &str, code: &[u8]) -> HostedModule {
    HostedModule {
        name: "web".into(),
        tag: tag.into(),
        code: Stored {
            sha256: sha256(code),
            size: code.len() as u64,
        },
        artifacts: BTreeMap::new(),
    }
}

/// The body of an upload.
pub fn upload(head: &Value, files: &[&[u8]]) -> Vec<u8> {
    let head = head.to_string();
    let length = u32::try_from(head.len()).unwrap().to_be_bytes();
    [&length, head.as_bytes(), &files.concat()].concat()
}

#[test]
fn a_module_can_name_the_server_itself() {
    let (server, author) = (Server::new(), author("one"));
    token(&server, &author, "ci", &["--publish", "web"]);
    let publish = |config: &str| {
        fs::write(author.path("Caravel.toml"), config).unwrap();
        let token = author.path(".ci");
        let token = token.to_str().unwrap();
        author.run(&[
            "module",
            "publish",
            "--tag",
            "v1.0.0",
            "--token-file",
            token,
        ])
    };
    publish("[module]\nname = \"web\"\n")
        .fails_with("name a caravel-server with --server, or with [server] in Caravel.toml");
    let named = |port| {
        format!("[module]\nname = \"web\"\n\n[server]\nhost = \"localhost\"\nport = {port}\n")
    };
    publish(&named(server.port)).says("published web v1.0.0");
    // The option counts more.
    fs::write(author.path("Caravel.toml"), named(1)).unwrap();
    author
        .publish(&server, "v1.0.1", ".ci")
        .says("published web v1.0.1");
}

/// The server gets the version first, and then the repository gets the tag.
#[test]
fn one_command_publishes_on_the_server_and_in_git() {
    let (server, author) = (Server::new(), author("one"));
    token(&server, &author, "ci", &["--publish", "web"]);
    let run = |dir: &Path, args: &[&str]| {
        let identity = ["-c", "user.name=a", "-c", "user.email=a@example.org"];
        let mut git = Command::new("git");
        let done = git.arg("-C").arg(dir).args(identity).args(args).output();
        let done = done.unwrap();
        assert!(done.status.success(), "{args:?}: {done:?}");
        String::from_utf8(done.stdout).unwrap()
    };
    let remote = tempfile::TempDir::new().unwrap();
    let here = author.dir.path();
    run(remote.path(), &["init", "--quiet", "--bare"]);
    run(here, &["init", "--quiet", "-b", "main"]);
    run(here, &["add", "Caravel.toml", "Login.cvl", "docs"]);
    run(here, &["commit", "--quiet", "-m", "one"]);

    // Without a remote, the tag stays here.
    author
        .publish(&server, "v1.0.0", ".ci")
        .says("made the tag v1.0.0 in git");
    let commit = run(here, &["rev-parse", "HEAD"]);
    assert_eq!(run(here, &["rev-parse", "v1.0.0"]), commit);

    let address = remote.path().to_str().unwrap();
    run(here, &["remote", "add", "origin", address]);
    author
        .publish(&server, "v1.1.0", ".ci")
        .fails_with("not on a branch of origin yet");
    assert_eq!(server.versions(), 1, "it is checked before");
    run(here, &["push", "--quiet", "origin", "main"]);

    // A server that refuses it leaves no tag.
    token(&server, &author, "other", &["--publish", "db"]);
    author
        .publish(&server, "v1.1.0", ".other")
        .fails_with("may not publish the module web");
    assert_eq!(run(here, &["tag"]), "v1.0.0\n");
    assert_eq!(run(remote.path(), &["tag"]), "");

    // A push that fails when the server has it, and the same command again.
    let hook = remote.path().join("hooks/pre-receive");
    fs::create_dir_all(hook.parent().unwrap()).unwrap();
    fs::write(&hook, "#!/bin/sh\nexit 1\n").unwrap();
    fs::set_permissions(&hook, fs::Permissions::from_mode(0o755)).unwrap();
    author
        .publish(&server, "v1.1.0", ".ci")
        .fails_with("but origin did not get the tag, which the same command tries again");
    assert_eq!(
        (server.versions(), run(remote.path(), &["tag"])),
        (2, String::new())
    );
    fs::remove_file(&hook).unwrap();
    let said = author.publish(&server, "v1.1.0", ".ci").ok();
    assert!(
        said.contains("unchanged: web v1.1.0 on localhost")
            && said.contains("pushed the tag v1.1.0 to origin"),
        "{said}"
    );
    assert_eq!(run(remote.path(), &["rev-parse", "v1.1.0"]), commit);
    let said = author.publish(&server, "v1.1.0", ".ci").ok();
    assert!(
        said.contains("unchanged: the tag v1.1.0 on origin"),
        "{said}"
    );
}

#[test]
fn a_module_goes_from_its_author_to_the_hosts() {
    let mut server = Server::new();
    let author = author("one");
    token(&server, &author, "ci", &["--publish", "web"]);
    let said = author.publish(&server, "v1.0.0", ".ci").ok();
    assert!(said.contains("published web v1.0.0 on localhost"), "{said}");
    let hash = said.lines().find(|l| l.ends_with("  code")).unwrap().trim();
    // Again is no error, so that a job of CI can be run again.
    let again = author.publish(&server, "v1.0.0", ".ci").ok();
    assert!(again.contains("unchanged: web v1.0.0") && again.contains(hash));
    let shown = server.run(&["modules", "show", "web"]).ok();
    assert!(
        shown.contains(hash)
            && shown.contains("by blackbeard")
            && shown.contains("never downloaded"),
        "{shown}"
    );

    // A tag in git must be on what is published.
    let git = |args: &[&str]| {
        let more = ["-c", "user.name=a", "-c", "user.email=a@example.org"];
        let done = Command::new("git")
            .arg("-C")
            .arg(author.dir.path())
            .args(more)
            .args(args)
            .output();
        assert!(done.unwrap().status.success(), "{args:?}");
    };
    git(&["init", "--quiet"]);
    git(&["add", "Caravel.toml", "Login.cvl", "docs"]);
    git(&["commit", "--quiet", "-m", "one"]);
    git(&["tag", "v1.0.0"]);
    author.publish(&server, "v1.0.0", ".ci").ok();
    git(&["commit", "--quiet", "--allow-empty", "-m", "two"]);
    author
        .publish(&server, "v1.0.0", ".ci")
        .fails_with("the tag v1.0.0 is on another commit");

    // A token beside the code never becomes a part of it, whether or not git knows it.
    git(&["tag", "--delete", "v1.0.0"]);
    fs::copy(author.path(".ci"), author.path("token")).unwrap();
    author
        .publish(&server, "v1.0.1", ".ci")
        .fails_with("not committed: token; commit what belongs");
    git(&["add", "token"]);
    git(&["commit", "--quiet", "-m", "three"]);
    author
        .publish(&server, "v1.0.1", ".ci")
        .fails_with("must not be in a module");
    fs::remove_dir_all(author.path(".git")).unwrap();
    author
        .publish(&server, "v1.0.1", ".ci")
        .fails_with("must not be in a module");
    // Also in the middle of a file, and the key for secrets.
    let key = format!("AGE-SECRET-KEY-1{}", "Q".repeat(58));
    fs::write(
        author.path("token"),
        format!("# made today\nkey = \"{key}\"\n"),
    )
    .unwrap();
    author
        .publish(&server, "v1.0.1", ".ci")
        .fails_with("holds a private key for secrets");

    // Someone uses it in a project.
    let laptop = Host::new();
    laptop.uses();
    laptop
        .add(&server, "v1.0.0", &[])
        .fails_with("has not joined");
    token(&server, &laptop, "blackbeard", &["--facts"]);
    let file = laptop.path(".blackbeard");
    let with = ["--token-file", file.to_str().unwrap()];
    let said = laptop.add(&server, "v1.0.0", &with).ok();
    assert!(
        said.contains(hash) && said.contains("caravel.web.Login"),
        "{said}"
    );
    let config = fs::read_to_string(laptop.path("Caravel.toml")).unwrap();
    let line = format!(
        "web = {{ server = \"localhost\", tag = \"v1.0.0\", port = {} }}",
        server.port
    );
    assert!(config.contains(&line), "{config}");
    laptop.run(&["lint"]).ok();
    laptop.add(&server, "v1.0.0", &with).fails_with("already");

    // A host has its certificate, and nothing else. It only gets what it needs, once.
    let host = Host::new();
    host.enroll(&server, "web1").ok();
    for name in ["Caravel.toml", "Caravel.lock"] {
        fs::copy(laptop.path(name), host.path(name)).unwrap();
    }
    let out = host.path("issue");
    fs::write(
        host.path("init.cvl"),
        format!("caravel.web.Login{{ path = {out:?} }}\n"),
    )
    .unwrap();
    host.run(&["apply", "."]).ok();
    assert_eq!(fs::read_to_string(&out).unwrap(), "ahoy one\n");
    let mode = fs::metadata(host.cached().join("packages")).unwrap().mode();
    assert_eq!(mode & 0o777, 0o700);
    let shown = server.run(&["modules", "show", "web"]).ok();
    assert!(shown.contains("last downloaded"), "{shown}");
    assert!(server.log().contains("web1 downloads web v1.0.0, code"));

    // What it has keeps working without the server, and what it does not have says why.
    server.stop();
    host.run(&["apply", "."]).ok();
    fs::remove_dir_all(host.cached()).unwrap();
    let ran = host.run(&["apply", "."]);
    ran.fails_with("asking localhost");
    server.start();
    host.run(&["apply", "."]).ok();

    // Another server than the one it joined.
    let other = Server::new();
    let elsewhere = |name: &str| {
        let text = fs::read_to_string(host.path(name)).unwrap();
        let text = text.replace(
            &format!("port = {}", server.port),
            &format!("port = {}", other.port),
        );
        fs::write(host.path(name), text).unwrap();
    };
    elsewhere("Caravel.toml");
    elsewhere("Caravel.lock");
    fs::remove_dir_all(host.cached()).unwrap();
    host.run(&["apply", "."])
        .fails_with("another server than the one this host knows");
}

#[test]
fn the_lock_file_decides_and_versions_stay() {
    let server = Server::new();
    let author = author("one");
    token(&server, &author, "ci", &["--publish", "web"]);
    author.publish(&server, "v1.0.0", ".ci").ok();
    let laptop = Host::new();
    laptop.uses();
    fs::copy(author.path(".ci"), laptop.path(".ci")).unwrap();
    laptop.add(&server, "v1.0.0", &["--token-file", ".ci"]).ok();

    // The same tag with other code is refused, and with a new one it is an update.
    write_module(&author, "two");
    author
        .publish(&server, "v1.0.0", ".ci")
        .fails_with("a version is never replaced");
    author.publish(&server, "v1.1.0", ".ci").ok();
    let config = fs::read_to_string(laptop.path("Caravel.toml")).unwrap();
    fs::write(
        laptop.path("Caravel.toml"),
        config.replace("v1.0.0", "v1.1.0"),
    )
    .unwrap();
    laptop
        .run(&["lint"])
        .fails_with("run `caravel module update web`");
    let said = laptop
        .run(&["module", "update", "--token-file", ".ci"])
        .ok();
    assert!(said.contains("updated: web v1.0.0"), "{said}");
    laptop.run(&["apply", "."]).ok();

    // A server that has something else under a hash is found out, before anything is unpacked.
    let lock = fs::read_to_string(laptop.path("Caravel.lock")).unwrap();
    let hash = lock
        .lines()
        .find_map(|l| l.strip_prefix("sha256 = "))
        .unwrap();
    let file = server.folder().join(hash.trim_matches('"'));
    let mut code = fs::read(&file).unwrap();
    let last = code.len() - 1;
    code[last] ^= 1;
    fs::write(&file, &code).unwrap();
    server
        .run(&["modules", "verify"])
        .fails_with("web v1.1.0, code: it is damaged");
    fs::remove_dir_all(laptop.cached()).unwrap();
    laptop
        .run(&["lint", "--token-file", ".ci"])
        .fails_with("is not what Caravel.lock says");
    assert_eq!(
        fs::read_dir(laptop.cached().join("packages"))
            .unwrap()
            .count(),
        0
    );

    // One that gives other hashes for a tag that is known already is found out too.
    let wrong = lock.replace(hash, &format!("\"{}\"", "a".repeat(64)));
    fs::write(laptop.path("Caravel.lock"), wrong).unwrap();
    code[last] ^= 1;
    fs::write(&file, &code).unwrap();
    laptop
        .run(&["module", "update", "--token-file", ".ci"])
        .fails_with("than when it was added");
    fs::write(laptop.path("Caravel.lock"), &lock).unwrap();

    // Which versions there are, without one that was removed.
    let outdated = || {
        laptop
            .run(&["module", "outdated", "--token-file", ".ci"])
            .ok()
    };
    let config = fs::read_to_string(laptop.path("Caravel.toml")).unwrap();
    fs::write(
        laptop.path("Caravel.toml"),
        config.replace("v1.1.0", "v1.0.0"),
    )
    .unwrap();
    assert!(
        outdated().contains("web: v1.0.0 -> v1.1.0"),
        "{}",
        outdated()
    );

    // Removing a version.
    server
        .run(&["modules", "remove", "web", "v1.1.0"])
        .fails_with("--yes");
    server
        .run(&["modules", "remove", "web", "v1.1.0", "--yes"])
        .ok();
    assert_eq!((server.versions(), server.files().len()), (1, 1));
    assert!(
        outdated().contains("web: v1.0.0, nothing newer"),
        "{}",
        outdated()
    );
    fs::write(laptop.path("Caravel.toml"), &config).unwrap();
    // What is here already keeps working.
    laptop.run(&["lint"]).ok();
    fs::remove_dir_all(laptop.cached()).unwrap();
    laptop
        .run(&["lint", "--token-file", ".ci"])
        .fails_with("web v1.1.0 was removed from the server on");
    write_module(&author, "three");
    author
        .publish(&server, "v1.1.0", ".ci")
        .fails_with("was removed from the server");
    // The very same one may come back.
    write_module(&author, "two");
    author.publish(&server, "v1.1.0", ".ci").ok();
    laptop.run(&["lint", "--token-file", ".ci"]).ok();
    let log = server.run(&["audit"]).ok();
    for entry in [
        "publish module web v1.0.0",
        "remove module web v1.1.0",
        "ci",
    ] {
        assert!(log.contains(entry), "{log}");
    }
}

#[test]
fn nobody_goes_past_their_rights() {
    let (server, host, laptop) = (Server::new(), Host::new(), Host::new());
    host.enroll(&server, "web1").ok();
    let code = pack(vec![("Login.cvl".into(), b"x".to_vec())]).unwrap();
    let new = version("v1.0.0", &code);
    let head = serde_json::to_value(&new).unwrap();
    let body = upload(&head, &[&code]);
    let offer = head.to_string();
    let find = json!({"name": "web", "tag": "v1.0.0"}).to_string();
    let get = json!({"name": "web", "tag": "v1.0.0", "sha256": new.code.sha256}).to_string();

    let versions = json!({"name": "web"}).to_string();

    let facts = token(&server, &laptop, "facts", &["--facts"]);
    let other = token(&server, &laptop, "other", &["--publish", "apache,web_*"]);
    let publisher = token(&server, &laptop, "publisher", &["--publish", "we*"]);
    for secret in [&facts, &other] {
        for (path, body) in [("offer", offer.as_bytes()), ("publish", &body)] {
            let (status, text) = ask(&server, secret, &format!("modules/{path}"), body);
            assert!(
                status == 403 && text.contains("may not publish the module web"),
                "{text}"
            );
        }
    }
    let wrong = "0".repeat(64);
    assert_eq!(
        ask(&server, &wrong, "modules/offer", offer.as_bytes()).0,
        401
    );
    // A host never publishes, whatever it sends along.
    let of_host = Client::of(&server, &host);
    for path in ["modules/offer", "modules/publish"] {
        let request = (of_host.0).post(format!("https://localhost:{}/v1/{path}", server.port));
        let request = request.header("authorization", format!("Bearer {publisher}"));
        assert_eq!(
            request.send(offer.as_bytes()).unwrap().status().as_u16(),
            403
        );
    }
    assert_eq!((server.versions(), server.files().len()), (0, 0));

    assert_eq!(
        ask(&server, &publisher, "modules/publish", &body),
        (200, "true".into())
    );
    // Whoever may publish may not read facts by that.
    assert_eq!(ask(&server, &publisher, "facts", b"{\"hosts\":[]}").0, 403);
    // Every token that works may read modules, whatever else it is for. A stranger may not.
    let stranger = Client::new(&server, None);
    for (path, body) in [("find", &find), ("get", &get), ("versions", &versions)] {
        let path = format!("modules/{path}");
        for secret in [&facts, &other, &publisher] {
            assert_eq!(
                ask(&server, secret, &path, body.as_bytes()).0,
                200,
                "{path}"
            );
        }
        assert_eq!(
            ask(&server, &wrong, &path, body.as_bytes()).0,
            401,
            "{path}"
        );
        assert_eq!(stranger.status(&path, body.as_bytes()), 401, "{path}");
    }
    for path in ["offer", "publish"] {
        assert_eq!(stranger.status(&format!("modules/{path}"), &body), 401);
    }
    assert_eq!(of_host.status("modules/get", get.as_bytes()), 200);
    let tags = |name: &str| ask(&server, &facts, "modules/versions", name.as_bytes());
    assert_eq!(tags(&versions), (200, "{\"tags\":[\"v1.0.0\"]}".into()));
    assert_eq!(tags("{\"name\":\"none\"}"), (200, "{\"tags\":[]}".into()));
    assert_eq!(tags("{\"name\":\"../web\"}").0, 400);
    // Once it is removed, a host is out here too.
    server.run(&["hosts", "remove", "web1", "--yes"]).ok();
    assert_eq!(of_host.status("modules/get", get.as_bytes()), 403);
}

#[test]
fn rubbish_does_not_get_into_the_folder() {
    let mut server = Server::stopped(free_port());
    server.set("[modules]\nfile_size = \"1MB\"\nsize = \"2MB\"\n");
    server.start();
    let laptop = Host::new();
    let secret = token(&server, &laptop, "ci", &["--publish", "*"]);
    let code = b"code".to_vec();
    let good = serde_json::to_value(version("v1.0.0", &code)).unwrap();
    let publish = |head: &Value, files: &[&[u8]]| {
        ask(&server, &secret, "modules/publish", &upload(head, files))
    };
    let refused = |change: &dyn Fn(&mut Value), text: &str| {
        let mut head = good.clone();
        change(&mut head);
        let (status, said) = publish(&head, &[&code]);
        assert!(status == 400 && said.contains(text), "{status} {said}");
    };
    for name in [
        "../../etc",
        "a/b",
        "Web",
        "core",
        "extras",
        "",
        ".web",
        "web\u{0}",
        "web ",
    ] {
        refused(&|head| head["name"] = name.into(), "");
    }
    for tag in ["../v1", "v1/../..", "", ".v1", "v1 ", "v1\n", "-v1"] {
        refused(&|head| head["tag"] = tag.into(), "the tag of a module");
    }
    for hash in ["../../server.db", "", &"A".repeat(64)] {
        refused(&|head| head["code"]["sha256"] = hash.into(), "SHA-256");
    }
    let binary = json!({"sha256": "a".repeat(64), "size": 4});
    for system in ["../x", "linux", "a-b/c"] {
        refused(
            &|head| head["artifacts"][system] = binary.clone(),
            "kind of system",
        );
    }
    refused(&|head| head["more"] = 1.into(), "not a valid request");
    // Not what was announced.
    refused(
        &|head| head["code"]["sha256"] = "a".repeat(64).into(),
        "another SHA-256",
    );
    refused(&|head| head["code"]["size"] = 5.into(), "ended early");
    refused(&|head| head["code"]["size"] = 3.into(), "another SHA-256");
    let (status, said) = publish(&good, &[&code, b"more"]);
    assert!(
        status == 400 && said.contains("more than was announced"),
        "{said}"
    );
    // Too large, by what it says and whatever follows.
    refused(
        &|head| head["code"]["size"] = (11 * 1024 * 1024).into(),
        "the limit is",
    );
    let large = json!({"sha256": "a".repeat(64), "size": 1_000_001});
    refused(
        &|head| head["artifacts"]["linux-x86_64"] = large.clone(),
        "the limit is 1 MB",
    );
    // Too much together.
    let mut head = good.clone();
    let megabyte = vec![0; 1_000_000];
    for (n, system) in ["linux-a", "linux-b"].iter().enumerate() {
        head["artifacts"][*system] = json!({"sha256": format!("{n:064x}"), "size": megabyte.len()});
    }
    let (status, said) = publish(&head, &[&code]);
    assert!(
        status == 507 && said.contains("no space left"),
        "{status} {said}"
    );
    for body in [&b""[..], b"\0", &[0xff; 200], b"\0\0\0\x02{}"] {
        assert_eq!(
            ask(&server, &secret, "modules/publish", body).0,
            400,
            "{body:?}"
        );
    }
    assert_eq!((server.versions(), server.files().len()), (0, 0));

    // It still works, and only gives out what belongs to a version.
    assert_eq!(publish(&good, &[&code]).0, 200);
    let get = |tag: &str, sha256: &str| {
        let asked = json!({"name": "web", "tag": tag, "sha256": sha256}).to_string();
        ask(&server, &secret, "modules/get", asked.as_bytes()).0
    };
    assert_eq!(get("v1.0.0", &sha256(&code)), 200);
    assert_eq!(get("v1.0.0", &"a".repeat(64)), 404);
    assert_eq!(get("v2.0.0", &sha256(&code)), 404);
    assert_eq!(get("v1.0.0", "../psk"), 400);
    // Neither a link in the folder is followed.
    let file = server.folder().join(sha256(&code));
    fs::remove_file(&file).unwrap();
    symlink(server.psk(), &file).unwrap();
    assert_eq!(get("v1.0.0", &sha256(&code)), 500);
}

#[test]
fn a_slow_upload_keeps_nobody_out() {
    let (server, host, laptop) = (Server::new(), Host::new(), Host::new());
    let slow = token(&server, &laptop, "slow", &["--publish", "web"]);
    let quick = token(&server, &laptop, "quick", &["--publish", "web"]);
    let code = vec![7; 500_000];
    let whole = upload(
        &serde_json::to_value(version("v1.0.0", &code)).unwrap(),
        &[&code],
    );
    // One that announces everything, sends some of it, and stops.
    let (sender, stop) = std::io::pipe().unwrap();
    let mut stop = stop;
    stop.write_all(&whole[..40_000]).unwrap();
    let port = server.port;
    let agent = Client::new(&server, None).0;
    let upload_of_slow = std::thread::spawn(move || {
        let answer = agent
            .post(format!("https://localhost:{port}/v1/modules/publish"))
            .header("authorization", format!("Bearer {slow}"))
            .send(ureq::SendBody::from_owned_reader(sender));
        answer.map(|a| a.status().as_u16())
    });
    wait_for("file that is being written", || server.files().len() == 1);
    // Meanwhile, hosts join, and another token publishes.
    host.enroll(&server, "web1").ok();
    assert_eq!(ask(&server, &quick, "modules/publish", &whole).0, 200);
    drop(stop);
    assert!(!matches!(upload_of_slow.join().unwrap(), Ok(200)));
    wait_for("cleaning up", || server.files().len() == 1);
    assert_eq!(server.files(), [sha256(&code)]);
}

#[test]
fn a_folder_that_is_not_there_stops_only_modules() {
    let mut server = Server::stopped(free_port());
    let mount = server.path("mount");
    server.set(&format!("[modules]\nfolder = {mount:?}\n"));
    server.run(&["modules", "init"]).fails_with("looking at");
    fs::create_dir(&mount).unwrap();
    // Set up, but not yet with this folder.
    server.run(&["modules"]).ok();
    server.run(&["modules", "init"]).ok();
    server.run(&["modules", "init"]).ok();
    server.start();
    let author = author("one");
    token(&server, &author, "ci", &["--publish", "web"]);
    author.publish(&server, "v1.0.0", ".ci").ok();

    // What is beneath a mount is an empty folder.
    let away = server.path("away");
    fs::rename(&mount, &away).unwrap();
    fs::create_dir(&mount).unwrap();
    write_module(&author, "two");
    author
        .publish(&server, "v1.1.0", ".ci")
        .fails_with("cannot use its folder with the modules now");
    let laptop = Host::new();
    laptop.uses();
    fs::copy(author.path(".ci"), laptop.path(".ci")).unwrap();
    laptop
        .add(&server, "v1.0.0", &["--token-file", ".ci"])
        .fails_with("cannot use its folder with the modules now");
    assert!(
        server.log().contains("if it is a mount, it is not there"),
        "{}",
        server.log()
    );
    let said = server.run(&["modules"]).ok();
    assert!(
        said.contains("v1.0.0") && said.contains("it is not there"),
        "{said}"
    );
    server
        .run(&["modules", "remove", "web", "v1.0.0", "--yes"])
        .fails_with("it is not there");
    // The modules are elsewhere, so this folder does not become theirs by mistake.
    server
        .run(&["modules", "init"])
        .fails_with("is not the folder they are in");
    assert_eq!(
        fs::read_dir(&mount).unwrap().count(),
        0,
        "nothing beneath it"
    );
    // Hosts join and report as always, also after a restart.
    server.stop();
    server.start();
    let host = Host::new();
    host.enroll(&server, "web1").ok();
    assert_eq!(
        Client::of(&server, &host).status("reports", &pack_report()),
        204
    );

    fs::remove_dir(&mount).unwrap();
    fs::rename(&away, &mount).unwrap();
    laptop.add(&server, "v1.0.0", &["--token-file", ".ci"]).ok();
    // The folder of another server.
    let other = Server::stopped(free_port());
    other.set(&format!("[modules]\nfolder = {mount:?}\n"));
    other
        .run(&["modules", "init"])
        .fails_with("belongs to another caravel-server");
    fs::set_permissions(&mount, fs::Permissions::from_mode(0o777)).unwrap();
    server
        .run(&["modules", "init"])
        .fails_with("not every user can write to");
}

fn pack_report() -> Vec<u8> {
    super::pack(&report("6e0c1f0e-0000-4000-8000-000000000009"))
}

#[test]
fn an_admin_adds_and_follows_modules_on_the_server() {
    let server = Server::new();
    let author = author("one");
    let folder = author.dir.path().to_str().unwrap();
    let said = server
        .run(&["modules", "add", folder, "--tag", "v1.0.0"])
        .ok();
    assert!(said.contains("added web v1.0.0"), "{said}");
    server
        .run(&["modules", "add", "/nowhere", "--tag", "v1.0.0"])
        .fails_with("the user of the server");
    server
        .run(&["modules", "follow", "web", "ssh://git@github.com/a/b"])
        .fails_with("https://");
    server
        .run(&["modules", "follow", "../web", "https://example.org/a"])
        .fails_with("small letters");
    server
        .run(&["modules", "follow", "web", "https://localhost:1/<b>web"])
        .fails_with("https://");
    let address = "https://localhost:1/web";
    server.run(&["modules", "follow", "web", address]).ok();
    // It cannot be reached, which is an error for whoever runs it, and shown to others.
    server
        .run(&["modules", "sync"])
        .fails_with("not all modules could be brought up to date");
    let list = server.run(&["modules"]).ok();
    assert!(
        list.contains(address) && list.contains("web could not be brought up to date"),
        "{list}"
    );
    server
        .run(&["modules", "sync", "other"])
        .fails_with("other is not followed");

    let mut viewer = signed_in(&server, "eve", "viewer");
    let page = viewer.get("/modules");
    assert_eq!(page.status, 200);
    for text in ["v1.0.0", address, "Not up to date", "bytes used"] {
        assert!(page.text.contains(text), "no {text}: {}", page.text);
    }
    assert!(
        !page
            .text
            .contains("<form method=\"post\" action=\"/modules")
    );
    server.run(&["modules", "unfollow", "web"]).ok();
    let log = server.run(&["audit"]).ok();
    assert!(
        log.contains("follow module web") && log.contains("unfollow module web"),
        "{log}"
    );
}
