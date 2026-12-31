//! `caravel module test`: run the tests that a module has in Rust, and apply its examples in containers that are thrown away.

use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_protocol::download::on_path;
use caravel_protocol::module::CARGO;
use clap::Args;
use serde::Deserialize;
use tempfile::TempDir;

use crate::command;
use crate::docs;
use crate::module::build::{self, System};
use crate::module::cache;
use crate::output::{self, Color};
use crate::project::{EXTENSION, Modules, files_below};
use crate::report::{Change, Status};

pub const HELP: &str = "Run the tests of a module, and apply its examples in containers.

If the module has code in Rust, its own tests come first: `cargo test` runs them on this computer, as you. If one
fails, the examples are not applied.

Each example in the documentation of its resources is applied in a new container, as root, with systemd running.
Then it is applied again, which must change nothing. This finds a resource that does not work, and one that
is not idempotent. Examples that begin with ```lua,ignore are left out, as `caravel lint` does.

What an example needs first, such as a package, goes in tests/setup.cvl in the folder of the module. It is
applied before each example. Relative paths in both start at the project, as always.

It needs Docker or Podman. The first run prepares an image, which takes a minute. With Docker the containers are
privileged, as systemd needs that, and so have much power over this computer: only test modules that you trust.";

#[derive(Args)]
pub struct Options {
    /// A module listed in Caravel.toml. Defaults to the module you are in
    module: Option<String>,
    /// System to test on, as an image of Debian, Ubuntu, or RHEL and its rebuilds. Repeat it for several
    #[arg(long = "image", default_value = "debian:13")]
    images: Vec<String>,
    /// Test with this program of Caravel for Linux, instead of the version that runs this
    #[arg(long, value_name = "FILE")]
    binary: Option<PathBuf>,
}

/// To build an image, which downloads packages.
const BUILDING: Option<Duration> = Some(Duration::from_secs(1800));
/// For everything about containers that should not take long.
const SHORT: Option<Duration> = Some(Duration::from_secs(300));
/// To apply one example.
const APPLYING: Option<Duration> = Some(Duration::from_secs(3600));
/// Where Caravel is in a container.
const PROGRAM: &str = "/usr/local/bin/caravel";
/// As people keep these for the networks that they are in.
const PROXIES: [&str; 6] = [
    "http_proxy",
    "https_proxy",
    "no_proxy",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "NO_PROXY",
];

/// The program for containers.
#[derive(Clone, Copy)]
enum Engine {
    Docker,
    Podman,
}

impl Engine {
    fn find() -> Result<Self> {
        if on_path("docker") {
            Ok(Self::Docker)
        } else if on_path("podman") {
            Ok(Self::Podman)
        } else {
            bail!("this needs Docker or Podman, to apply the examples in containers")
        }
    }

    fn command(self, args: &[&str]) -> Command {
        let mut command = Command::new(match self {
            Self::Docker => "docker",
            Self::Podman => "podman",
        });
        command.args(args);
        command
    }

    /// What systemd needs to run in a container.
    fn for_systemd(self) -> &'static [&'static str] {
        match self {
            Self::Docker => &[
                "--privileged",
                "--cgroupns=private",
                "--tmpfs=/run",
                "--tmpfs=/run/lock",
            ],
            Self::Podman => &["--systemd=always"],
        }
    }
}

/// The variables for a proxy that are set here, each after `option`.
fn proxies(option: &str) -> Vec<&str> {
    let set = |name: &&str| std::env::var_os(name).is_some();
    let names = PROXIES.into_iter().filter(set);
    names.flat_map(|name| [option, name]).collect()
}

/// What an image needs before it can run as a machine does. Those that have systemd stay as they are.
fn dockerfile(image: &str, release: Option<&str>) -> String {
    let mut text = format!(
        "FROM {image}
RUN [ -x /sbin/init ] || if command -v apt-get; then \\
  apt-get update -q && DEBIAN_FRONTEND=noninteractive apt-get install -y -q --no-install-recommends \\
    systemd systemd-sysv ca-certificates procps && rm -rf /var/lib/apt/lists/*; \\
  else dnf -y -q install systemd procps-ng && dnf -q clean all; fi
"
    );
    if let Some(release) = release {
        text += &format!(
            "ADD {release} {release}.sha256 /tmp/caravel/
RUN cd /tmp/caravel && sha256sum -c *.sha256 && tar xzf *.tar.gz && install caravel {PROGRAM}
"
        );
    }
    text + "CMD [\"/sbin/init\"]\n"
}

/// An image, or a name that cannot be mistaken for an option or another line of a Dockerfile.
fn check_image(image: &str) -> Result<()> {
    let plain = |c: char| c.is_ascii_alphanumeric() || "._-/:@".contains(c);
    if !image.starts_with(|c: char| c.is_ascii_alphanumeric()) || !image.chars().all(plain) {
        bail!("{image:?} is not the name of an image, such as debian:13");
    }
    Ok(())
}

/// Get an image ready, and return its name.
fn prepare(engine: Engine, image: &str, release: Option<&str>) -> Result<String> {
    let plain = |c: char| if c.is_ascii_alphanumeric() { c } else { '-' };
    let name: String = image.to_lowercase().chars().map(plain).collect();
    let name = format!("caravel-module-test:{name}");
    let folder = TempDir::new().context("making a temporary folder")?;
    let file = folder.path().join("Dockerfile");
    fs::write(&file, dockerfile(image, release))?;
    let mut build = engine.command(&["build", "--quiet", "--tag", &name]);
    build.args(proxies("--build-arg"));
    build.arg("--file").arg(&file).arg(folder.path());
    command::run_ok(&mut build, BUILDING).with_context(|| format!("preparing {image}"))?;
    Ok(name)
}

/// A container, which is gone when this is dropped, also after Ctrl+C.
struct Container {
    engine: Engine,
    id: String,
}

impl Drop for Container {
    fn drop(&mut self) {
        let mut remove = self
            .engine
            .command(&["rm", "--force", "--volumes", &self.id]);
        if let Err(e) = command::to_the_end(|| command::run_ok(&mut remove, SHORT)) {
            complain!("{} a container is left: {e:#}", output::warning());
        }
    }
}

impl Container {
    /// Start one, and wait until systemd has.
    fn start(engine: Engine, image: &str) -> Result<Self> {
        let mut run = engine.command(&["run", "--detach"]);
        run.args(engine.for_systemd()).args(proxies("--env"));
        run.arg(image);
        // Halfway, nobody would know its name.
        let started = command::to_the_end(|| command::run_ok(&mut run, SHORT))?;
        let container = Self {
            engine,
            id: started.stdout.trim().into(),
        };
        for _ in 0..240 {
            let state = container.exec("/", &["systemctl", "is-system-running"], SHORT)?;
            // "degraded" is normal: some units cannot run in a container.
            if matches!(state.stdout.trim(), "running" | "degraded") {
                return Ok(container);
            }
            command::pause(Duration::from_millis(250))?;
        }
        bail!("systemd did not start in a container of {image}")
    }

    fn exec(
        &self,
        folder: &str,
        args: &[&str],
        timeout: Option<Duration>,
    ) -> Result<command::Output> {
        let mut exec = (self.engine).command(&["exec", "--workdir", folder, &self.id]);
        // It may begin with a umask of 0, and Caravel refuses what everybody can write.
        exec.args(["sh", "-c", "umask 022; exec \"$@\"", "sh"])
            .args(args);
        command::run(&mut exec, timeout)
    }

    fn exec_ok(&self, args: &[&str]) -> Result<()> {
        let output = self.exec("/", args, SHORT)?;
        if !output.status.success() {
            bail!("{} failed {}", args.join(" "), output.failure());
        }
        Ok(())
    }

    /// Copy a file or a folder to a place that is not there yet. It then belongs to root.
    fn copy(&self, from: &Path, to: &Path) -> Result<()> {
        let to = to.to_str().context("a path is not valid UTF-8")?;
        let parent = Path::new(to).parent().and_then(Path::to_str);
        // The engine does not see what systemd mounted in there, such as /tmp, so something in there moves it.
        const COPY: &str = "/caravel-copy";
        let mut copy = self.engine.command(&["cp"]);
        copy.arg(from).arg(format!("{}:{COPY}", self.id));
        command::run_ok(&mut copy, SHORT)?;
        self.exec_ok(&["chown", "-R", "0:0", COPY])?;
        self.exec_ok(&["mkdir", "-p", parent.unwrap_or("/")])?;
        self.exec_ok(&["mv", "-T", COPY, to])
    }

    fn caravel(&self, folder: &str, args: &[&str]) -> Result<command::Output> {
        let args = [&[PROGRAM, "apply"], args].concat();
        self.exec(folder, &args, APPLYING)
    }
}

/// The files that the examples need, as copies of what is here, and where each folder belongs.
struct Files {
    copies: TempDir,
    places: Vec<PathBuf>,
}

impl Files {
    /// The project, its modules that are elsewhere, and what was downloaded. All go to the paths that they
    /// have here, so that those in `Caravel.toml` are right.
    fn of(modules: &Modules, base: &Path) -> Result<Self> {
        let mut places = vec![base.to_path_buf()];
        let mut downloads = false;
        let names: Vec<&str> = modules.names().collect();
        for name in names {
            let module = modules.open(name)?;
            if module.origin.is_some() {
                downloads = true;
            } else if !module.is_built_in() {
                let folder = module.base.canonicalize()?;
                if !places.iter().any(|place| folder.starts_with(place)) {
                    places.push(folder);
                }
            }
        }
        let copies = TempDir::new().context("making a temporary folder")?;
        for (n, place) in places.iter().enumerate() {
            let to = copies.path().join(n.to_string());
            fs::create_dir(&to)?;
            for file in files_below(place)? {
                copy_file(&file, &to.join(file.strip_prefix(place)?))?;
            }
        }
        if downloads {
            places.push(cache::cache()?);
        }
        Ok(Self { copies, places })
    }

    fn put(&self, container: &Container) -> Result<()> {
        for (n, place) in self.places.iter().enumerate() {
            let copy = self.copies.path().join(n.to_string());
            match copy.is_dir() {
                true => container.copy(&copy, place)?,
                // Root has another folder for downloads than whoever runs this.
                false => container.copy(place, Path::new("/var/cache/caravel"))?,
            }
        }
        Ok(())
    }
}

fn copy_file(from: &Path, to: &Path) -> Result<()> {
    let context = || format!("copying {}", from.display());
    if let Some(folder) = to.parent() {
        fs::create_dir_all(folder).with_context(context)?;
    }
    // A link that leads nowhere is left out: it is not needed, or whatever needs it says so.
    if from.exists() {
        fs::copy(from, to).with_context(context)?;
    }
    Ok(())
}

/// What the second run says. The report has more.
#[derive(Deserialize)]
struct Report {
    status: Status,
    error: Option<String>,
    resources: Vec<Done>,
}

#[derive(Deserialize)]
struct Done {
    #[serde(rename = "type")]
    kind: String,
    name: String,
    status: Status,
    changes: Vec<Change>,
    error: Option<String>,
}

/// Such as `File /etc/motd (content)`.
impl fmt::Display for Done {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let what: Vec<&str> = self.changes.iter().map(|c| &*c.property).collect();
        write!(f, "{} {} ({})", self.kind, self.name, what.join(", "))
    }
}

struct Example {
    name: String,
    code: String,
}

/// Why an example does not pass, if it does not. An error is something else, such as Docker not running.
fn problem(
    container: &Container,
    base: &str,
    setup: Option<&str>,
    code: &str,
) -> Result<Option<String>> {
    let failed = |what: &str, output: &command::Output| {
        let said = [output.stdout.trim(), output.stderr.trim()].join("\n");
        Some(format!("{what}:\n{}", said.trim()))
    };
    if let Some(setup) = setup {
        let output = container.caravel(base, &[setup])?;
        if !output.status.success() {
            return Ok(failed("tests/setup.cvl does not work", &output));
        }
    }
    let output = container.caravel(base, &["-e", code])?;
    if !output.status.success() {
        return Ok(failed("it does not work", &output));
    }
    let output = container.caravel(base, &["--output", "json", "-e", code])?;
    let Ok(report) = serde_json::from_str::<Report>(&output.stdout) else {
        return Ok(failed("the second run does not work", &output));
    };
    if report.status == Status::Unchanged {
        return Ok(None);
    }
    let mut lines = vec![match report.status {
        Status::Changed => "the second run changed something again:".to_string(),
        _ => "it works once, and fails when it is applied again:".to_string(),
    }];
    lines.extend(report.error);
    for done in report.resources {
        match (done.status, &done.error) {
            (Status::Unchanged, _) => {}
            (_, Some(error)) => lines.push(format!("{} {}: {error}", done.kind, done.name)),
            _ => lines.push(done.to_string()),
        }
    }
    Ok(Some(lines.join("\n")))
}

pub fn run(options: Options) -> Result<bool> {
    options.images.iter().try_for_each(|i| check_image(i))?;
    let (modules, name) = super::named(options.module)?;
    let folder = (modules.folder(&name)?)
        .with_context(|| format!("{name} is not a module of this project"))?
        .canonicalize()?;
    let base = super::base()?.canonicalize()?;
    command::handle_signals()?;

    let in_rust = folder.join(CARGO).is_file();
    if in_rust {
        // The quickest to fail, and they need no containers.
        build::test(&name, &folder)?;
        // Containers run Linux on the same kind of processor.
        build::build(&name, &folder, &[System::linux()?])?;
    }
    let module = modules.open(&name)?;
    let mut examples = vec![];
    for kind in module.kinds() {
        let all = docs::examples(kind);
        let several = all.len() > 1;
        for (n, code) in all.into_iter().enumerate() {
            let name = match several {
                true => format!("{}, example {}", kind.name, n + 1),
                false => kind.name.clone(),
            };
            examples.push(Example { name, code });
        }
    }
    if examples.is_empty() {
        match in_rust {
            true => say!("{name} has no examples to apply"),
            false => say!("{name} has no examples, so nothing was tested"),
        }
        return Ok(true);
    }

    let engine = Engine::find()?;
    let copy = TempDir::new().context("making a temporary folder")?;
    let own = match options.binary {
        Some(binary) => Some(binary),
        // A copy of the one that runs, as another version may be installed meanwhile.
        None if cfg!(target_os = "linux") => {
            let own = copy.path().join("caravel");
            fs::copy("/proc/self/exe", &own).context("copying the program of Caravel")?;
            Some(own)
        }
        None => None,
    };
    let release = own.is_none().then(|| {
        format!(
            "https://github.com/caravel-io/caravel/releases/download/v{}/caravel-linux-{}.tar.gz",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::ARCH
        )
    });
    let setup = folder.join(format!("tests/setup.{EXTENSION}"));
    let setup = match setup.is_file() {
        true => Some(setup.to_str().context("a path is not valid UTF-8")?),
        false => None,
    };
    let base_text = base.to_str().context("a path is not valid UTF-8")?;
    let files = Files::of(&modules, &base)?;

    let (mut passed, mut failed) = (0, 0);
    for image in &options.images {
        say!("preparing {image}");
        let ready = prepare(engine, image, release.as_deref())?;
        for example in &examples {
            let container = Container::start(engine, &ready)?;
            if let Some(own) = &own {
                container.copy(own, Path::new(PROGRAM))?;
            }
            files.put(&container)?;
            let what = format!("{} on {image}", example.name);
            match problem(&container, base_text, setup, &example.code)? {
                None => {
                    passed += 1;
                    output::step(Color::Green, "passed", &what);
                }
                Some(why) => {
                    failed += 1;
                    let why = why.replace('\n', "\n  ");
                    output::failure(&format!("{what}: {why}"));
                }
            }
        }
    }
    say!("{passed} of {} examples passed", passed + failed);
    Ok(failed == 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_of_images() {
        for good in [
            "debian:13",
            "rockylinux/rockylinux:10",
            "a.b:5000/x@sha256:0f",
        ] {
            check_image(good).unwrap();
        }
        for bad in ["", "-v", "debian 13", "debian\nRUN x", "$X", "a;b"] {
            assert!(check_image(bad).is_err(), "{bad:?}");
        }
    }
}
