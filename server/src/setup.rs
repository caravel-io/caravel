//! `caravel-server init`, and running as the user of the service.

use std::fs;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, chown};
use std::path::Path;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_devkit::command;
use caravel_protocol::messages::Psk;
use caravel_protocol::{output, say};
use nix::unistd::{Gid, Uid, User, setegid, seteuid, setgid, setuid};

use crate::accounts;
use crate::ca::Ca;
use crate::cli::Link;
use crate::db::{By, Db};
use crate::modules::store::Store;
use crate::rights::Role;
use crate::settings::{self, Settings};
use crate::web::certificate;

/// The user that the package makes.
pub const USER: &str = "caravel-server";
const UNIT: &str = "caravel-server.service";

/// Give up being root, for good, and become the user that owns the data. Whatever a host manages to
/// do to the server, it is then not root, and root never works on files that another user controls.
pub fn become_owner(state_dir: &Path) -> Result<()> {
    let meta = fs::metadata(state_dir).with_context(|| {
        let dir = state_dir.display();
        format!("looking at {dir}; `caravel-server init` makes it")
    })?;
    if meta.uid() == 0 {
        let dir = state_dir.display();
        bail!("{dir} belongs to root, and the server must not run as root");
    }
    let (uid, gid) = (Uid::from_raw(meta.uid()), Gid::from_raw(meta.gid()));
    if Uid::effective() == uid {
        return Ok(());
    }
    if !Uid::effective().is_root() {
        bail!("this needs root; use sudo");
    }
    #[cfg(not(target_vendor = "apple"))]
    nix::unistd::setgroups(&[])?;
    setgid(gid)?;
    setuid(uid)?;
    if Uid::current() != uid || Uid::effective() != uid || setuid(Uid::from_raw(0)).is_ok() {
        bail!("could not give up being root");
    }
    Ok(())
}

/// Set up a server that hosts reach under these names.
pub fn init(file: &Path, names: &[String]) -> Result<()> {
    names
        .iter()
        .try_for_each(|name| settings::check_name(name))?;
    let there = file.exists();
    let settings = match there {
        true => {
            let settings = Settings::read(file)?;
            if settings.names != names {
                let names = settings.names.join(" ");
                bail!(
                    "{} is there already, with other names: {names}",
                    file.display()
                );
            }
            settings
        }
        false => Settings::parse(&starter(names))?,
    };
    // Before anything is made.
    let user = match Uid::effective().is_root() {
        true => {
            let user = User::from_name(USER)?;
            Some(user.with_context(|| {
                format!("there is no user {USER}; the package of caravel-server makes it")
            })?)
        }
        false if file == Path::new(settings::PATH) => bail!("this needs root; use sudo"),
        false => None,
    };
    if !settings.state_dir.exists() {
        let mut folder = fs::DirBuilder::new();
        folder
            .recursive(true)
            .mode(0o700)
            .create(&settings.state_dir)?;
        if let Some(user) = &user {
            chown(
                &settings.state_dir,
                Some(user.uid.as_raw()),
                Some(user.gid.as_raw()),
            )?;
        }
    }
    // While it is still known who that is.
    let by = By {
        who: caravel_protocol::report::run_by(),
        way: "command line".into(),
    };
    // What is in there belongs to the user of the service, so it is made as that user.
    if let Some(user) = &user {
        setegid(user.gid)?;
        seteuid(user.uid)?;
    }
    let made = data(&settings, &by);
    if user.is_some() {
        seteuid(Uid::from_raw(0))?;
        setegid(Gid::from_raw(0))?;
    }
    let link = made?;
    if !there {
        output::create_file(file, starter(names).as_bytes(), 0o644)?;
        say!("created {}", file.display());
    }
    if user.is_some() && Path::new("/run/systemd/system").is_dir() {
        let mut systemctl = Command::new("systemctl");
        systemctl.args(["enable", "--quiet", "--now", UNIT]);
        command::run_ok(&mut systemctl, Some(Duration::from_secs(120)))
            .with_context(|| format!("`journalctl -u {UNIT}` says more"))?;
        let web = match settings.web.enabled {
            true => format!(", and the web GUI at {}", settings.web_address()),
            false => String::new(),
        };
        say!("caravel-server is running, on port {}{web}", settings.port);
    }
    if let Some(link) = link {
        link.say(&settings);
    }
    Ok(())
}

/// The account that `init` makes, and that access tokens belong to unless another is named.
pub const FIRST: &str = "admin";

/// Make the CA, the pre-shared key and the database, if they are not there. With a new database comes the first account.
fn data(settings: &Settings, by: &By) -> Result<Option<Link>> {
    let dir = &settings.state_dir;
    let new = !Ca::exists(dir);
    let ca = match new {
        true => Ca::create(dir)?,
        false => Ca::read(dir)?,
    };
    let what = if new { "created the CA" } else { "kept the CA" };
    let until = ca.valid_until()?.year();
    say!(
        "{what}, valid until {until}, fingerprint {}",
        ca.fingerprint()
    );
    if !settings.psk().exists() {
        rotate(settings, &ca)?;
        say!("created the pre-shared key, {}", settings.psk().display());
    }
    if settings.web.cert.is_none() {
        // Now, so that its fingerprint is known before anyone connects.
        certificate::own(settings)?;
    }
    let is_new = !settings.database().exists();
    let db = Db::open(&settings.database(), true)?;
    Store::new(settings).prepare(&db)?;
    if !is_new {
        return Ok(None);
    }
    // It has no password until somebody opens the link, so there is none that everybody knows.
    let secret = accounts::secret()?;
    db.add_admin(by, FIRST, Role::Admin, &accounts::hash(&secret))?;
    say!("created the account {FIRST}");
    Link::new(settings, FIRST.into(), secret).map(Some)
}

/// Make a new pre-shared key.
pub fn rotate(settings: &Settings, ca: &Ca) -> Result<()> {
    let psk = Psk::generate(ca.fingerprint())?;
    output::write_file(
        &settings.psk(),
        format!("{}\n", psk.text()).as_bytes(),
        0o600,
    )
}

/// What `server.toml` starts as.
fn starter(names: &[String]) -> String {
    let names: Vec<String> = names.iter().map(|name| format!("{name:?}")).collect();
    STARTER.replace("NAMES", &names.join(", "))
}

const STARTER: &str = r#"# Settings of caravel-server.
#
# The server reads this file when it starts, so restart it after a change:
#   systemctl restart caravel-server
#
# The full reference is at
# https://caravel-io.github.io/caravel/reference/server-toml/

# Names and IP addresses that hosts use to reach this server. A host accepts the
# server only under one of these.
names = [NAMES]

# Port to listen on. (Default: 9140)
# port = 9140

# How long to keep runs that changed nothing. (Default: 30d)
# keep_unchanged = "30d"

# How long to keep runs that changed something, or failed. (Default: 365d)
# keep_changes = "365d"

# The modules that this server keeps. The folder can be a mount, such as NFS.
# (Default: /var/lib/caravel-server/modules)
# [modules]
# folder = "/srv/caravel-modules"
# size = "5GB"

# The web GUI, on a port of its own. Set `cert` and `key` to use a certificate
# that browsers trust. (Default: one that the server makes)
# [web]
# port = 9141
# cert = "/etc/caravel/web.pem"
# key = "/etc/caravel/web.key"
"#;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_starter_fits_a_terminal_and_its_examples_work() {
        let starter = starter(&["a.example.org".into(), "10.0.0.1".into()]);
        assert!(starter.lines().all(|line| line.len() <= 80));
        let plain = Settings::parse(&starter).unwrap();
        assert_eq!(plain.names, ["a.example.org", "10.0.0.1"]);
        let examples = starter
            .replace("# port =", "port =")
            .replace("# keep", "keep")
            .replace("# [modules]", "[modules]")
            .replace("# size", "size")
            .replace("# [web]", "[web]");
        let set = Settings::parse(&examples).unwrap();
        assert_eq!(
            format!("{plain:?}"),
            format!("{set:?}"),
            "these are the defaults"
        );
    }

    #[test]
    fn init_makes_everything_once() {
        output::silence();
        let dir = tempfile::TempDir::new().unwrap();
        let (file, state) = (dir.path().join("server.toml"), dir.path().join("data"));
        let text = format!("names = [\"a\"]\nstate_dir = {state:?}\n");
        fs::write(&file, text).unwrap();
        init(&file, &["a".into()]).unwrap();
        let read = |name: &str| fs::read(state.join(name)).unwrap();
        let before = [read("ca.pem"), read("ca.key"), read("psk")];
        assert_eq!(fs::metadata(&state).unwrap().mode() & 0o777, 0o700);
        for name in ["ca.key", "psk"] {
            assert_eq!(
                fs::metadata(state.join(name)).unwrap().mode() & 0o777,
                0o600
            );
        }
        init(&file, &["a".into()]).unwrap();
        assert_eq!(before, [read("ca.pem"), read("ca.key"), read("psk")]);
        let error = init(&file, &["b".into()]).unwrap_err().to_string();
        assert!(error.contains("with other names: a"), "{error}");
        assert!(init(&file, &["https://a".into()]).is_err());
    }
}
