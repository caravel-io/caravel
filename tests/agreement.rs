//! What is written in two places says the same in both.

use std::fs;
use std::path::Path;

use caravel::docs;
use caravel::engine::{self, Options, Purpose};
use caravel::schema;
use caravel::secrets::names::refuse_private;
use caravel_protocol::commands::check_text;
use caravel_protocol::package::files_of;

fn root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn read(path: impl AsRef<Path>) -> String {
    fs::read_to_string(root().join(path)).unwrap()
}

/// Why this code is refused before anything is looked at.
fn refusal(code: &str) -> Option<String> {
    let dir = tempfile::tempdir().unwrap();
    let manifest = dir.path().join("example.cvl");
    fs::write(&manifest, code).unwrap();
    let options = Options {
        purpose: Purpose::Example,
        ..Options::default()
    };
    caravel::output::silence();
    engine::apply(&manifest, options).unwrap().error
}

/// Something that this parameter could be, for a declaration that is only parsed.
fn sample(resource: &str, field: &schema::Field) -> String {
    let choices = schema::choices(&field.schema);
    let kind = docs::type_name(&field.schema);
    match field.name.as_str() {
        "mode" => r#""0644""#.into(),
        "source" | "url" | "metalink" | "mirrorlist" => r#""https://example.org/a""#.into(),
        "sha256" => format!("{:?}", "a".repeat(64)),
        "key_fingerprint" => format!("{:?}", "A".repeat(40)),
        "expires" => r#""2030-01-01""#.into(),
        "schedule" if resource == "Cron" => r#""0 3 * * *""#.into(),
        "home" | "path" | "shell" | "ssh_key" | "target" => r#""/b""#.into(),
        "max_size" => r#""1GB""#.into(),
        "password" => r#""$6$salt$hash""#.into(),
        "validate" => r#""test %s""#.into(),
        _ if !choices.is_empty() => format!("{:?}", choices[0]),
        _ if kind.contains("list") => r#"{ "b" }"#.into(),
        _ if kind.contains("boolean") => "true".into(),
        _ if kind.contains("number") || kind.contains("integer") => "1".into(),
        _ if kind.contains("table") => r#"{ b = "c" }"#.into(),
        _ => r#""b""#.into(),
    }
}

/// People believe that a parameter does something, so one that would be ignored is refused.
#[test]
fn what_means_nothing_with_absent_is_refused() {
    let key = "ssh-ed25519 AAAAC3NzaC1lZDI1NTE5AAAAIGPKSVqCgHRP1xmyfoCCVIk1gCkdbYYWGUyBO9QmbUbI";
    // For each resource: what says which one is meant, and the other parameters that count with `absent`. `source` of
    // `Package` does nothing there, so that only `ensure` has to be changed, and its page says so. So does `refresh`.
    let key = format!(r#"user = "root", key = "{key}""#);
    let known = [
        ("File", r#"path = "/a""#, "force"),
        ("FileLine", r#"path = "/a", line = "b""#, "validate"),
        ("Package", r#"name = "a""#, "refresh source"),
        ("PackageRepo", r#"name = "a""#, ""),
        ("Archive", r#"path = "/a""#, ""),
        ("GitRepo", r#"path = "/a""#, "force"),
        ("Timer", r#"name = "a""#, ""),
        ("Cron", r#"name = "a""#, ""),
        ("Mount", r#"path = "/a""#, ""),
        ("Sysctl", r#"name = "vm.swappiness""#, ""),
        ("SelinuxLabel", r#"path = "/a""#, ""),
        ("SelinuxPort", "port = 81", "protocol"),
        ("Group", r#"name = "a""#, ""),
        ("User", r#"name = "a""#, "remove_home"),
        ("AuthorizedKey", &key, "path"),
    ];
    let mut wrong = vec![];
    let mut seen = 0;
    for kind in docs::resources() {
        let resource = &kind.name;
        let fields = schema::fields(&kind.params);
        let ensure = fields.iter().find(|f| f.name == "ensure");
        if !ensure.is_some_and(|f| schema::choices(&f.schema).contains(&"absent".into())) {
            continue;
        }
        seen += 1;
        let line = known.iter().find(|(name, ..)| name == resource);
        let (_, which, counts) = line.unwrap_or_else(|| panic!("add {resource} to the list"));
        let absent = |more: &str| {
            refusal(&format!(
                "caravel.core.{resource}{{ {which}, ensure = \"absent\"{more} }}"
            ))
        };
        assert_eq!(absent(""), None, "{resource}");
        let given = |f: &&schema::Field| which.contains(&format!("{} = ", f.name));
        for field in (fields.iter()).filter(|f| !f.meta() && f.name != "ensure" && !given(f)) {
            let name = &field.name;
            let refused = absent(&format!(", {name} = {}", sample(resource, field)));
            if refused.is_none() != counts.split(' ').any(|c| c == name) {
                wrong.push(format!("{resource}, {name}: {refused:?}"));
            }
        }
    }
    assert_eq!(seen, known.len(), "a resource on the list is gone");
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// The first cells of the table below this line, without the backticks and the link.
fn column(text: &str, header: &str) -> Vec<String> {
    let (_, table) = text.split_once(header).expect(header);
    let rows = table.lines().skip(2).take_while(|l| l.starts_with('|'));
    rows.map(|row| {
        let cell = row.split('|').nth(1).unwrap().trim();
        let name = cell.trim_start_matches(['[', '`']);
        name.split(['`', ']']).next().unwrap().to_string()
    })
    .collect()
}

#[test]
fn every_resource_is_in_the_guide_and_the_skill() {
    let sorted = |mut names: Vec<String>| {
        names.sort();
        names
    };
    let core = sorted(docs::resources().into_iter().map(|k| k.name).collect());
    let guide = read("docs/src/guide/resources.md");
    assert_eq!(sorted(column(&guide, "| Resource | Manages |")), core);

    let pages = fs::read_dir(root().join("docs/src/reference/extras")).unwrap();
    let title = |page: fs::DirEntry| {
        let text = fs::read_to_string(page.path()).unwrap();
        let title = text.lines().find_map(|l| l.strip_prefix("# ")).unwrap();
        title
            .rsplit('.')
            .next()
            .unwrap()
            .trim_matches('`')
            .to_string()
    };
    let extras = sorted(pages.map(|page| title(page.unwrap())).collect());
    assert!(extras.len() >= 8, "{extras:?}");
    let guide = read("docs/src/guide/extras.md");
    assert_eq!(
        sorted(column(&guide, "| Resource | What it does |")),
        extras
    );

    let skill = read("skills/caravel/SKILL.md");
    for name in core.iter().chain(&extras) {
        assert!(skill.contains(name), "the skill does not mention {name}");
    }
}

/// A script that is not in the list never runs, and nobody notices.
#[test]
fn every_system_test_runs() {
    let run = read("tests/distro/run.sh");
    let (_, list) = run.split_once("\nfor test in ").unwrap();
    let list = list.split("; do").next().unwrap().replace("\\\n", " ");
    let list: Vec<&str> = list.split_whitespace().collect();
    // What the others use, and those that somebody starts by themselves; see docs/dev/ARCHITECTURE.md.
    let apart = ["lib", "run", "publish", "signed-releases", "fake-share"];
    let mut found = 0;
    for entry in fs::read_dir(root().join("tests/distro")).unwrap() {
        let name = entry.unwrap().file_name().into_string().unwrap();
        let Some(name) = name.strip_suffix(".sh") else {
            continue;
        };
        found += 1;
        let times = usize::from(list.contains(&name)) + usize::from(apart.contains(&name));
        assert_eq!(times, 1, "tests/distro/{name}.sh");
    }
    assert_eq!(found, list.len() + apart.len(), "a script is gone");
}

#[test]
fn the_systems_are_the_same_everywhere() {
    let run = read("tests/distro/run.sh").replace("\\\n", " ");
    let set = |condition: &str| -> Vec<String> {
        let line = run.lines().find(|l| l.starts_with(condition)).unwrap();
        let images = line.split_once("set -- ").unwrap().1;
        images.split_whitespace().map(str::to_string).collect()
    };
    let workflow = read(".github/workflows/release.yml");
    let matrix = (workflow.lines()).find_map(|l| l.trim().strip_prefix("image: "));
    let matrix: Vec<String> = serde_json::from_str(matrix.unwrap()).unwrap();
    assert_eq!(set("[ $# -gt 0 ]"), matrix);

    let installation = read("docs/src/guide/installation.md");
    let mut documented = vec![];
    let (_, table) = installation
        .split_once("| System | Versions |\n|---|---|\n")
        .unwrap();
    for row in table.lines().take_while(|l| l.starts_with('|')) {
        let cells: Vec<&str> = row.split('|').map(str::trim).collect();
        let versions = cells[2].split(". ").next().unwrap().split(", ");
        documented.extend(versions.map(|version| match cells[1] {
            "Debian" => format!("debian:{version}"),
            "Ubuntu" => format!("ubuntu:{version}"),
            // The image has another name since Rocky 10.
            _ if version == "10" => "rockylinux/rockylinux:10".to_string(),
            _ => format!("rockylinux:{version}"),
        }));
    }
    let mut all = set("[ \"$*\" != all ]");
    all.sort();
    documented.sort();
    assert_eq!(all, documented);
    for image in matrix.iter().chain(&set("[ \"$*\" != newest ]")) {
        assert!(all.contains(image), "{image}");
    }
}

/// What the tutorial shows is what people get.
#[test]
fn the_tutorial_shows_the_workflow_that_init_writes() {
    let dir = tempfile::tempdir().unwrap();
    let run = |program: &str, args: &[&str]| {
        let mut command = std::process::Command::new(program);
        let output = command.args(args).current_dir(dir.path()).output().unwrap();
        assert!(output.status.success(), "{program} {args:?}: {output:?}");
    };
    run("git", &["init", "-q"]);
    let caravel = env!("CARGO_BIN_EXE_caravel");
    run(caravel, &["init", "--bare"]);
    run(caravel, &["init", "--ci", "github"]);
    let written = fs::read_to_string(dir.path().join(".github/workflows/caravel.yml")).unwrap();
    let page = read("docs/src/guide/tutorial-ci.md");
    assert!(
        page.contains(&written),
        "docs/src/guide/tutorial-ci.md does not show this:\n{written}"
    );
}

#[test]
fn the_docs_have_the_exit_statuses() {
    use caravel_protocol::follow;
    let page = read("docs/src/server/commands.md");
    let shown = column(&page, "| Status | Meaning |");
    let mut statuses = [
        follow::ALL_SUCCEEDED,
        1,
        2,
        follow::SOME_FAILED,
        follow::SOME_UNKNOWN,
        follow::NOT_SHOWN,
        follow::NOT_WATCHED,
    ];
    statuses.sort();
    let statuses: Vec<String> = statuses.iter().map(u8::to_string).collect();
    assert_eq!(shown, statuses);
}

/// A module of that name would take the place of the function.
#[test]
fn no_module_can_have_the_name_of_a_part_of_caravel() {
    let code = "local names = {}\nfor name in pairs(caravel) do\n  table.insert(names, name)\nend\nerror(\"names \" .. table.concat(names, \" \"))";
    let error = refusal(code).unwrap();
    let names = error.split("names ").last().unwrap().split_whitespace();
    // It is only there after a failure.
    let names: Vec<&str> = names.chain(["failure"]).collect();
    assert!(names.contains(&"core") && names.len() >= 10, "{names:?}");
    let types = read("types/caravel.d.luau");
    let (_, known) = types.split_once("\ndeclare caravel: {\n").unwrap();
    let known = known.split("\n}").next().unwrap();
    // The only module that may have it is the real one, which `src/module` checks.
    for name in names.into_iter().filter(|n| *n != "extras") {
        let refused = caravel_protocol::module::check_module_name(name);
        assert!(refused.is_err(), "a module can be called {name}");
        assert!(
            known.contains(&format!("    {name}: ")),
            "the editor does not know caravel.{name}"
        );
    }
}

/// All text of the programs in one line, without the breaks of the source.
fn sources() -> String {
    fn collect(dir: &Path, text: &mut String) {
        for entry in fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                collect(&path, text);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let code = fs::read_to_string(&path).unwrap();
                // What only a test says does not count.
                *text += code.split("#[cfg(test)]\nmod tests").next().unwrap();
            }
        }
    }
    let mut text = String::new();
    for dir in ["src", "server/src", "protocol/src", "devkit/src"] {
        collect(&root().join(dir), &mut text);
    }
    let text = text.replace("\\\n", " ").replace("\\\"", "\"");
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// The longest run of words of this message that the programs say.
fn longest(message: &str, sources: &str) -> (usize, usize) {
    let left_out = |word: &&str| !["...", "…"].contains(word);
    let words: Vec<&str> = message.split_whitespace().filter(left_out).collect();
    let mut best = 0;
    for from in 0..words.len() {
        while from + best < words.len() && sources.contains(&words[from..=from + best].join(" ")) {
            best += 1;
        }
    }
    (best, words.len())
}

/// People search for a message, so a table must have it as it is.
#[test]
fn the_messages_in_the_docs_are_those_of_the_programs() {
    let sources = sources();
    // Of git, systemd, the kernel, TLS and the libraries that read files.
    let of_others = [
        "unknown field",
        "invalid type: integer",
        "Permission denied",
        "Connection refused",
        "would be overwritten",
        "invalid peer certificate",
        "CaUsedAsEndEntity",
    ];
    // Little is left of these without their example, so this is what the program says.
    let mut with_example = vec![
        ("undefined variable 'present'", "undefined variable '{key}'"),
        ("File has no 'chagned'", "{name} has no '{key}'"),
        (
            "motd is v2.0.0 in Caravel.toml but v1.0.0 in Caravel.lock",
            "{name} is {} in {CONFIG_FILE} but {} in {LOCK_FILE};",
        ),
        ("git fetch failed", "git {} failed: "),
        ("service \"...\" is not found", "service {:?} is {problem}"),
        (
            "answered 401 Unauthorized invalid_client",
            "answered {status} {error}",
        ),
        (
            "answered 400 Bad Request invalid_grant",
            "answered {status} {error}",
        ),
        (
            "... is mounted on ..., but /etc/fstab has ...",
            "is mounted on {}, but {FSTAB} has",
        ),
        (
            "there is a rule for 8081/tcp already ... and rules cannot overlap",
            "rules cannot overlap",
        ),
        (
            "getting web-SHA256SUMS of the release v1.0.0: downloading … failed",
            "getting {file} of the release {}",
        ),
        (
            "web v1.0.0 is on caravel.example.org, but origin did not get the tag",
            "{name} {tag} is on {}, but {} did not get the tag",
        ),
        (
            "… is a key for a caravel-server, and must not be in a module",
            "{} holds {what}, which must not be in a module",
        ),
        (
            "the server has web v1.0.0 already, with other files",
            "the server has {new} already, with other files",
        ),
        (
            "settings: reading /etc/caravel/config.toml: ...",
            "settings: {error}",
        ),
        ("last run: ..., 1 changed, 1 failed", "last run: {}"),
        ("last run: ..., 1 failed (handled)", "(handled)"),
        ("last run: ..., failed: ...", "{at}, failed: {error}"),
        ("server: ..., not joined", "not joined; `sudo caravel"),
        (
            "server: ..., unreachable since ...",
            "unreachable since {since}",
        ),
    ];
    let mut missing = vec![];
    let mut found = 0;
    for (page, header) in [
        (
            "docs/src/guide/troubleshooting.md",
            "| Message | What to do |",
        ),
        (
            "docs/src/guide/deploying-modules.md",
            "| Message | What to do |",
        ),
        (
            "docs/src/server/troubleshooting.md",
            "| The host says | What to do |",
        ),
        ("docs/src/server/oidc.md", "| Message | What to do |"),
        (
            "skills/caravel-agent/SKILL.md",
            "| What you see | What it is, and what to do |",
        ),
        (
            "skills/caravel-server/SKILL.md",
            "| What you see | What it is |",
        ),
    ] {
        let text = read(page);
        for message in column(&text, header) {
            // In the skills, some rows say in words what happens.
            if page.starts_with("skills") && !text.contains(&format!("\n| `{message}`")) {
                continue;
            }
            if of_others.iter().any(|other| message.contains(other)) {
                continue;
            }
            found += 1;
            if let Some(at) = with_example.iter().position(|(shown, _)| *shown == message) {
                let (_, said) = with_example.remove(at);
                assert!(sources.contains(said), "{message}: nothing says {said}");
                continue;
            }
            let (said, words) = longest(&message, &sources);
            // Any three words in a row can be found somewhere.
            if said < words.min(3).max(words.div_ceil(2)) {
                missing.push(format!("{page}: {message}"));
            }
        }
    }
    assert!(found > 80, "only {found} messages found");
    assert!(
        with_example.is_empty(),
        "gone from the docs: {with_example:?}"
    );
    assert!(missing.is_empty(), "{}", missing.join("\n"));
}

/// Those of the server are checked in `server/tests/docs.rs`.
#[test]
fn the_commands_in_the_docs_exist() {
    assert_eq!(
        docs::unknown_commands::<caravel::cli::Cli>("caravel", 300),
        Vec::<String>::new()
    );
}

/// Whatever somebody can do is on a page that says what it is for, and not only in the reference.
#[test]
fn nothing_is_only_in_the_reference() {
    let settings = ["caravel-toml.md", "config-toml.md", "secrets-toml.md"];
    let mut missing = docs::unmentioned::<caravel::cli::Cli>("caravel", &settings);
    // Modules are checked by their own names, and the resources in another test.
    let types = read("types/caravel.d.luau");
    let (_, known) = types.split_once("\ndeclare caravel: {\n").unwrap();
    let known = known.split("\n}").next().unwrap();
    let pages = [
        "data",
        "failures",
        "secrets",
        "secrets-without-a-server",
        "language",
    ];
    let pages = pages
        .map(|page| read(format!("docs/src/guide/{page}.md")))
        .concat();
    let mut count = 0;
    for line in known.lines() {
        let Some((name, kind)) = line.strip_prefix("    ").and_then(|l| l.split_once(": ")) else {
            continue;
        };
        if !name
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
            || ["core", "extras"].contains(&name)
        {
            continue;
        }
        count += 1;
        let parts = ["encode", "decode"]
            .iter()
            .filter(|part| kind.contains(&format!("{part}: ")));
        let parts: Vec<String> = parts.map(|part| format!("caravel.{name}.{part}")).collect();
        let whole = [format!("caravel.{name}")];
        for function in if parts.is_empty() {
            &whole[..]
        } else {
            &parts[..]
        } {
            if !pages.contains(function.as_str()) {
                missing.push(function.clone());
            }
        }
    }
    assert!(count >= 10, "only {count} functions found");
    assert_eq!(missing, Vec::<String>::new());
}

/// One of each kind of key that may not get to others. None of them is used anywhere.
fn examples_of_keys() -> Vec<(&'static str, String)> {
    let pem = |kind: &str| {
        let line = "MC4CAQAwBQYDK2VwBCIEIAABAgMEBQYHCAkKCwwNDg8QERITFBUWFxgZGhscHR4f";
        format!("-----BEGIN {kind}-----\\n{line}\\n-----END {kind}-----\\n")
    };
    let kinds = [
        "PRIVATE KEY",
        "ENCRYPTED PRIVATE KEY",
        "RSA PRIVATE KEY",
        "EC PRIVATE KEY",
        "OPENSSH PRIVATE KEY",
        "PGP PRIVATE KEY BLOCK",
    ];
    let mut all = vec![
        (
            "a private key for secrets",
            format!("AGE-SECRET-KEY-1{}", "Q".repeat(58)),
        ),
        (
            "a pre-shared key",
            format!("cvl1-{}-{}", "0".repeat(32), "1".repeat(64)),
        ),
        (
            "an access token",
            format!("cvlt1-{}-{}", "0".repeat(32), "1".repeat(64)),
        ),
    ];
    all.extend(kinds.map(|kind| ("a private key", pem(kind))));
    all
}

/// A published module, a command for hosts, and a name or public key for `caravel secrets`: all of them refuse every kind.
#[test]
fn every_kind_of_key_is_refused_everywhere() {
    for (what, key) in examples_of_keys() {
        for text in [
            key.clone(),
            format!("# made today\nkey = '{key}'\n"),
            key.replace('\n', "\r\n"),
            // As one text in JSON.
            key.replace('\n', "\\n"),
        ] {
            let folder = tempfile::tempdir().unwrap();
            fs::write(folder.path().join("web.key"), &text).unwrap();
            let refused = [
                files_of(folder.path()).err(),
                check_text(&text).err(),
                refuse_private(&text).err(),
            ];
            for error in refused {
                let error = error
                    .unwrap_or_else(|| panic!("accepted: {text}"))
                    .to_string();
                assert!(error.contains(what), "{what}: {error}");
                assert!(
                    !error.contains("QQQQ") && !error.contains("1111") && !error.contains("MC4C")
                );
            }
        }
        // Of one that is not whole, such as the first line that was pasted, only what somebody typed is looked at.
        let start = &key[..key.len() / 3];
        assert!(
            check_text(start).is_err() && refuse_private(start).is_err(),
            "{start}"
        );
    }
}

/// The packages that are tested are made with the same program as those of a release.
#[test]
fn nfpm_is_the_same_in_the_tests_and_in_a_release() {
    let version = |file: &str, before: &str| {
        let text = read(file);
        let (_, rest) = text.split_once(before).expect(file);
        rest.split_whitespace().next().unwrap().to_string()
    };
    let released = version(".github/workflows/release.yml", "NFPM_VERSION: ");
    assert!(released.starts_with("2."), "{released}");
    assert_eq!(
        version("tests/distro/Dockerfile", "NFPM_VERSION="),
        released
    );
}
