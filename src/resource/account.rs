//! Local users and groups, through the `useradd` family of tools.

use std::collections::BTreeSet;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use nix::unistd;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use time::macros::format_description;
use time::{Date, OffsetDateTime};

use super::common::{
    Ensure, SENSITIVE, ensure_of, find_group, find_user, need_group, supported, tool,
};
use super::{Context, Resource};
use crate::command;
use crate::report::Change;

/// Deleting a large home directory takes a while.
const TIMEOUT: Option<Duration> = Some(Duration::from_secs(600));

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
#[derive(Serialize, JsonSchema)]
pub struct GroupHandle {
    /// The name as declared.
    name: String,
    /// `"present"` or `"absent"`.
    ensure: String,
    /// Numeric ID.
    gid: Option<u32>,
    /// Users who are members, leaving out those whose primary group it is.
    members: Option<Vec<String>>,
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
///   name    = "blackbeard",
///   comment = "Blackbeard Example",
///   shell   = "/bin/bash",
///   groups  = { "adm" },
/// }
/// ```
///
/// Somebody who has left can keep the account, for the files that belong to it, without being able to log in:
///
/// ```lua
/// caravel.core.User{
///   name   = "calico",
///   locked = true,
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct User {
    /// Login name.
    pub name: String,
    /// Whether the user should exist. Defaults to `"present"`. Removing one who is logged
    /// in or has programs running fails. The system removes the group of the same name with it, if nobody
    /// else is in it.
    #[serde(default)]
    pub ensure: Ensure,
    /// Numeric ID. Changing it also changes the owner of the files in the home directory,
    /// but not of any elsewhere. With `home` in the same step, that is the new directory. It fails while
    /// the user has programs running.
    pub uid: Option<u32>,
    /// The user's one primary group, by name. New files that the user makes belong to it. It must exist. For all other groups, use
    /// `groups`.
    pub group: Option<String>,
    /// Groups that the user is in besides the primary one, by name, such as `{ "sudo", "docker" }`. They must exist. Groups that are not
    /// listed are kept, unless `exact_groups` is set.
    pub groups: Option<Vec<String>>,
    /// Remove the user from groups that are not in `groups`.
    #[serde(default)]
    pub exact_groups: bool,
    /// Full name or description.
    pub comment: Option<String>,
    /// Home directory. Changing it on an existing user neither moves the files nor makes the new directory, so declare
    /// that with a `File`. It fails while the user has programs running.
    /// On RHEL 8, the directory it is in must exist.
    pub home: Option<String>,
    /// Login shell, such as `"/bin/bash"`. It must exist.
    pub shell: Option<String>,
    /// Hash of the password, such as from `openssl passwd -6`, never the password itself.
    /// `"!"` stops logins with a password. A hash can be guessed at by whoever reads it, so
    /// encrypt it with `caravel secrets`. It is not shown on screen or in reports. A lock that someone sets
    /// with `usermod -L` is a change of the hash, so the next run takes it away.
    pub password: Option<String>,
    /// The first day on which the user can no longer log in, such as `"2027-06-30"`, or `"never"`. It counts for
    /// every way to log in, also with an SSH key. Only an sshd with `UsePAM no`, which no supported system has by
    /// default, still lets the user in on that day. Sessions that are open stay open.
    pub expires: Option<String>,
    /// Lock the account, so that nobody can log in to it, also not with an SSH key, which a lock of the password
    /// with `usermod -L` does not stop. The user's cron jobs stop too. Sessions and programs that are running go on. The password and the keys stay as
    /// they are, so with `false` they work again, until `expires` if that is set. The lock is an end date
    /// in 1970, as `usermod --expiredate 1` sets it.
    pub locked: Option<bool>,
    /// Pick the ID from the range for system users, meant for services. Only used when
    /// creating the user.
    #[serde(default)]
    pub system: bool,
    /// Whether to create the home directory with a new user. Defaults to `true`, or
    /// `false` with `system`. A directory that is there already is left as it is, whoever owns it.
    pub create_home: Option<bool>,
    /// With `ensure = "absent"`, delete the home directory with everything in it, and the mail. They are
    /// kept otherwise. It is an error if the directory is a link or belongs to someone else.
    #[serde(default)]
    pub remove_home: bool,
}

/// What a `User` declaration returns.
#[derive(Serialize, JsonSchema, Default)]
pub struct UserHandle {
    /// The name as declared.
    name: String,
    /// `"present"` or `"absent"`.
    ensure: String,
    /// Numeric ID.
    uid: Option<u32>,
    /// Numeric ID of the primary group.
    gid: Option<u32>,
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
    /// The first day on which the user can no longer log in, or `"never"`. `nil` without root, and while it is locked.
    expires: Option<String>,
    /// Whether the account is locked, as `locked` does it. `nil` without root.
    locked: Option<bool>,
}

fn run(program: &str, args: &[String]) -> Result<()> {
    // Stopped halfway, `useradd` leaves an account without all of its home, which looks complete.
    command::to_the_end(|| command::run_ok(tool(program).args(args), TIMEOUT)).map(|_| ())
}

/// The group `name` for the options of the tools, which take a number for an ID, also if there is a group
/// that is called that.
fn group_option(name: &str) -> Result<String> {
    match name.bytes().all(|b| b.is_ascii_digit()) {
        true => Ok(need_group(name)?.gid.to_string()),
        false => Ok(name.to_string()),
    }
}

/// Without a slash at the end, which some versions of the tools drop.
fn trimmed(home: &str) -> String {
    match home.trim_end_matches('/') {
        "" => "/".into(),
        home => home.into(),
    }
}

/// The second field of the line of `user` in the text of `/etc/passwd` or `/etc/shadow`.
fn password_field(text: &str, user: &str) -> Option<String> {
    text.lines().find_map(|line| {
        let mut fields = line.split(':');
        (fields.next() == Some(user)).then(|| fields.next().unwrap_or_default().to_string())
    })
}

/// Reject names that the tools would read as an option or that would break their files.
fn check_name(what: &str, name: &str) -> Result<()> {
    let bad = |c: char| c.is_whitespace() || c.is_control() || ":,/".contains(c);
    if name.is_empty() || name.starts_with('-') || name.contains(bad) {
        bail!("{name:?} is not a valid {what} name");
    }
    Ok(())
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
    Ok(password_field(&String::from_utf8_lossy(&shadow), user))
}

/// A day as `/etc/shadow` has it: how many days after the first of 1970. Nothing is never.
type Day = Option<i64>;

/// The end date of a locked account: 1970-01-02. The tools advise against 0, which some programs read as never.
const LOCKED: Day = Some(1);

fn is_locked(day: Day) -> bool {
    matches!(day, Some(0 | 1))
}

fn epoch() -> Date {
    OffsetDateTime::UNIX_EPOCH.date()
}

/// `"2027-06-30"` or `"never"`.
fn read_day(text: &str) -> Result<Day> {
    if text == "never" {
        return Ok(None);
    }
    let date = Date::parse(text, format_description!("[year]-[month]-[day]"));
    let days = date.map(|date| (date - epoch()).whole_days()).ok();
    match days.filter(|days| *days > 1) {
        Some(days) => Ok(Some(days)),
        None => bail!("expires must be a date such as \"2027-06-30\", or \"never\", not {text:?}"),
    }
}

fn show_day(day: Day) -> String {
    let Some(days) = day else {
        return "never".into();
    };
    // `/etc/shadow` can hold any number, and calendars end.
    let after = i32::try_from(days)
        .ok()
        .map(|days| time::Duration::days(days.into()));
    match after.and_then(|after| epoch().checked_add(after)) {
        Some(date) => date.to_string(),
        None => format!("day {days}"),
    }
}

/// The end date in the line of `user` in the text of `/etc/shadow`; `None` if there is no line.
fn end_day(shadow: &str, user: &str) -> Option<Day> {
    let mut lines = shadow.lines().map(|line| line.split(':'));
    let mut line = lines.find(|line| line.clone().next() == Some(user))?;
    Some(
        line.nth(7)
            .and_then(|day| day.parse().ok())
            .filter(|day| *day >= 0),
    )
}

fn account_end(user: &str) -> Result<Option<Day>> {
    let shadow = fs::read("/etc/shadow").context("reading /etc/shadow, which needs root")?;
    Ok(end_day(&String::from_utf8_lossy(&shadow), user))
}

/// Refuse an account whose hash `chpasswd` would not put in `/etc/shadow`.
fn need_shadow(user: &str) -> Result<()> {
    let passwd = fs::read("/etc/passwd").context("reading /etc/passwd")?;
    match password_field(&String::from_utf8_lossy(&passwd), user).as_deref() {
        Some("x") => Ok(()),
        Some(_) => bail!(
            "{user} has no line in /etc/shadow, so the hash would go to /etc/passwd, which every user \
             can read; run pwconv first"
        ),
        None => bail!("{user} is not a local user, so its password cannot be set here"),
    }
}

/// A user in `/etc/passwd` whose primary group this is.
fn user_with_group(gid: u32) -> Result<Option<String>> {
    let passwd = fs::read("/etc/passwd").context("reading /etc/passwd")?;
    let passwd = String::from_utf8_lossy(&passwd);
    Ok(first_with_group(&passwd, gid).map(String::from))
}

fn first_with_group(passwd: &str, gid: u32) -> Option<&str> {
    passwd.lines().find_map(|line| {
        let mut fields = line.split(':');
        let name = fields.next()?;
        (fields.nth(2)?.parse() == Ok(gid)).then_some(name)
    })
}

/// Whether the user is in `/etc/passwd`, and not from LDAP or another service.
fn is_local(user: &str) -> Result<bool> {
    let passwd = fs::read("/etc/passwd").context("reading /etc/passwd")?;
    Ok(password_field(&String::from_utf8_lossy(&passwd), user).is_some())
}

/// The tools only change local users.
fn need_local(user: &str) -> Result<()> {
    if !is_local(user)? {
        bail!(
            "{user} is not a local user, but one from a service such as LDAP, so it has to be changed there"
        );
    }
    Ok(())
}

/// Refuse a home that `userdel` leaves, as it only says so once: the user is gone by then.
fn check_home_goes(user: &unistd::User) -> Result<()> {
    let Ok(meta) = fs::symlink_metadata(&user.dir) else {
        return Ok(());
    };
    if meta.is_symlink() || meta.uid() != user.uid.as_raw() {
        bail!(
            "{} is a link or belongs to someone else, so it is not deleted with {}; leave out \
             remove_home, and delete it with a File if it has to go",
            user.dir.display(),
            user.name
        );
    }
    Ok(())
}

/// Refuse what is not a hash. The value itself must stay out of the error.
fn check_password(password: &str) -> Result<()> {
    if password.len() > 1000 {
        bail!("password is longer than any hash");
    }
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

impl Resource for Group {
    const TYPE: &'static str = "Group";
    const NAMED_BY: &'static [&'static str] = &["name"];
    fn get_with() -> Option<Value> {
        Some(json!({}))
    }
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

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        supported(Self::TYPE)?;
        let group = find_group(&self.name)?;
        if self.ensure == Ensure::Absent {
            let Some(group) = group else {
                return Ok(vec![]);
            };
            // `groupdel` refuses this. An earlier step can remove the user, or give it another group.
            if let Some(user) = user_with_group(group.gid.as_raw())?
                && !ctx.may_be_supplied()
            {
                bail!(
                    "it is the primary group of the user {user:?}; remove that user first, or give it another group"
                );
            }
            return Ok(vec![Change::new("ensure", "present", "absent")]);
        }
        let mut changes = vec![];
        if group.is_none() {
            changes.push(Change::new("ensure", "absent", "present"));
        }
        let current = group.map(|g| g.gid.as_raw());
        if let Some(gid) = self.gid.filter(|gid| current != Some(*gid)) {
            // An earlier step can free it.
            if let Some(other) = unistd::Group::from_gid(gid.into())?
                && !ctx.may_be_supplied()
            {
                bail!("gid {gid} already belongs to group {:?}", other.name);
            }
            changes.push(Change::new("gid", current, gid));
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, changes: &[Change]) -> Result<()> {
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
        Ok(())
    }

    fn stays(property: &str, _change: &Change) -> bool {
        property == "members"
    }

    fn state(&self) -> Result<Self::Handle> {
        let group = find_group(&self.name)?;
        Ok(GroupHandle {
            name: self.name.clone(),
            ensure: ensure_of(group.is_some()),
            gid: group.as_ref().map(|group| group.gid.as_raw()),
            members: group.map(|group| group.mem),
        })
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

    /// What to do about the end date.
    fn check_end(&self, changes: &mut Vec<Change>, exists: bool) -> Result<()> {
        if self.expires.is_none() && self.locked.is_none() {
            return Ok(());
        }
        let current = match exists {
            true => account_end(&self.name)?,
            false => Some(None),
        };
        let Some(current) = current else {
            bail!(
                "{} has no line in /etc/shadow, which is where a lock and an end date are kept; run pwconv first",
                self.name
            );
        };
        let was_locked = is_locked(current);
        if let Some(locked) = self.locked.filter(|locked| *locked != was_locked) {
            // A new one is not locked, which needs no line.
            changes.push(Change::new("locked", was_locked, locked));
        }
        if self.locked != Some(true)
            && let Some(expires) = &self.expires
        {
            let wanted = read_day(expires)?;
            if wanted != current {
                changes.push(Change::new("expires", show_day(current), show_day(wanted)));
            }
        }
        Ok(())
    }

    /// The end date that `check_end` found a change for, as the tools take it.
    fn end_option(&self, changes: &[Change]) -> Result<Option<String>> {
        // `/etc/default/useradd` can give new users an end date.
        let create = changes.iter().any(|c| c.property == "ensure");
        let declared = self.locked.is_some() || self.expires.is_some();
        let differs = (changes.iter()).any(|c| ["locked", "expires"].contains(&&*c.property));
        if !(differs || create && declared) {
            return Ok(None);
        }
        let day = match (self.locked, &self.expires) {
            (Some(true), _) => LOCKED,
            (_, Some(expires)) => read_day(expires)?,
            _ => None,
        };
        // An empty one is never.
        Ok(Some(day.map_or(String::new(), |day| day.to_string())))
    }

    /// Through stdin, as every user can see the arguments of a running program.
    fn set_password(&self, hash: &str) -> Result<()> {
        let output = command::run_with_input(
            tool("chpasswd").arg("--encrypted"),
            &format!("{}:{hash}\n", self.name),
            TIMEOUT,
        )?;
        if !output.status.success() {
            // What it says could quote its input.
            bail!("chpasswd failed ({})", output.status);
        }
        Ok(())
    }

    /// An old user of this name can have left memberships, which the new one gets.
    fn warn_of_old_groups(&self, ctx: &Context) -> Result<()> {
        if self.exact_groups {
            return Ok(());
        }
        let mut left = memberships(&self.name)?;
        left.retain(|group| {
            !self.groups.iter().flatten().any(|g| g == group) && Some(group) != self.group.as_ref()
        });
        if !left.is_empty() {
            ctx.warn(format!(
                "the new user {} gets the groups that an old user of that name was in: {}; to prevent that, list \
                 its groups and set exact_groups = true",
                self.name,
                Vec::from_iter(left).join(", ")
            ));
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
            ctx.need(need_group(group))?;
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
    const NAMED_BY: &'static [&'static str] = &["name"];
    fn get_with() -> Option<Value> {
        Some(json!({}))
    }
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
        if let Some(expires) = &self.expires {
            read_day(expires)?;
        }
        if self.name == "root" && self.locked == Some(true) {
            bail!("root cannot be locked, as cron and others then refuse to work for it");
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
            || self.expires.is_some()
            || self.locked.is_some()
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
            need_local(&self.name)?;
            let mut changes = vec![Change::new("ensure", "present", "absent")];
            if self.remove_home {
                check_home_goes(&user)?;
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
            if let Some(other) = unistd::User::from_uid(wanted.into())?
                && !ctx.may_be_supplied()
            {
                bail!("uid {wanted} already belongs to user {:?}", other.name);
            }
            changes.push(Change::new("uid", uid, wanted));
        }
        if let Some(group) = &self.group {
            ctx.need(need_group(group))?;
        }
        let group = current.map(|u| group_name(u.gid)).transpose()?;
        Self::compare(&mut changes, "group", group, self.group.as_ref());
        if let Some((old, new)) = self.check_groups(ctx, current)? {
            changes.push(Change::new("groups", json!(old), json!(new)));
        }
        let comment = current.map(|u| u.gecos.to_string_lossy().into_owned());
        Self::compare(&mut changes, "comment", comment, self.comment.as_ref());
        let home = current.map(|u| trimmed(&text(&u.dir)));
        let wanted = self.home.as_deref().map(trimmed);
        Self::compare(&mut changes, "home", home, wanted.as_ref());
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
                if current.is_none() && user.is_some() {
                    need_shadow(&self.name)?;
                }
                let old = current.map(|_| SENSITIVE);
                changes.push(Change::new("password", old, SENSITIVE));
            }
        }
        if user.is_some() && (self.expires.is_some() || self.locked.is_some()) {
            need_local(&self.name)?;
        }
        self.check_end(&mut changes, user.is_some())?;
        if user.is_some() && !changes.is_empty() {
            need_local(&self.name)?;
        }
        if user.is_none() {
            self.warn_of_old_groups(ctx)?;
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, changes: &[Change]) -> Result<()> {
        let mut args: Vec<String> = vec![];
        if self.ensure == Ensure::Absent {
            if self.remove_home {
                args.push("--remove".into());
            }
            args.extend(["--".into(), self.name.clone()]);
            run("userdel", &args)?;
            return Ok(());
        }

        for change in changes {
            let option = match &*change.property {
                "uid" => "--uid",
                "group" => "--gid",
                "groups" => "--groups",
                "comment" => "--comment",
                "home" => "--home",
                "shell" => "--shell",
                _ => continue,
            };
            let value = match &change.new {
                Value::String(name) if change.property == "group" => group_option(name)?,
                Value::String(text) => text.clone(),
                Value::Array(list) => list
                    .iter()
                    .filter_map(Value::as_str)
                    .map(group_option)
                    .collect::<Result<Vec<_>>>()?
                    .join(","),
                other => other.to_string(),
            };
            args.extend([option.into(), value]);
        }
        if let Some(end) = self.end_option(changes)? {
            args.extend(["--expiredate".into(), end]);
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
                args.extend(["--gid".into(), group_option(&self.name)?]);
            }
        }
        if create || !args.is_empty() {
            args.extend(["--".into(), self.name.clone()]);
            let result = run(if create { "useradd" } else { "usermod" }, &args);
            if result.is_err() && create && find_user(&self.name)?.is_some() {
                // Such as without its home, because the disk is full. Left like this, it would look complete.
                run("userdel", &["--".into(), self.name.clone()])
                    .context("removing the user that was only made in part")?;
            }
            result?;
        }
        let groups = changes.iter().find(|c| c.property == "groups");
        if let Some(Value::Array(wanted)) = groups.map(|c| &c.new).filter(|_| create) {
            // `useradd` only adds, and an old user of this name can have left some.
            let names = wanted.iter().filter_map(Value::as_str);
            if memberships(&self.name)? != names.clone().map(String::from).collect() {
                let list = names
                    .map(group_option)
                    .collect::<Result<Vec<_>>>()?
                    .join(",");
                run(
                    "usermod",
                    &["--groups".into(), list, "--".into(), self.name.clone()],
                )?;
            }
        }
        if let Some(password) = self.password.as_ref().filter(|_| new_password) {
            self.set_password(password)?;
        }
        Ok(())
    }

    fn stays(property: &str, change: &Change) -> bool {
        match &*change.property {
            "group" => property != "gid",
            // Both are the end date of the account.
            "locked" => property != "expires",
            "expires" => property != "locked",
            _ => true,
        }
    }

    fn state(&self) -> Result<Self::Handle> {
        let mut handle = UserHandle {
            name: self.name.clone(),
            ensure: ensure_of(false),
            ..UserHandle::default()
        };
        let Some(user) = find_user(&self.name)? else {
            return Ok(handle);
        };
        handle.ensure = ensure_of(true);
        handle.uid = Some(user.uid.as_raw());
        handle.gid = Some(user.gid.as_raw());
        handle.group = Some(group_name(user.gid)?);
        handle.groups = Some(memberships(&self.name)?.into_iter().collect());
        handle.comment = Some(user.gecos.to_string_lossy().into_owned());
        handle.home = Some(text(&user.dir));
        handle.shell = Some(text(&user.shell));
        // Only root can read it.
        if let Ok(Some(end)) = account_end(&self.name) {
            handle.locked = Some(is_locked(end));
            handle.expires = (!is_locked(end)).then(|| show_day(end));
        }
        Ok(handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_the_user_of_a_primary_group() {
        let passwd = "root:x:0:0:root:/root:/bin/sh\n+\nann:x:10:1000::/:/bin/sh\ncalico:x:1000:1001::/:/bin/sh\n";
        assert_eq!(first_with_group(passwd, 1001), Some("calico"));
        assert_eq!(first_with_group(passwd, 1000), Some("ann"));
        assert_eq!(first_with_group(passwd, 10), None);
    }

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
        assert!(check_password(&"!".repeat(1001)).is_err());
        for plain in ["", "hunter2", "$ecret", "$6$a$b:c", "$6$a$b\n", "pa$$w0rd"] {
            let error = check_password(plain).unwrap_err().to_string();
            assert!(plain.is_empty() || !error.contains(plain), "{plain}");
        }
    }

    #[test]
    fn end_dates() {
        assert_eq!(read_day("2027-06-30").unwrap(), Some(20999));
        assert_eq!(show_day(Some(20999)), "2027-06-30");
        assert_eq!(read_day("never").unwrap(), None);
        for bad in [
            "",
            "2027-6-30",
            "2027-02-29",
            "30.06.2027",
            "1970-01-02",
            "tomorrow",
            "20999",
        ] {
            assert!(read_day(bad).is_err(), "{bad}");
        }
        let shadow = "a:!:1:0:99999:7:::\nb:!:1:0:99999:7::1:\nc:!\n";
        assert_eq!(end_day(shadow, "a"), Some(None));
        assert_eq!(end_day(shadow, "b"), Some(LOCKED));
        assert_eq!(end_day(shadow, "c"), Some(None));
        assert_eq!(end_day(shadow, "d"), None);
        for far in [i64::MAX, i64::from(i32::MAX)] {
            assert_eq!(show_day(Some(far)), format!("day {far}"));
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
