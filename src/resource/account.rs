//! Local users and groups, through the `useradd` family of tools.

use std::collections::BTreeSet;
use std::fs;
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use nix::unistd;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::exec::PATH;
use super::file::SENSITIVE;
use super::{Context, Resource, State};
use crate::command;
use crate::report::Change;

/// Deleting a large home directory takes a while.
const TIMEOUT: Option<Duration> = Some(Duration::from_secs(600));

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
}

/// A local group.
///
/// ```lua
/// caravel.core.Group{
///   name = "deploy",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Group {
    /// Group name.
    pub name: String,
    /// Whether the group should exist. Defaults to `"present"`.
    #[serde(default)]
    pub ensure: Ensure,
    /// Numeric ID. Changing it does not change the files the group already owns.
    pub gid: Option<u32>,
    /// Pick the ID from the range for system groups. Only used when creating it.
    #[serde(default)]
    pub system: bool,
}

/// What a `Group` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct GroupHandle {
    /// The name as declared.
    name: String,
    /// `"present"` or `"absent"`.
    ensure: String,
    /// Numeric ID.
    gid: Option<u32>,
    /// Users who are members, leaving out those whose primary group it is.
    members: Option<Vec<String>>,
    /// Whether it changed, or in check mode would change.
    changed: bool,
}

/// A local user.
///
/// What is left out is not changed on an existing user, and is the system's default on a
/// new one. Without `password` a new user cannot log in with one.
///
/// If a group with the user's name exists it becomes the primary group; otherwise the
/// system's own rule applies, which is to create one.
///
/// ```lua
/// caravel.core.User{
///   name = "ann",
///   comment = "Ann Example",
///   shell = "/bin/bash",
///   groups = { "adm" },
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct User {
    /// Login name.
    pub name: String,
    /// Whether the user should exist. Defaults to `"present"`. Removing one who is logged
    /// in or has programs running fails.
    #[serde(default)]
    pub ensure: Ensure,
    /// Numeric ID. Changing it also changes the owner of the files in the home directory,
    /// but not of any elsewhere.
    pub uid: Option<u32>,
    /// Primary group, by name. It must exist.
    pub group: Option<String>,
    /// Other groups the user must be in, by name. They must exist. Groups that are not
    /// listed are kept, unless `exact_groups` is set.
    pub groups: Option<Vec<String>>,
    /// Remove the user from groups that are not in `groups`.
    #[serde(default)]
    pub exact_groups: bool,
    /// Full name or description.
    pub comment: Option<String>,
    /// Home directory. Changing it does not move the files.
    pub home: Option<String>,
    /// Login shell, such as `"/bin/bash"`. It must exist.
    pub shell: Option<String>,
    /// Hash of the password, such as from `openssl passwd -6`, never the password itself.
    /// `"!"` stops logins with a password. A hash can be guessed at by whoever reads it, so
    /// encrypt it with `caravel secrets`. It is not shown on screen or in reports.
    pub password: Option<String>,
    /// Pick the ID from the range for system users, meant for services. Only used when
    /// creating the user.
    #[serde(default)]
    pub system: bool,
    /// Whether to create the home directory with a new user. Defaults to `true`, or
    /// `false` with `system`.
    pub create_home: Option<bool>,
    /// With `ensure = "absent"`, delete the home directory and mail too. They are kept
    /// otherwise.
    #[serde(default)]
    pub remove_home: bool,
}

/// What a `User` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct UserHandle {
    /// The name as declared.
    name: String,
    /// `"present"` or `"absent"`.
    ensure: String,
    /// Numeric ID.
    uid: Option<u32>,
    /// Primary group.
    group: Option<String>,
    /// Other local groups the user is in.
    groups: Option<Vec<String>>,
    /// Full name or description.
    comment: Option<String>,
    /// Home directory.
    home: Option<String>,
    /// Login shell.
    shell: Option<String>,
    /// Whether it changed, or in check mode would change.
    changed: bool,
}

fn run(program: &str, args: &[String]) -> Result<()> {
    let output = command::run(
        Command::new(program)
            .args(args)
            .env("PATH", PATH)
            .env("LC_ALL", "C"),
        TIMEOUT,
    )?;
    if !output.status.success() {
        bail!("{program} failed ({}): {}", output.status, output.explain());
    }
    Ok(())
}

fn supported(kind: &str) -> Result<()> {
    if !cfg!(target_os = "linux") {
        bail!("{kind} only works on Linux so far");
    }
    Ok(())
}

/// Reject names that the tools would read as an option or that would break their files.
fn check_name(what: &str, name: &str) -> Result<()> {
    let bad = |c: char| c.is_whitespace() || c.is_control() || ":,/".contains(c);
    if name.is_empty() || name.starts_with('-') || name.contains(bad) {
        bail!("{name:?} is not a valid {what} name");
    }
    Ok(())
}

fn find_group(name: &str) -> Result<Option<unistd::Group>> {
    unistd::Group::from_name(name).with_context(|| format!("looking up group {name:?}"))
}

fn find_user(name: &str) -> Result<Option<unistd::User>> {
    unistd::User::from_name(name).with_context(|| format!("looking up user {name:?}"))
}

fn group_name(gid: unistd::Gid) -> Result<String> {
    let group = unistd::Group::from_gid(gid).context("looking up a group")?;
    Ok(group.map_or_else(|| gid.to_string(), |g| g.name))
}

/// The local groups that list `user` as a member.
fn memberships(user: &str) -> Result<BTreeSet<String>> {
    let text = fs::read("/etc/group").context("reading /etc/group")?;
    Ok(member_of(&String::from_utf8_lossy(&text), user))
}

fn member_of(groups: &str, user: &str) -> BTreeSet<String> {
    groups
        .lines()
        .filter_map(|line| {
            let mut fields = line.split(':');
            let name = fields.next()?;
            let members = fields.nth(2)?;
            members
                .split(',')
                .any(|m| m == user)
                .then(|| name.to_string())
        })
        .collect()
}

/// The password hash of a local user; `None` if there is none on record.
fn password_hash(user: &str) -> Result<Option<String>> {
    let shadow = fs::read("/etc/shadow").context("reading /etc/shadow, which needs root")?;
    let shadow = String::from_utf8_lossy(&shadow);
    Ok(shadow.lines().find_map(|line| {
        let mut fields = line.split(':');
        (fields.next() == Some(user)).then(|| fields.next().unwrap_or_default().to_string())
    }))
}

/// Refuse what is not a hash. The value itself must stay out of the error.
fn check_password(password: &str) -> Result<()> {
    let hash = password.trim_start_matches('!');
    let looks_hashed = hash.starts_with('$') && hash.matches('$').count() >= 3;
    let none = hash.is_empty() && !password.is_empty() || password == "*";
    if password.contains(|c: char| c == ':' || c.is_whitespace() || c.is_control())
        || !(looks_hashed || none)
    {
        bail!("password takes a hash, such as from `openssl passwd -6`, not the password itself");
    }
    Ok(())
}

fn text(value: &impl AsRef<std::ffi::OsStr>) -> String {
    value.as_ref().to_string_lossy().into_owned()
}

fn state_of(name: &str, present: bool) -> State {
    let ensure = if present { "present" } else { "absent" };
    State::from_iter([
        ("name".to_string(), json!(name)),
        ("ensure".to_string(), json!(ensure)),
    ])
}

impl Resource for Group {
    const TYPE: &'static str = "Group";
    type Handle = GroupHandle;

    fn name(&self) -> String {
        self.name.clone()
    }

    fn validate(&self) -> Result<()> {
        check_name("group", &self.name)?;
        if self.ensure == Ensure::Absent {
            if self.gid.is_some() || self.system {
                bail!("gid and system are not valid with ensure = \"absent\"");
            }
            if self.name == "root" {
                bail!("the root group cannot be removed");
            }
        }
        Ok(())
    }

    fn check(&self, _ctx: &Context) -> Result<Vec<Change>> {
        supported(Self::TYPE)?;
        let group = find_group(&self.name)?;
        if self.ensure == Ensure::Absent {
            return Ok(match group {
                Some(_) => vec![Change::new("ensure", "present", "absent")],
                None => vec![],
            });
        }
        let mut changes = vec![];
        if group.is_none() {
            changes.push(Change::new("ensure", "absent", "present"));
        }
        let current = group.map(|g| g.gid.as_raw());
        if let Some(gid) = self.gid.filter(|gid| current != Some(*gid)) {
            if let Some(other) = unistd::Group::from_gid(gid.into())? {
                bail!("gid {gid} already belongs to group {:?}", other.name);
            }
            changes.push(Change::new("gid", current, gid));
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, changes: &[Change]) -> Result<State> {
        let mut args = vec![];
        let program = if self.ensure == Ensure::Absent {
            "groupdel"
        } else {
            if let Some(gid) = self.gid {
                args.extend(["--gid".into(), gid.to_string()]);
            }
            if changes.iter().any(|c| c.property == "ensure") {
                if self.system {
                    args.push("--system".into());
                }
                "groupadd"
            } else {
                "groupmod"
            }
        };
        args.extend(["--".into(), self.name.clone()]);
        run(program, &args)?;
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        let group = find_group(&self.name)?;
        let mut state = state_of(&self.name, group.is_some());
        if let Some(group) = group {
            state.insert("gid".into(), json!(group.gid.as_raw()));
            state.insert("members".into(), json!(group.mem));
        }
        Ok(state)
    }
}

impl User {
    /// Add a change if a declared value is not the current one.
    fn compare(
        changes: &mut Vec<Change>,
        property: &'static str,
        current: Option<String>,
        wanted: Option<&String>,
    ) {
        if let Some(wanted) = wanted.filter(|w| current.as_ref() != Some(*w)) {
            changes.push(Change::new(property, current, wanted.as_str()));
        }
    }

    /// Through stdin, as every user can see the arguments of a running program.
    fn set_password(&self, hash: &str) -> Result<()> {
        let output = command::run_with_input(
            Command::new("chpasswd")
                .arg("--encrypted")
                .env("PATH", PATH)
                .env("LC_ALL", "C"),
            &format!("{}:{hash}\n", self.name),
            TIMEOUT,
        )?;
        if !output.status.success() {
            // What it says could quote its input.
            bail!("chpasswd failed ({})", output.status);
        }
        Ok(())
    }

    /// The groups to have after the run if that differs from now, with those of now.
    fn check_groups(
        &self,
        ctx: &Context,
        user: Option<&unistd::User>,
    ) -> Result<Option<(BTreeSet<String>, BTreeSet<String>)>> {
        let Some(groups) = &self.groups else {
            return Ok(None);
        };
        let current = memberships(&self.name)?;
        let primary = match (&self.group, user) {
            (Some(group), _) => Some(group.clone()),
            (None, Some(user)) => Some(group_name(user.gid)?),
            // `useradd` makes or uses the group of the same name.
            (None, None) => Some(self.name.clone()),
        };
        // Being in the primary group already does not need a membership.
        let listed: BTreeSet<String> = groups
            .iter()
            .filter(|g| Some(*g) != primary.as_ref())
            .cloned()
            .collect();
        for group in &listed {
            if find_group(group)?.is_none() && !ctx.may_be_supplied() {
                bail!("group {group:?} does not exist");
            }
        }
        let mut wanted = listed;
        if !self.exact_groups {
            wanted.extend(current.iter().cloned());
        } else if let Some(primary) = primary.filter(|p| current.contains(p)) {
            wanted.insert(primary);
        }
        Ok((wanted != current).then_some((current, wanted)))
    }
}

impl Resource for User {
    const TYPE: &'static str = "User";
    type Handle = UserHandle;

    fn name(&self) -> String {
        self.name.clone()
    }

    fn validate(&self) -> Result<()> {
        check_name("user", &self.name)?;
        for group in self.group.iter().chain(self.groups.iter().flatten()) {
            check_name("group", group)?;
        }
        if let Some(password) = &self.password {
            check_password(password)?;
        }
        let breaks = |s: &String| s.contains([':', '\n']);
        if self.comment.as_ref().is_some_and(breaks) {
            bail!("comment must not contain ':' or a new line");
        }
        for (what, path) in [("home", &self.home), ("shell", &self.shell)] {
            if (path.as_ref()).is_some_and(|p| !p.starts_with('/') || breaks(p)) {
                bail!("{what} must be an absolute path without ':'");
            }
        }
        if self.exact_groups && self.groups.is_none() {
            bail!("exact_groups needs groups");
        }
        if self.ensure == Ensure::Present {
            if self.remove_home {
                bail!("remove_home is only valid with ensure = \"absent\"");
            }
            return Ok(());
        }
        if self.uid.is_some()
            || self.group.is_some()
            || self.groups.is_some()
            || self.comment.is_some()
            || self.home.is_some()
            || self.shell.is_some()
            || self.password.is_some()
            || self.system
            || self.create_home.is_some()
        {
            bail!("only remove_home can be set with ensure = \"absent\"");
        }
        if self.name == "root" {
            bail!("root cannot be removed");
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        supported(Self::TYPE)?;
        let user = find_user(&self.name)?;
        if self.ensure == Ensure::Absent {
            let Some(user) = user else {
                return Ok(vec![]);
            };
            let mut changes = vec![Change::new("ensure", "present", "absent")];
            if self.remove_home {
                changes.push(Change::new("home", text(&user.dir), Value::Null));
            }
            return Ok(changes);
        }

        let mut changes = vec![];
        if user.is_none() {
            changes.push(Change::new("ensure", "absent", "present"));
        }
        let current = user.as_ref();
        let uid = current.map(|u| u.uid.as_raw());
        if let Some(wanted) = self.uid.filter(|wanted| uid != Some(*wanted)) {
            if let Some(other) = unistd::User::from_uid(wanted.into())? {
                bail!("uid {wanted} already belongs to user {:?}", other.name);
            }
            changes.push(Change::new("uid", uid, wanted));
        }
        if let Some(group) = &self.group
            && find_group(group)?.is_none()
            && !ctx.may_be_supplied()
        {
            bail!("group {group:?} does not exist");
        }
        let group = current.map(|u| group_name(u.gid)).transpose()?;
        Self::compare(&mut changes, "group", group, self.group.as_ref());
        if let Some((old, new)) = self.check_groups(ctx, current)? {
            changes.push(Change::new("groups", json!(old), json!(new)));
        }
        let comment = current.map(|u| u.gecos.to_string_lossy().into_owned());
        Self::compare(&mut changes, "comment", comment, self.comment.as_ref());
        let home = current.map(|u| text(&u.dir));
        Self::compare(&mut changes, "home", home, self.home.as_ref());
        let shell = current.map(|u| text(&u.shell));
        Self::compare(&mut changes, "shell", shell, self.shell.as_ref());
        // The tools only warn, and nobody could log in.
        if changes.iter().any(|c| c.property == "shell")
            && let Some(shell) = &self.shell
            && !fs::metadata(shell).is_ok_and(|m| m.is_file())
            && !ctx.may_be_supplied()
        {
            bail!("shell {shell} does not exist");
        }
        if let Some(password) = &self.password {
            let current = match current {
                Some(_) => password_hash(&self.name)?,
                None => None,
            };
            if current.as_ref() != Some(password) {
                let old = current.map(|_| SENSITIVE);
                changes.push(Change::new("password", old, SENSITIVE));
            }
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, changes: &[Change]) -> Result<State> {
        let mut args: Vec<String> = vec![];
        if self.ensure == Ensure::Absent {
            if self.remove_home {
                args.push("--remove".into());
            }
            args.extend(["--".into(), self.name.clone()]);
            run("userdel", &args)?;
            return Ok(State::new());
        }

        for change in changes {
            let option = match change.property {
                "uid" => "--uid",
                "group" => "--gid",
                "groups" => "--groups",
                "comment" => "--comment",
                "home" => "--home",
                "shell" => "--shell",
                _ => continue,
            };
            let value = match &change.new {
                Value::String(text) => text.clone(),
                Value::Array(list) => list
                    .iter()
                    .filter_map(Value::as_str)
                    .collect::<Vec<_>>()
                    .join(","),
                other => other.to_string(),
            };
            args.extend([option.into(), value]);
        }
        let create = changes.iter().any(|c| c.property == "ensure");
        let new_password = changes.iter().any(|c| c.property == "password");
        if create {
            if self.system {
                args.push("--system".into());
            }
            // Always said, as the default differs between distributions.
            args.push(if self.create_home.unwrap_or(!self.system) {
                "--create-home".into()
            } else {
                "--no-create-home".into()
            });
            if self.group.is_none() && find_group(&self.name)?.is_some() {
                args.extend(["--gid".into(), self.name.clone()]);
            }
        }
        if create || !args.is_empty() {
            args.extend(["--".into(), self.name.clone()]);
            run(if create { "useradd" } else { "usermod" }, &args)?;
        }
        if let Some(password) = self.password.as_ref().filter(|_| new_password) {
            self.set_password(password)?;
        }
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        let user = find_user(&self.name)?;
        let mut state = state_of(&self.name, user.is_some());
        if let Some(user) = user {
            state.insert("uid".into(), json!(user.uid.as_raw()));
            state.insert("group".into(), json!(group_name(user.gid)?));
            state.insert("groups".into(), json!(memberships(&self.name)?));
            state.insert("comment".into(), json!(user.gecos.to_string_lossy()));
            state.insert("home".into(), json!(text(&user.dir)));
            state.insert("shell".into(), json!(text(&user.shell)));
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_memberships() {
        let groups = "root:x:0:\nadm:x:4:syslog,ann\nann:x:1000:\nanna:x:5:anna\nbad\n";
        assert_eq!(member_of(groups, "ann"), BTreeSet::from(["adm".into()]));
    }

    #[test]
    fn only_hashes_are_accepted() {
        for hash in [
            "$6$salt$abc",
            "$y$j9T$salt$abc",
            "!$6$salt$abc",
            "!",
            "!!",
            "*",
        ] {
            assert!(check_password(hash).is_ok(), "{hash}");
        }
        for plain in ["", "hunter2", "$ecret", "$6$a$b:c", "$6$a$b\n", "pa$$w0rd"] {
            let error = check_password(plain).unwrap_err().to_string();
            assert!(plain.is_empty() || !error.contains(plain), "{plain}");
        }
    }

    #[test]
    fn names_that_would_mislead_the_tools_are_refused() {
        for name in ["", "-r", "a:b", "a b", "a,b", "a/b", "a\n"] {
            assert!(check_name("user", name).is_err(), "{name:?}");
        }
        for name in ["ann", "_apt", "systemd-network", "Ann.Example", "host$"] {
            assert!(check_name("user", name).is_ok(), "{name:?}");
        }
    }
}
