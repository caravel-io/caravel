//! SELinux: the labels of what Caravel makes, and an administrator's own changes to the policy.
//!
//! The policy comes with the system. What an administrator changes is kept apart from it, as local
//! rules. `semanage` takes seconds, so the rules are read from the files that it and `setsebool`
//! write, and it only runs to change them. A resource here always has a local rule, also where the
//! policy says the same already: it is then enough to look at those files.

use std::fs;
use std::io::{ErrorKind, Write as _};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use caravel_devkit::file::{RESTORECON, has_selinux, label};
use nix::unistd::User;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{Ensure, as_user, check_name, check_path, clean, shell_quote, tool};
use super::{Context, Resource};
use crate::command;
use crate::place::Place;
use crate::report::Change;

const KERNEL: &str = "/sys/fs/selinux";
const SEMANAGE: &str = "/usr/sbin/semanage";
/// It compiles the whole policy, which is slow on a small machine.
const POLICY_TIMEOUT: Option<Duration> = Some(Duration::from_secs(600));
const LABEL_TIMEOUT: Option<Duration> = Some(Duration::from_secs(1800));

/// Label the top of a disk that was just mounted, if it never had one, as services cannot get past
/// that. What is mounted read-only has to stay as it is.
pub(super) fn label_new_disk(path: &Path) {
    if type_at(path).is_some_and(|kind| kind == "unlabeled_t") {
        let _ = label(path);
    }
}

/// The type that a path has now, if SELinux is in use.
pub fn type_at(path: &Path) -> Option<String> {
    let context = xattr::get(path, "security.selinux").ok().flatten()?;
    let context = String::from_utf8(context).ok()?;
    has_selinux().then(|| type_of(context.trim_end_matches('\0')).to_string())
}

/// Like [`label`], for a folder with everything in it that belongs to `owner`. It runs as them, so
/// that they cannot have it follow a link to files of others.
pub(super) fn label_all(path: &Path, owner: Option<&User>) -> Result<()> {
    if !has_selinux() {
        return Ok(());
    }
    let mut restorecon = as_user(owner, RESTORECON)?;
    command::run_ok(restorecon.args(["-R", "--"]).arg(path), LABEL_TIMEOUT).map(|_| ())
}

/// Fail where SELinux is not in use.
fn need_selinux(kind: &str) -> Result<()> {
    if !has_selinux() {
        bail!(
            "{kind} needs SELinux, which is not enabled on this system; declare it only where it \
             is, with `if facts.system.selinux ~= \"disabled\" then`"
        );
    }
    Ok(())
}

fn need_semanage() -> Result<()> {
    if !Path::new(SEMANAGE).exists() {
        bail!("this needs semanage; declare the package \"policycoreutils-python-utils\" first");
    }
    Ok(())
}

/// `semanage`, with the encoding that it needs for the names of files.
fn semanage() -> Command {
    let mut command = tool(SEMANAGE);
    command.env("LC_ALL", "C.UTF-8");
    command
}

/// The name of the policy, such as `targeted`.
fn policy() -> String {
    let config = fs::read_to_string("/etc/selinux/config").unwrap_or_default();
    let mut lines = config.lines();
    let name = lines.find_map(|line| line.trim().strip_prefix("SELINUXTYPE="));
    name.unwrap_or("targeted").trim().to_string()
}

/// A file with local rules, which is not there before the first one.
fn read_rules(path: &Path) -> Result<String> {
    match fs::read_to_string(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(String::new()),
        Err(e) if e.kind() == ErrorKind::PermissionDenied => {
            bail!("reading the SELinux rules needs root")
        }
        text => text.with_context(|| format!("reading {}", path.display())),
    }
}

/// The local rules for `what`, such as `ports`.
fn local(what: &str) -> Result<String> {
    let name = format!("{what}.local");
    let store = Path::new("/var/lib/selinux").join(policy()).join("active");
    read_rules(&store.join(name))
}

/// A file with the types of paths. The local one ends in `.local`.
fn file_contexts(ending: &str) -> Result<String> {
    let files = Path::new("/etc/selinux")
        .join(policy())
        .join("contexts/files");
    read_rules(&files.join(format!("file_contexts{ending}")))
}

/// The type in a context such as `system_u:object_r:http_port_t:s0`.
fn type_of(context: &str) -> &str {
    context.trim().split(':').nth(2).unwrap_or(context.trim())
}

fn check_type(kind: &str) -> Result<()> {
    if kind.contains(':') {
        bail!(
            "type must be only the type, such as {:?}, got {kind:?}",
            type_of(kind)
        );
    }
    check_name(kind, "_.").context("type")
}

/// Fail if the policy has no such type. The kernel looks it up when a context is written here.
fn need_type(kind: &str) -> Result<()> {
    let context = format!("system_u:object_r:{kind}:s0");
    match fs::write(Path::new(KERNEL).join("context"), context) {
        Err(e) if e.kind() == ErrorKind::InvalidInput => bail!(
            "the policy of this system has no type {kind:?}; check the name, or install the \
             package it comes with first"
        ),
        result => result.context("asking the kernel for a type"),
    }
}

/// A switch in the SELinux policy.
///
/// The policy that comes with the system has several hundred of these. Each allows something that is
/// not needed everywhere, such as `httpd_can_network_connect` for a web server that passes requests
/// on to another program. `getsebool -a` lists them all.
///
/// The switch changes now and stays that way after a restart, as with `setsebool -P`. A change takes
/// some seconds. See [SELinux](../guide/selinux.md) for how to find out which one you need.
///
/// ```lua
/// caravel.core.SelinuxBoolean{
///   name  = "httpd_can_network_connect",
///   value = true,
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct SelinuxBoolean {
    /// Name of the switch, such as `"httpd_can_network_connect"`.
    pub name: String,
    /// `true` for on, `false` for off.
    pub value: bool,
}

/// What a `SelinuxBoolean` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct SelinuxBooleanHandle {
    /// The name.
    name: String,
    /// Whether it is on now; `nil` if it cannot be read.
    value: Option<bool>,
}

/// What is recorded for a boolean, if anything.
fn recorded(rules: &str, name: &str) -> Option<bool> {
    let mut rules = rules.lines().filter_map(|line| line.split_once('='));
    rules
        .find(|(n, _)| n.trim() == name)
        .map(|(_, value)| value.trim() == "1")
}

impl SelinuxBoolean {
    fn live(&self) -> Result<bool> {
        let path = Path::new(KERNEL).join("booleans").join(&self.name);
        match fs::read_to_string(path) {
            // The value now, and the one after the next commit.
            Ok(text) => Ok(text.starts_with('1')),
            Err(e) if e.kind() == ErrorKind::NotFound => bail!(
                "the policy of this system has no boolean {:?}; `getsebool -a` lists what it has",
                self.name
            ),
            Err(e) => Err(e).with_context(|| format!("reading the boolean {}", self.name)),
        }
    }
}

impl Resource for SelinuxBoolean {
    const TYPE: &'static str = "SelinuxBoolean";
    const NAMED_BY: &'static [&'static str] = &["name"];
    fn get_with() -> Option<Value> {
        Some(json!({ "value": false }))
    }
    type Handle = SelinuxBooleanHandle;

    fn name(&self) -> String {
        self.name.clone()
    }

    fn validate(&self) -> Result<()> {
        check_name(&self.name, "_-")
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        need_selinux(Self::TYPE)?;
        let live = ctx.need(self.live())?;
        let recorded = recorded(&local("booleans")?, &self.name);
        let mut changes = vec![];
        if live != Some(self.value) {
            changes.push(Change::new("value", live, self.value));
        }
        if recorded != Some(self.value) {
            changes.push(Change::new("persistent", recorded, self.value));
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, changes: &[Change]) -> Result<()> {
        let mut setsebool = tool("setsebool");
        // Someone may have changed it only until the next restart. Then this is quick.
        if changes.iter().any(|c| c.property == "persistent") {
            setsebool.arg("-P");
        }
        setsebool.arg(format!("{}={}", self.name, u8::from(self.value)));
        command::to_the_end(|| command::run_ok(&mut setsebool, POLICY_TIMEOUT))?;
        if self.live()? != self.value {
            bail!("setsebool did not change it");
        }
        Ok(())
    }

    fn exists(&self, _state: &super::State) -> Result<bool> {
        need_selinux(Self::TYPE)?;
        self.live().map(|_| true)
    }

    fn state(&self) -> Result<Self::Handle> {
        Ok(SelinuxBooleanHandle {
            name: self.name.clone(),
            value: self.live().ok(),
        })
    }
}

/// The SELinux type of a file, or of a folder with everything in it.
///
/// SELinux decides by the type of a file who may use it. The policy that comes with the system has
/// the right types for the usual places, such as `/var/www`, and Caravel gives them to the files it
/// makes. This is for other places, such as a website in `/srv/site`. See
/// [SELinux](../guide/selinux.md) for how to find the type you need.
///
/// It adds a rule for the path, as `semanage fcontext` does, and changes the files that are there
/// now, as `restorecon` does. Files made later get the type of the folder they are made in. A file
/// that was moved here keeps the type it had, and the next run corrects it. For that, every run looks
/// at all the files.
///
/// Declare it before the files, so that they have the right type from the start. Of two folders
/// inside each other, the rule for the inner one counts there.
///
/// It needs `semanage`, from the package `policycoreutils-python-utils`, and a change takes some
/// seconds. Types that containers use, such as `container_file_t`, are left as they are on files
/// that have one, as `restorecon` does.
///
/// ```lua
/// caravel.core.SelinuxLabel{
///   path = "/srv/site",
///   type = "httpd_sys_content_t",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct SelinuxLabel {
    /// Absolute path of the file or folder. It does not have to exist yet.
    pub path: PathBuf,
    /// Whether there should be a rule. Defaults to `"present"`. `"absent"` removes it, and gives
    /// the files the type that the policy has for them.
    #[serde(default)]
    pub ensure: Ensure,
    /// The type, such as `"httpd_sys_content_t"`. Required unless `ensure = "absent"`.
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

/// What a `SelinuxLabel` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct SelinuxLabelHandle {
    /// The normalized path.
    path: String,
    /// The type in the rule; `nil` if there is none.
    #[serde(rename = "type")]
    kind: Option<String>,
}

/// One type for all of these would stop the system from working.
const TOO_BROAD: [&str; 26] = [
    "/",
    "/bin",
    "/boot",
    "/dev",
    "/etc",
    "/home",
    "/lib",
    "/lib64",
    "/proc",
    "/root",
    "/run",
    "/sbin",
    "/sys",
    "/tmp",
    "/usr",
    "/usr/bin",
    "/usr/lib",
    "/usr/lib64",
    "/usr/local",
    "/usr/sbin",
    "/usr/share",
    "/var",
    "/var/lib",
    "/var/log",
    "/var/run",
    "/var/tmp",
];

/// A rule in `file_contexts.local`.
#[derive(Debug, PartialEq)]
struct FileRule<'a> {
    regex: &'a str,
    /// What kind of file it is for, as in the file: `--` for a regular one. Empty for all.
    only: &'a str,
    context: &'a str,
}

fn file_rules(text: &str) -> Vec<FileRule<'_>> {
    let mut rules = vec![];
    for line in text.lines().filter(|line| !line.starts_with('#')) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        let (regex, only, context) = match fields[..] {
            [regex, context] => (regex, "", context),
            [regex, only, context] => (regex, only, context),
            _ => continue,
        };
        rules.push(FileRule {
            regex,
            only,
            context,
        });
    }
    rules
}

impl FileRule<'_> {
    /// Whether it is for something in the folder `path`.
    fn is_below(&self, path: &Path) -> bool {
        // The part before anything that can match several names.
        let mut fixed = String::new();
        let mut chars = self.regex.chars();
        while let Some(c) = chars.next() {
            match c {
                '\\' => fixed.extend(chars.next()),
                '(' | '[' | '*' | '?' | '+' | '{' | '^' | '$' | '|' => break,
                c => fixed.push(c),
            }
        }
        (path.to_str()).is_some_and(|path| fixed.starts_with(&format!("{path}/")))
    }

    /// The lines for `semanage import` that move it to the end.
    fn moved(&self, base: &str) -> String {
        // Its letters are those of `find`, with `f` for a regular file and `a` for all.
        let only = match self.only.strip_prefix('-') {
            None => "a",
            Some("-") => "f",
            Some(letter) => letter,
        };
        let mut parts = self.context.splitn(4, ':');
        let context = match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(user), Some(_), Some(kind), Some(range)) => {
                format!("-s {user} -t {kind} -r {range}")
            }
            // No type at all.
            _ => format!("-t '{}'", self.context),
        };
        let regex = shell_quote(self.regex);
        let how = add_or_modify(base, self.regex);
        format!("fcontext -d -f {only} {regex}\nfcontext {how} -f {only} {context} {regex}\n")
    }
}

/// How to make a local rule: `semanage` of RHEL 8 does not add one that the policy has as well.
fn add_or_modify(base: &str, regex: &str) -> &'static str {
    match file_rules(base).iter().any(|r| r.regex == regex) {
        true => "-m",
        false => "-a",
    }
}

/// The files at `path` that `restorecon` would change.
fn wrong_labels(path: &Path) -> Result<usize> {
    let mut restorecon = tool(RESTORECON);
    restorecon.args(["-R", "-n", "-v", "--"]).arg(path);
    let output = command::run_ok(&mut restorecon, LABEL_TIMEOUT)?;
    let lines = output.stdout.lines();
    // It also mentions those that it leaves alone.
    Ok(lines.filter(|l| l.starts_with("Would relabel ")).count())
}

/// The type that the rules together give to `path`.
fn effective(path: &Path) -> Result<String> {
    let mut matchpathcon = tool("matchpathcon");
    let output = command::run_ok(matchpathcon.args(["-n", "--"]).arg(path), LABEL_TIMEOUT)?;
    Ok(type_of(&output.stdout).to_string())
}

impl SelinuxLabel {
    fn path(&self) -> PathBuf {
        clean(&self.path)
    }

    fn kind(&self) -> Result<&str> {
        self.kind.as_deref().context("type is required")
    }

    /// The path and everything below it, as `semanage` is told in its own examples.
    fn regex(&self) -> String {
        let mut regex = String::new();
        for c in self.path().to_string_lossy().chars() {
            if r".^$?*+|[](){}\".contains(c) {
                regex.push('\\');
            }
            regex.push(c);
        }
        regex + "(/.*)?"
    }

    fn rule(&self, rules: &str) -> Option<String> {
        let regex = self.regex();
        let rules = file_rules(rules);
        let mut own = rules
            .iter()
            .filter(|r| r.only.is_empty() && r.regex == regex);
        own.next().map(|r| type_of(r.context).to_string())
    }

    /// Whether it exists. The rules are for paths without links, so one with a link would do
    /// nothing.
    fn exists(&self) -> Result<bool> {
        let path = self.path();
        // A link that another user could have made is refused here.
        let there = Place::find(&path)?.lstat()?.is_some();
        for part in path.ancestors() {
            match fs::canonicalize(part) {
                Ok(real) if real != part => {
                    let below = path.strip_prefix(part)?;
                    bail!(
                        "{} is a link, and SELinux goes by the real path; declare {} instead",
                        part.display(),
                        clean(&real.join(below)).display()
                    );
                }
                Ok(_) => break,
                Err(_) => {}
            }
        }
        Ok(there)
    }

    /// Add, replace or remove the rule.
    fn change_rule(&self) -> Result<()> {
        need_semanage()?;
        let rules = file_contexts(".local")?;
        let base = file_contexts("")?;
        let regex = self.regex();
        let word = shell_quote(&regex);
        let mut lines = String::new();
        if self.rule(&rules).is_some() {
            lines += &format!("fcontext -d -f a {word}\n");
        }
        if self.ensure == Ensure::Present {
            let how = add_or_modify(&base, &regex);
            lines += &format!("fcontext {how} -f a -t {} {word}\n", self.kind()?);
            // The last rule that fits wins, so those for what is inside must come after this one.
            for inside in file_rules(&rules) {
                if inside.is_below(&self.path()) {
                    lines += &inside.moved(&base);
                }
            }
        }
        // All of it in one go, as each time takes seconds.
        let mut file = tempfile::NamedTempFile::new()?;
        file.write_all(lines.as_bytes())?;
        let mut import = semanage();
        import.args(["import", "-f"]).arg(file.path());
        let output = command::to_the_end(|| command::run(&mut import, POLICY_TIMEOUT))?;
        if !output.status.success() {
            bail!("semanage failed: {}", output.explain());
        }
        Ok(())
    }
}

impl Resource for SelinuxLabel {
    const TYPE: &'static str = "SelinuxLabel";
    const NAMED_BY: &'static [&'static str] = &["path"];
    fn get_with() -> Option<Value> {
        Some(json!({ "ensure": "absent" }))
    }
    type Handle = SelinuxLabelHandle;

    fn name(&self) -> String {
        self.path().display().to_string()
    }

    fn validate(&self) -> Result<()> {
        check_path(&self.path)?;
        let path = self.path();
        if path
            .to_str()
            .is_none_or(|p| p.contains(char::is_whitespace))
        {
            bail!("path must not have spaces in it, as SELinux rules cannot");
        }
        if TOO_BROAD.iter().any(|p| path == Path::new(p)) {
            bail!(
                "one type for everything in {} would stop the system from working; use the path \
                 of what you need",
                path.display()
            );
        }
        match (self.ensure, &self.kind) {
            (Ensure::Present, _) => check_type(self.kind()?),
            (Ensure::Absent, None) => Ok(()),
            (Ensure::Absent, Some(_)) => bail!("type is not valid with ensure = \"absent\""),
        }
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        need_selinux(Self::TYPE)?;
        let there = self.exists()?;
        let rule = self.rule(&file_contexts(".local")?);
        let mut changes = vec![];
        if self.ensure == Ensure::Absent {
            if rule.is_some() {
                changes.push(Change::new("ensure", "present", "absent"));
                ctx.need(need_semanage())?;
            }
            return Ok(changes);
        }
        let wanted = self.kind()?;
        ctx.need(need_type(wanted))?;
        match rule {
            None => {
                changes.push(Change::new("ensure", "absent", "present"));
                changes.push(Change::new("type", Value::Null, wanted));
            }
            Some(rule) if rule != wanted => {
                changes.push(Change::new("type", rule, wanted));
            }
            // A rule that was added later may count instead.
            Some(_) => {
                let counts = effective(&self.path())?;
                if counts != wanted {
                    changes.push(Change::new("type", counts, wanted));
                }
            }
        }
        if !changes.is_empty() {
            ctx.need(need_semanage())?;
        } else if there {
            let wrong = wrong_labels(&self.path())?;
            if wrong > 0 {
                changes.push(Change::new("relabeled", Value::Null, wrong));
            }
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, changes: &[Change]) -> Result<()> {
        let path = self.path();
        if changes.iter().any(|c| c.property != "relabeled") {
            self.change_rule()?;
            if self.ensure == Ensure::Present {
                let counts = effective(&path)?;
                if counts != self.kind()? {
                    bail!(
                        "the rule was added, but the policy has one of its own for exactly {}, \
                         which counts instead and says {counts}",
                        path.display()
                    );
                }
            }
        }
        if self.exists()? {
            label_all(&path, None)?;
        }
        Ok(())
    }

    fn exists(&self, _state: &super::State) -> Result<bool> {
        need_selinux(Self::TYPE)?;
        Ok(self.rule(&file_contexts(".local")?).is_some())
    }

    fn state(&self) -> Result<Self::Handle> {
        Ok(SelinuxLabelHandle {
            path: self.path().display().to_string(),
            kind: file_contexts(".local").ok().and_then(|r| self.rule(&r)),
        })
    }
}

/// The SELinux type of a network port.
///
/// SELinux decides by the type of a port which services may listen on it, and which may connect to
/// it. A web server may use those with the type `http_port_t`, such as 80, 443 and 8443. This gives
/// another port that type, as `semanage port` does. `semanage port -l` lists the types and ports that
/// there are.
///
/// It does not open the port in a firewall. It needs `semanage`, from the package
/// `policycoreutils-python-utils`, and a change takes some seconds.
///
/// ```lua
/// caravel.core.SelinuxPort{
///   port = 8081,
///   type = "http_port_t",
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct SelinuxPort {
    /// The port, such as `8081`, or a range such as `"8000-8010"`.
    #[schemars(extend("x-luau" = "number | string", "x-type" = "number or string"))]
    pub port: Port,
    /// Protocol. Defaults to `"tcp"`.
    #[serde(default)]
    pub protocol: Protocol,
    /// Whether there should be a rule. Defaults to `"present"`. `"absent"` removes it, so that the
    /// type of the policy counts again.
    #[serde(default)]
    pub ensure: Ensure,
    /// The type, such as `"http_port_t"`. Required unless `ensure = "absent"`.
    #[serde(rename = "type")]
    pub kind: Option<String>,
}

#[derive(Deserialize, JsonSchema, Debug)]
#[serde(untagged)]
pub enum Port {
    Number(f64),
    Range(String),
}

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Protocol {
    #[default]
    Tcp,
    Udp,
    Sctp,
    Dccp,
}

impl Protocol {
    fn name(self) -> &'static str {
        match self {
            Self::Tcp => "tcp",
            Self::Udp => "udp",
            Self::Sctp => "sctp",
            Self::Dccp => "dccp",
        }
    }
}

/// What a `SelinuxPort` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct SelinuxPortHandle {
    /// The port or range, such as `"8081"`.
    port: String,
    /// The protocol.
    protocol: String,
    /// The type in the rule; `nil` if there is none.
    #[serde(rename = "type")]
    kind: Option<String>,
}

/// The first and the last port of `"80"` or `"8000-8010"`.
fn ports(text: &str) -> Option<(u16, u16)> {
    let (first, last) = text.split_once('-').unwrap_or((text, text));
    let (first, last) = (first.trim().parse().ok()?, last.trim().parse().ok()?);
    (1 <= first && first <= last).then_some((first, last))
}

/// The ports and type of each local rule for `protocol`.
fn port_rules(rules: &str, protocol: Protocol) -> Vec<((u16, u16), String)> {
    // Such as `portcon tcp 8000 - 8010 system_u:object_r:http_port_t:s0`.
    let rule = |line: &str| {
        let (which, rest) = line.strip_prefix("portcon ")?.split_once(' ')?;
        let (range, context) = rest.trim().rsplit_once(' ')?;
        (which == protocol.name()).then_some((ports(range)?, type_of(context).to_string()))
    };
    rules.lines().filter_map(rule).collect()
}

fn port_text((first, last): (u16, u16)) -> String {
    match first == last {
        true => first.to_string(),
        false => format!("{first}-{last}"),
    }
}

impl SelinuxPort {
    fn ports(&self) -> Result<(u16, u16)> {
        let text = match &self.port {
            Port::Number(number) => number.to_string(),
            Port::Range(text) => text.clone(),
        };
        ports(&text).with_context(|| {
            format!("port must be from 1 to 65535, or a range such as \"8000-8010\", got {text}")
        })
    }

    fn port_text(&self) -> String {
        self.ports().map(port_text).unwrap_or_default()
    }

    fn rules(&self) -> Result<Vec<((u16, u16), String)>> {
        Ok(port_rules(&local("ports")?, self.protocol))
    }

    fn rule(&self) -> Result<Option<String>> {
        let ports = self.ports()?;
        let mut rules = self.rules()?.into_iter();
        Ok(rules.find(|(p, _)| *p == ports).map(|(_, kind)| kind))
    }

    fn semanage(&self, how: &str) -> Result<command::Output> {
        let mut command = semanage();
        command.args(["port", how, "-p", self.protocol.name()]);
        if self.ensure == Ensure::Present {
            command.args(["-t", self.kind.as_deref().context("type is required")?]);
        }
        command.arg(self.port_text());
        command::to_the_end(|| command::run(&mut command, POLICY_TIMEOUT))
    }
}

impl Resource for SelinuxPort {
    const TYPE: &'static str = "SelinuxPort";
    const NAMED_BY: &'static [&'static str] = &["port", "protocol"];
    fn get_with() -> Option<Value> {
        Some(json!({ "ensure": "absent" }))
    }
    type Handle = SelinuxPortHandle;

    fn name(&self) -> String {
        format!("{}/{}", self.port_text(), self.protocol.name())
    }

    fn validate(&self) -> Result<()> {
        self.ports()?;
        match (self.ensure, &self.kind) {
            (Ensure::Present, Some(kind)) => check_type(kind),
            (Ensure::Present, None) => bail!("type is required"),
            (Ensure::Absent, None) => Ok(()),
            (Ensure::Absent, Some(_)) => bail!("type is not valid with ensure = \"absent\""),
        }
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        need_selinux(Self::TYPE)?;
        let rule = self.rule()?;
        let mut changes = vec![];
        if self.ensure == Ensure::Absent {
            if rule.is_some() {
                changes.push(Change::new("ensure", "present", "absent"));
            }
        } else {
            let wanted = self.kind.as_deref().context("type is required")?;
            ctx.need(need_type(wanted))?;
            let (first, last) = self.ports()?;
            for (other, kind) in self.rules()? {
                let overlaps = other.0 <= last && first <= other.1 && other != (first, last);
                if overlaps && !ctx.may_be_supplied() {
                    let other = port_text(other);
                    let protocol = self.protocol.name();
                    bail!(
                        "there is a rule for {other}/{protocol} already, with the type {kind}, and \
                         rules cannot overlap; remove it with ensure = \"absent\", or with \
                         `semanage port -d -p {protocol} {other}`"
                    );
                }
            }
            match rule {
                None => {
                    changes.push(Change::new("ensure", "absent", "present"));
                    changes.push(Change::new("type", Value::Null, wanted));
                }
                Some(rule) if rule != wanted => changes.push(Change::new("type", rule, wanted)),
                Some(_) => {}
            }
        }
        if !changes.is_empty() {
            ctx.need(need_semanage())?;
        }
        Ok(changes)
    }

    fn apply(&self, _ctx: &Context, _changes: &[Change]) -> Result<()> {
        need_semanage()?;
        let output = match (self.ensure, self.rule()?) {
            (Ensure::Absent, _) => self.semanage("-d")?,
            (Ensure::Present, Some(_)) => self.semanage("-m")?,
            (Ensure::Present, None) => {
                let added = self.semanage("-a")?;
                // RHEL 8 does not add a rule for a port that the policy has one for.
                match added.status.success() {
                    true => added,
                    false => Some(self.semanage("-m")?)
                        .filter(|modified| modified.status.success())
                        .unwrap_or(added),
                }
            }
        };
        if !output.status.success() {
            bail!("semanage failed: {}", output.explain());
        }
        Ok(())
    }

    fn exists(&self, _state: &super::State) -> Result<bool> {
        need_selinux(Self::TYPE)?;
        Ok(self.rule()?.is_some())
    }

    fn state(&self) -> Result<Self::Handle> {
        Ok(SelinuxPortHandle {
            port: self.port_text(),
            protocol: self.protocol.name().into(),
            kind: self.rule().ok().flatten(),
        })
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::super::common::example;
    use super::*;

    const RULES: &str = "# This file is auto-generated by libsemanage\n\n\
        /srv/a/up(/.*)?    system_u:object_r:httpd_sys_rw_content_t:s0\n\
        /srv/a/it's\\.sh    --    system_u:object_r:bin_t:s0:c1,c2\n\
        /srv/a/none -d <<none>>\n\
        /srv/ab(/.*)?    system_u:object_r:var_t:s0\n";

    fn label(parameters: Value) -> Result<SelinuxLabel> {
        example(json!({ "path": "/srv/a" }), parameters)
    }

    fn port(parameters: Value) -> Result<SelinuxPort> {
        example(json!({ "type": "http_port_t" }), parameters)
    }

    #[test]
    fn paths_become_rules() {
        let rule = |path: &str| {
            let label = label(json!({ "path": path, "type": "var_t" }));
            label.unwrap().regex()
        };
        assert_eq!(rule("/srv//a/"), "/srv/a(/.*)?");
        assert_eq!(rule("/srv/a.b+(c)"), r"/srv/a\.b\+\(c\)(/.*)?");
        let up = label(json!({ "path": "/srv/a/up", "type": "var_t" })).unwrap();
        assert_eq!(up.rule(RULES).as_deref(), Some("httpd_sys_rw_content_t"));
        let a = label(json!({ "type": "var_t" })).unwrap();
        assert_eq!(a.rule(RULES), None);
    }

    #[test]
    fn rules_inside_move_to_the_end() {
        let rules = file_rules(RULES);
        assert_eq!(rules.len(), 4);
        let inside: Vec<_> = rules
            .iter()
            .filter(|r| r.is_below(Path::new("/srv/a")))
            .collect();
        assert_eq!(inside.len(), 3);
        assert_eq!(
            inside[0].moved(""),
            "fcontext -d -f a '/srv/a/up(/.*)?'\n\
             fcontext -a -f a -s system_u -t httpd_sys_rw_content_t -r s0 '/srv/a/up(/.*)?'\n"
        );
        let script = inside[1].moved("/srv/a/it's\\.sh -- system_u:object_r:usr_t:s0\n");
        let line = r"fcontext -m -f f -s system_u -t bin_t -r s0:c1,c2 '/srv/a/it'\''s\.sh'";
        assert!(script.ends_with(&format!("{line}\n")), "{script}");
        assert!(inside[2].moved("").contains("-a -f d -t '<<none>>' '"));
    }

    #[test]
    fn port_rules_and_booleans() {
        let rules = "# x\nportcon tcp 8081 system_u:object_r:http_port_t:s0\n\
                     portcon udp 8081 system_u:object_r:dns_port_t:s0\n\
                     portcon tcp 9000 - 9010 system_u:object_r:ssh_port_t:s0\n";
        let tcp = [
            ((8081, 8081), "http_port_t".to_string()),
            ((9000, 9010), "ssh_port_t".to_string()),
        ];
        assert_eq!(port_rules(rules, Protocol::Tcp), tcp);
        assert_eq!(port_rules(rules, Protocol::Udp).len(), 1);
        assert_eq!(port(json!({ "port": 8081 })).unwrap().name(), "8081/tcp");
        let range = port(json!({ "port": "9000 - 9010", "protocol": "udp" }));
        assert_eq!(range.unwrap().name(), "9000-9010/udp");

        let booleans = "# x\nhttpd_can=1\nhttpd_can_not=0\n";
        assert_eq!(recorded(booleans, "httpd_can"), Some(true));
        assert_eq!(recorded(booleans, "httpd_can_not"), Some(false));
        assert_eq!(recorded(booleans, "httpd"), None);
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        for bad in [
            json!({}),
            json!({ "type": "" }),
            json!({ "type": "system_u:object_r:var_t:s0" }),
            json!({ "type": "var t" }),
            json!({ "type": "var_t", "path": "srv" }),
            json!({ "type": "var_t", "path": "/srv/../etc" }),
            json!({ "type": "var_t", "path": "/srv/a b" }),
            json!({ "type": "var_t", "path": "/etc/" }),
            json!({ "type": "var_t", "path": "/" }),
            json!({ "type": "var_t", "ensure": "absent" }),
        ] {
            assert!(label(bad.clone()).is_err(), "{bad}");
        }
        assert!(label(json!({ "ensure": "absent" })).is_ok());
        for bad in [
            json!({}),
            json!({ "port": 0 }),
            json!({ "port": 80.5 }),
            json!({ "port": 65536 }),
            json!({ "port": "http" }),
            json!({ "port": "90-80" }),
            json!({ "port": 80, "protocol": "icmp" }),
            json!({ "port": 80, "ensure": "absent" }),
        ] {
            assert!(port(bad.clone()).is_err(), "{bad}");
        }
        let boolean = |name: &str| {
            example::<SelinuxBoolean>(json!({}), json!({ "name": name, "value": true }))
        };
        assert!(boolean("httpd_enable_cgi").is_ok());
        assert!(boolean("../enforce").is_err());
    }
}
