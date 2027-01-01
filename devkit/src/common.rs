//! Small helpers that many resources need.

use std::ffi::{CString, OsString};
use std::fmt;
use std::ops::Deref;
use std::path::{Component, Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use nix::unistd::{Gid, Group, Uid, User};
use schemars::JsonSchema;
use serde::de::{Error, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use sha2::{Digest, Sha256};

pub use crate::command::PATH;
use crate::command::{self, SETPRIV, detached};
use crate::place::Place;

/// Shown in place of what a `sensitive` resource holds.
pub const SENSITIVE: &str = "(sensitive)";

/// A program run with [`PATH`], and in English, as its messages may be read or shown.
pub fn tool(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env("PATH", PATH).env("LC_ALL", "C");
    command
}

/// All that a command from a manifest finds in its environment, whoever starts Caravel.
pub fn clean_environment(user: Option<&User>) -> Vec<(&'static str, OsString)> {
    let mut all: Vec<(&str, OsString)> = vec![
        ("PATH", PATH.into()),
        ("HOME", home_of(user).into()),
        ("LANG", "C.UTF-8".into()),
        ("LC_ALL", "C.UTF-8".into()),
    ];
    if let Some(user) = user {
        let name: OsString = user.name.clone().into();
        all.extend([("USER", name.clone()), ("LOGNAME", name)]);
    }
    all
}

/// A program that gets a clean environment, whoever started Caravel, as `Exec` does. Run it with
/// [`crate::command::run_ok`].
pub fn clean_command(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env_clear().envs(clean_environment(None));
    command
}

/// Text as one word of a shell command.
pub fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', r"'\''"))
}

/// The first line of files that belong to Caravel as a whole.
pub const MANAGED: &str = "# Managed by Caravel.\n";

/// Refuse to take over a file at `path` that Caravel did not make. `instead` is what to do.
pub fn refuse_foreign(path: &Path, instead: &str) -> Result<()> {
    match Place::find(path)?.read()? {
        // An empty one is what a crash can leave of a file.
        Some((_, content)) if !content.is_empty() && !content.starts_with(MANAGED.as_bytes()) => {
            bail!(
                "{} exists and is not from Caravel; {instead}",
                path.display()
            )
        }
        _ => Ok(()),
    }
}

/// `program`, started as `user`, with their groups, and without the terminal of whoever runs Caravel.
pub fn as_user(user: Option<&User>, program: &str) -> Result<Command> {
    let me = Uid::effective();
    let Some(user) = user.filter(|u| u.uid != me) else {
        return Ok(detached(program));
    };
    if !me.is_root() {
        bail!("only root can run a command as {:?}", user.name);
    }
    if !Path::new(SETPRIV).exists() {
        bail!("running a command as another user needs {SETPRIV}, from util-linux");
    }
    let mut setpriv = detached(SETPRIV);
    setpriv
        .arg(format!("--reuid={}", user.uid))
        .arg(format!("--regid={}", user.gid))
        .arg(format!("--groups={}", groups_of(user)?.join(",")))
        .args(["--", program]);
    Ok(setpriv)
}

/// The numbers of all groups of a user. By name, as two users can have one number.
#[cfg(target_os = "linux")]
fn groups_of(user: &User) -> Result<Vec<String>> {
    let name = std::ffi::CString::new(user.name.as_str())?;
    let groups = nix::unistd::getgrouplist(&name, user.gid)
        .with_context(|| format!("looking up the groups of {:?}", user.name))?;
    Ok(groups.iter().map(ToString::to_string).collect())
}

#[cfg(not(target_os = "linux"))]
fn groups_of(user: &User) -> Result<Vec<String>> {
    Ok(vec![user.gid.to_string()])
}

/// `ensure` for a resource that is either there or not. One with more states has its own.
#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    hex::encode(Sha256::digest(bytes))
}

/// A path without "//", "/./" or a trailing slash, so that one file has one name.
pub fn clean(path: &Path) -> PathBuf {
    path.components()
        .filter(|c| *c != Component::CurDir)
        .collect()
}

/// Reject a `path` parameter that is relative or has `..` in it.
pub fn check_path(path: &Path) -> Result<()> {
    if !path.is_absolute() {
        bail!("path must be absolute, got {path:?}");
    }
    if path.components().any(|c| c == Component::ParentDir) {
        bail!("path must not contain '..'");
    }
    Ok(())
}

/// The bits of an octal `mode`.
pub fn parse_mode(mode: &str) -> Result<u32> {
    let valid = (3..=4).contains(&mode.len()) && mode.bytes().all(|b| (b'0'..=b'7').contains(&b));
    if !valid {
        bail!("mode must be an octal string such as \"0644\", got {mode:?}");
    }
    Ok(u32::from_str_radix(mode, 8)?)
}

/// The `owner`, `group` and `mode` of a resource that creates a file.
pub fn check_permissions(
    ensure: Ensure,
    owner: Option<&Owner>,
    group: Option<&Owner>,
    mode: Option<&String>,
) -> Result<()> {
    if ensure == Ensure::Absent && (owner.is_some() || group.is_some() || mode.is_some()) {
        bail!("owner, group and mode are not valid with ensure = \"absent\"");
    }
    mode.map_or(Ok(()), |m| parse_mode(m).map(|_| ()))
}

pub fn find_user(name: &str) -> Result<Option<User>> {
    let user = User::from_name(name).with_context(|| format!("looking up user {name:?}"))?;
    user.map_or_else(
        || elsewhere("passwd", name, read_user),
        |user| Ok(Some(user)),
    )
}

pub fn find_group(name: &str) -> Result<Option<Group>> {
    let group = Group::from_name(name).with_context(|| format!("looking up group {name:?}"))?;
    group.map_or_else(
        || elsewhere("group", name, read_group),
        |group| Ok(Some(group)),
    )
}

pub fn user_of_id(id: u32) -> Result<Option<User>> {
    let user =
        User::from_uid(Uid::from_raw(id)).with_context(|| format!("looking up user {id}"))?;
    user.map_or_else(
        || elsewhere("passwd", &id.to_string(), read_user),
        |user| Ok(Some(user)),
    )
}

pub fn group_of_id(id: u32) -> Result<Option<Group>> {
    let group =
        Group::from_gid(Gid::from_raw(id)).with_context(|| format!("looking up group {id}"))?;
    group.map_or_else(
        || elsewhere("group", &id.to_string(), read_group),
        |group| Ok(Some(group)),
    )
}

/// Ask `getent` for a user or group that is not in the files of this system, but comes from a service such as LDAP. The C
/// library that the programs of modules are built with only reads the files, and `getent` uses that of the system.
fn elsewhere<T>(database: &str, key: &str, read: fn(&str) -> Option<T>) -> Result<Option<T>> {
    const GETENT: &str = "/usr/bin/getent";
    if !cfg!(target_env = "musl") || !Path::new(GETENT).exists() {
        return Ok(None);
    }
    let mut getent = Command::new(GETENT);
    getent.args([database, "--", key]);
    let output = command::run(&mut getent, Some(Duration::from_secs(60)))?;
    let line = output.stdout.lines().next().unwrap_or_default();
    let mut fields = line.split(':');
    // It takes a number for an ID, also when it is asked for a name.
    let (name, id) = (fields.next(), fields.nth(1));
    let is_number = key.bytes().all(|b| b.is_ascii_digit());
    if !output.status.success() || is_number && ![name, id].contains(&Some(key)) {
        return Ok(None);
    }
    Ok(read(line))
}

/// A line as in `/etc/passwd`.
fn read_user(line: &str) -> Option<User> {
    let [name, passwd, uid, gid, gecos, dir, shell] =
        line.split(':').collect::<Vec<_>>().try_into().ok()?;
    // Other systems have more fields.
    let mut user = User::from_uid(Uid::from_raw(0)).ok()??;
    user.name = name.into();
    user.passwd = CString::new(passwd).ok()?;
    user.uid = Uid::from_raw(uid.parse().ok()?);
    user.gid = Gid::from_raw(gid.parse().ok()?);
    user.gecos = CString::new(gecos).ok()?;
    user.dir = dir.into();
    user.shell = shell.into();
    Some(user)
}

/// A line as in `/etc/group`.
fn read_group(line: &str) -> Option<Group> {
    let [name, passwd, gid, members] = line.split(':').collect::<Vec<_>>().try_into().ok()?;
    let members = members.split(',').filter(|name| !name.is_empty());
    Some(Group {
        name: name.into(),
        passwd: CString::new(passwd).ok()?,
        gid: Gid::from_raw(gid.parse().ok()?),
        mem: members.map(String::from).collect(),
    })
}

/// The user called `name`, who must exist.
pub fn need_user(name: &str) -> Result<User> {
    find_user(name)?.with_context(|| format!("user {name:?} does not exist"))
}

/// The group called `name`, which must exist.
pub fn need_group(name: &str) -> Result<Group> {
    find_group(name)?.with_context(|| format!("group {name:?} does not exist"))
}

/// The `owner` or `group` of a file: a name, or a number such as `1000`. As with `chown`, a name comes first,
/// and a number need not belong to anybody on this system.
#[derive(Serialize, JsonSchema, Debug, Clone, PartialEq, Eq)]
#[serde(transparent)]
#[schemars(inline, extend("x-luau" = "string | number", "x-type" = "string or number"))]
pub struct Owner(String);

impl<'de> Deserialize<'de> for Owner {
    fn deserialize<D: Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        struct Either;
        impl Visitor<'_> for Either {
            type Value = Owner;
            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a name or a number")
            }
            fn visit_str<E: Error>(self, name: &str) -> Result<Owner, E> {
                Ok(name.into())
            }
            fn visit_u64<E: Error>(self, id: u64) -> Result<Owner, E> {
                // The highest one means "leave it" to the system.
                match u32::try_from(id) {
                    Ok(id) if id != u32::MAX => Ok(Owner(id.to_string())),
                    _ => Err(E::custom(format!("{id} is too high for a user or group"))),
                }
            }
            fn visit_i64<E: Error>(self, id: i64) -> Result<Owner, E> {
                let id = u64::try_from(id);
                self.visit_u64(id.map_err(|_| E::custom("a user or group cannot be negative"))?)
            }
        }
        from.deserialize_any(Either)
    }
}

impl Deref for Owner {
    type Target = str;

    fn deref(&self) -> &str {
        &self.0
    }
}

impl From<&str> for Owner {
    fn from(name: &str) -> Self {
        Self(name.into())
    }
}

impl From<String> for Owner {
    fn from(name: String) -> Self {
        Self(name)
    }
}

/// The number in an [`Owner`].
fn number(owner: &str) -> Option<u32> {
    owner.parse().ok().filter(|id| *id != u32::MAX)
}

/// The user that an `owner` stands for. For a number without a user, one with nothing but that number.
pub fn owner_user(owner: &str) -> Result<User> {
    if let Some(user) = find_user(owner)? {
        return Ok(user);
    }
    let Some(id) = number(owner) else {
        return need_user(owner);
    };
    if let Some(user) = user_of_id(id)? {
        return Ok(user);
    }
    let root = need_user("root")?;
    Ok(User {
        name: owner.into(),
        uid: Uid::from_raw(id),
        gid: Gid::from_raw(id),
        dir: "/".into(),
        ..root
    })
}

/// The number of the group that a `group` stands for.
pub fn group_id(group: &str) -> Result<u32> {
    match (find_group(group)?, number(group)) {
        (Some(group), _) => Ok(group.gid.as_raw()),
        (None, Some(id)) => Ok(id),
        (None, None) => need_group(group).map(|g| g.gid.as_raw()),
    }
}

/// The numbers of an `owner` and a `group`. A name must exist.
pub fn ids(owner: Option<&Owner>, group: Option<&Owner>) -> Result<(Option<u32>, Option<u32>)> {
    let owner = owner.map(|name| owner_user(name)).transpose()?;
    let group = group.map(|name| group_id(name)).transpose()?;
    Ok((owner.map(|u| u.uid.as_raw()), group))
}

/// The home directory of `user`, or of the user running Caravel.
pub fn home_of(user: Option<&User>) -> PathBuf {
    let home = match user {
        Some(user) => Some(user.dir.clone()),
        None => (user_of_id(Uid::effective().as_raw()).ok().flatten()).map(|u| u.dir),
    };
    home.unwrap_or_else(|| "/".into())
}

pub fn supported(kind: &str) -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("{kind} only works on Linux so far");
    }
    Ok(())
}

/// Some programs do not take a file with a name of nearly the 255 characters that Linux allows. The cron
/// of Debian even crashes, and then runs no job at all.
const MAX_NAME: usize = 200;

/// Check a short name that is used for a file: letters, digits and those in `others`.
pub fn check_name(name: &str, others: &str) -> Result<()> {
    let fits = |c: char| c.is_ascii_alphanumeric() || others.contains(c);
    if !name.starts_with(|c: char| c.is_ascii_alphanumeric()) || !name.chars().all(fits) {
        let shown: Vec<_> = others.chars().map(|c| format!("'{c}'")).collect();
        bail!(
            "name can hold letters, digits and {}, and begins with a letter or digit, got {name:?}",
            shown.join(" ")
        );
    }
    if name.len() > MAX_NAME {
        bail!("name is longer than {MAX_NAME} characters: {name:?}");
    }
    Ok(())
}

/// Folders whose files a system needs. Those in them can be anything, and so can `/srv` and `/opt`.
const SYSTEM: [&str; 21] = [
    "/",
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/home",
    "/lib",
    "/lib32",
    "/lib64",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/sys",
    "/usr",
    "/usr/bin",
    "/usr/lib",
    "/usr/lib64",
    "/usr/sbin",
    "/var",
    "/var/lib",
];

/// Refuse a folder that holds the system, for what deletes a folder or everything in it. This is about the text of `path`, for
/// `validate`. Before anything is deleted, ask [`refuse_system_at`] too.
pub fn refuse_system(path: &Path) -> Result<()> {
    if SYSTEM.iter().any(|s| path == Path::new(s)) {
        bail!("{} holds the system; choose a folder in it", path.display());
    }
    Ok(())
}

/// The same for a path and for the folder that it leads to, by links among its folders or as its last part.
pub fn refuse_system_at(path: &Path) -> Result<()> {
    refuse_system(&clean(path))?;
    match Place::folder(path)? {
        Some(real) if SYSTEM.iter().any(|s| real == Path::new(s)) => bail!(
            "{} leads to {}, which holds the system; choose a folder in it",
            path.display(),
            real.display()
        ),
        _ => Ok(()),
    }
}
