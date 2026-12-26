//! Mounted filesystems, and their lines in `/etc/fstab`.

use std::ffi::OsStr;
use std::fs;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use anyhow::{Context as _, Result, bail};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::common::{PATH, check_path, clean, supported};
use super::file::{self, File};
use super::service::systemctl;
use super::{Context, Resource, State};
use crate::command;
use crate::place::Place;
use crate::report::Change;

/// A filesystem mounted on a directory, and its line in `/etc/fstab`.
///
/// The directory must exist: declare a `File` for it first. A new filesystem is mounted before
/// its line is written, so that a wrong one does not stop the system from booting. Add the
/// option `nofail` for one that the system can boot without.
///
/// Only `/etc/fstab` is compared with `options`, not the longer list that `mount` shows. When
/// they change, the filesystem is remounted. When `source` or `type` changes it is unmounted
/// first, which fails if something is using it.
///
/// Every user can read `/etc/fstab`, so a secret here is an error. For a Windows share, use
/// the option `credentials=` with the path of a `File`.
///
/// ```lua
/// caravel.core.File{
///   path = "/srv/data",
///   ensure = "directory",
/// }
/// caravel.core.Mount{
///   path = "/srv/data",
///   source = "UUID=3e6be9de-8139-11d1-9106-a43f08d823a6",
///   type = "ext4",
///   options = { "noatime", "nofail" },
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Mount {
    /// Absolute path of the directory to mount on.
    pub path: PathBuf,
    /// `"mounted"`, the default, is mounted now and at boot. `"unmounted"` is only listed in
    /// `/etc/fstab`; add the option `noauto` to keep it unmounted at boot. `"absent"` is
    /// neither.
    #[serde(default)]
    pub ensure: Ensure,
    /// What to mount, such as `"UUID=..."`, `"/dev/sdb1"` or `"server:/export"`. Required
    /// unless `ensure = "absent"`.
    pub source: Option<String>,
    /// Type of filesystem, such as `"ext4"`, `"xfs"` or `"nfs"`. Required unless
    /// `ensure = "absent"`.
    #[serde(rename = "type")]
    pub kind: Option<String>,
    /// Mount options. If not set, an existing line keeps its own and a new one gets
    /// `defaults`.
    pub options: Option<Vec<String>>,
    /// When to check the filesystem at boot: `1` for the root, `2` for others, `0` for never.
    /// If not set, an existing line keeps its own and a new one gets `0`.
    pub pass: Option<u32>,
}

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Mounted,
    Unmounted,
    Absent,
}

/// What a `Mount` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct MountHandle {
    /// The normalised path.
    path: String,
    /// Whether something is mounted there.
    mounted: bool,
    /// What is mounted, as in `/etc/fstab`; `nil` if it is not listed.
    source: Option<String>,
    /// Type of filesystem, as in `/etc/fstab`.
    #[serde(rename = "type")]
    kind: Option<String>,
    /// The options, as in `/etc/fstab`, with commas between them.
    options: Option<String>,
    /// Whether it changed, or in check mode would change.
    changed: bool,
}

const FSTAB: &str = "/etc/fstab";
const MOUNTINFO: &str = "/proc/self/mountinfo";
/// A network filesystem can take minutes to give up.
const TIMEOUT: Option<Duration> = Some(Duration::from_secs(300));

/// A line of `/etc/fstab`.
#[derive(Debug, Clone, PartialEq)]
struct Entry {
    source: String,
    path: String,
    kind: String,
    options: String,
    dump: String,
    pass: String,
}

type Field = fn(&Entry) -> &String;

/// Undo the octal escapes of `/etc/fstab` and `/proc`, such as `\040` for a space.
fn unescape(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut rest = text;
    while let Some((&first, after)) = rest.split_first() {
        let octal = after.get(..3).filter(|_| first == b'\\');
        let octal = octal.and_then(|d| std::str::from_utf8(d).ok());
        if let Some(byte) = octal.and_then(|d| u8::from_str_radix(d, 8).ok()) {
            out.push(byte);
            rest = &after[3..];
        } else {
            out.push(first);
            rest = after;
        }
    }
    out
}

fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            ' ' | '\t' | '\\' | '#' => out += &format!("\\{:03o}", u32::from(c)),
            _ => out.push(c),
        }
    }
    out
}

impl Entry {
    fn parse(line: &str) -> Option<Self> {
        if line.trim_start().starts_with('#') {
            return None;
        }
        let mut fields = line
            .split_whitespace()
            .map(|f| String::from_utf8_lossy(&unescape(f.as_bytes())).into_owned());
        Some(Self {
            source: fields.next()?,
            path: fields.next()?,
            kind: fields.next()?,
            options: fields.next().unwrap_or_else(|| "defaults".into()),
            dump: fields.next().unwrap_or_else(|| "0".into()),
            pass: fields.next().unwrap_or_else(|| "0".into()),
        })
    }

    fn line(&self) -> String {
        [
            &self.source,
            &self.path,
            &self.kind,
            &self.options,
            &self.dump,
            &self.pass,
        ]
        .map(|f| escape(f))
        .join(" ")
    }

    fn is_at(&self, path: &Path) -> bool {
        self.path.starts_with('/') && clean(Path::new(&self.path)) == path
    }
}

/// The only entry for `path`.
fn find(fstab: &str, path: &Path) -> Result<Option<Entry>> {
    let mut found = fstab
        .lines()
        .filter_map(Entry::parse)
        .filter(|e| e.is_at(path));
    let first = found.next();
    if found.next().is_some() {
        bail!("{FSTAB} has several lines for {}", path.display());
    }
    Ok(first)
}

/// `/etc/fstab` with the entry for `path` replaced, added or removed. Other lines stay as
/// they are.
fn edited(fstab: &str, path: &Path, entry: Option<&Entry>) -> String {
    let mut new = String::with_capacity(fstab.len() + 100);
    let mut entry = entry.map(|e| e.line() + "\n");
    for line in fstab.split_inclusive('\n') {
        if Entry::parse(line).is_some_and(|e| e.is_at(path)) {
            new += &entry.take().unwrap_or_default();
        } else {
            new += line;
        }
    }
    if let Some(line) = entry {
        if !new.is_empty() && !new.ends_with('\n') {
            new.push('\n');
        }
        new += &line;
    }
    new
}

fn read_fstab() -> Result<String> {
    let Some((_, bytes)) = Place::find(Path::new(FSTAB))?.read()? else {
        return Ok(String::new());
    };
    String::from_utf8(bytes).with_context(|| format!("{FSTAB} is not UTF-8"))
}

fn write_fstab(ctx: &Context, text: String) -> Result<()> {
    let file = File {
        path: FSTAB.into(),
        content: Some(text),
        ..File::default()
    };
    file.converge(&ctx.quiet())?;
    // systemd makes a unit of each line, and would otherwise go on using the old ones.
    if Path::new("/run/systemd/system").is_dir() {
        systemctl(&["daemon-reload"])?;
    }
    Ok(())
}

/// Whether `mountinfo` lists something on `path`, which must be without links.
fn lists(mountinfo: &[u8], path: &Path) -> bool {
    mountinfo.split(|b| *b == b'\n').any(|line| {
        let on = line.split(|b| *b == b' ').nth(4);
        on.is_some_and(|p| unescape(p) == path.as_os_str().as_bytes())
    })
}

/// Something mounted in the directory `path`, if anything. Knows of none without `/proc`.
pub(super) fn below(path: &Path) -> Result<Option<PathBuf>> {
    if !Path::new(MOUNTINFO).exists() {
        return Ok(None);
    }
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mountinfo = fs::read(MOUNTINFO).with_context(|| format!("reading {MOUNTINFO}"))?;
    Ok(mountinfo.split(|b| *b == b'\n').find_map(|line| {
        let on = unescape(line.split(|b| *b == b' ').nth(4)?);
        let on = Path::new(OsStr::from_bytes(&on));
        (on != real && on.starts_with(&real)).then(|| on.to_path_buf())
    }))
}

fn is_mounted(path: &Path) -> Result<bool> {
    let real = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mountinfo = fs::read(MOUNTINFO).with_context(|| format!("reading {MOUNTINFO}"))?;
    Ok(lists(&mountinfo, &real))
}

fn tool(program: &str) -> Command {
    let mut command = Command::new(program);
    command.env("PATH", PATH).env("LC_ALL", "C");
    command
}

fn unmount(path: &Path) -> Result<()> {
    // There can be several on top of each other.
    while is_mounted(path)? {
        command::run_ok(tool("umount").arg("--").arg(path), TIMEOUT)?;
    }
    Ok(())
}

fn mount(entry: &Entry, path: &Path, remount: bool) -> Result<()> {
    let options = match remount {
        true => format!("remount,{}", entry.options),
        false => entry.options.clone(),
    };
    let mut mount = tool("mount");
    mount.args(["-t", &entry.kind, "-o", &options, "--", &entry.source]);
    command::run_ok(mount.arg(path), TIMEOUT)?;
    if !is_mounted(path)? {
        bail!(
            "mount succeeded, but nothing is mounted on {}; with the option nofail, it ignores \
             that {} is missing",
            path.display(),
            entry.source
        );
    }
    Ok(())
}

/// Whether what is mounted on `path` comes from `source`, which can be a UUID or a label.
fn is_from(path: &Path, source: &str) -> Result<bool> {
    let mut find = tool("findmnt");
    find.args(["--noheadings", "--source", source, "--mountpoint"]);
    Ok(command::run(find.arg(path), TIMEOUT)?.status.success())
}

impl Mount {
    /// The entry as it should be, given the current one.
    fn entry(&self, current: Option<&Entry>) -> Result<Option<Entry>> {
        if self.ensure == Ensure::Absent {
            return Ok(None);
        }
        let keep = |field: Field, default: &str| {
            current.map_or_else(|| default.to_string(), |e| field(e).clone())
        };
        Ok(Some(Entry {
            source: self.source.clone().context("source is required")?,
            path: clean(&self.path).display().to_string(),
            kind: self.kind.clone().context("type is required")?,
            options: match &self.options {
                Some(options) => options.join(","),
                None => keep(|e| &e.options, "defaults"),
            },
            dump: keep(|e| &e.dump, "0"),
            pass: match self.pass {
                Some(pass) => pass.to_string(),
                None => keep(|e| &e.pass, "0"),
            },
        }))
    }
}

impl Resource for Mount {
    const TYPE: &'static str = "Mount";
    type Handle = MountHandle;

    fn name(&self) -> String {
        clean(&self.path).display().to_string()
    }

    fn validate(&self) -> Result<()> {
        check_path(&self.path)?;
        let path = self.path.to_str().context("path must be UTF-8")?;
        if self.ensure != Ensure::Mounted && clean(&self.path) == Path::new("/") {
            bail!("the root filesystem cannot be unmounted");
        }
        if self.ensure == Ensure::Absent {
            if self.source.is_some()
                || self.kind.is_some()
                || self.options.is_some()
                || self.pass.is_some()
            {
                bail!("only path can be set with ensure = \"absent\"");
            }
            return Ok(());
        }
        let source = self.source.as_deref().context("source is required")?;
        let kind = self.kind.as_deref().context("type is required")?;
        let options = self.options.as_deref().unwrap_or_default();
        if self.options.is_some() && options.is_empty() {
            bail!("options must not be empty; use {{\"defaults\"}}");
        }
        let given = [("path", path), ("source", source), ("type", kind)];
        let options = options.iter().map(|o| ("options", o.as_str()));
        for (what, value) in given.into_iter().chain(options) {
            if value.is_empty() || value.contains(|c: char| c.is_control()) {
                bail!("{what} must not be empty or contain control characters");
            }
        }
        Ok(())
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        supported(Self::TYPE)?;
        if ctx.secret {
            bail!(
                "every user can read {FSTAB}, so it must not hold a secret; put it in a File, \
                 such as for the option credentials="
            );
        }
        let path = clean(&self.path);
        let there = Place::find(&path)?.lstat()?;
        if there.as_ref().is_some_and(fs::Metadata::is_symlink) {
            bail!("{} is a link; use the path it leads to", path.display());
        }
        let fstab = read_fstab()?;
        let current = find(&fstab, &path)?;
        let mounted = is_mounted(&path)?;
        let wanted = self.entry(current.as_ref())?;

        if self.ensure == Ensure::Mounted {
            if there.is_none() && !ctx.may_be_supplied() {
                bail!("{} does not exist; declare a File first", path.display());
            }
            if let (Some(wanted), None, true) = (&wanted, &current, mounted)
                && !is_from(&path, &wanted.source)?
            {
                bail!(
                    "something other than {} is mounted on {}, and is not in {FSTAB}; unmount \
                     it first",
                    wanted.source,
                    path.display()
                );
            }
        }

        let mut changes = Vec::new();
        let now = match (&current, mounted) {
            (Some(_), true) => "mounted",
            (Some(_), false) => "unmounted",
            (None, true) => "mounted, but not in /etc/fstab",
            (None, false) => "absent",
        };
        let ensure = match self.ensure {
            Ensure::Mounted => "mounted",
            Ensure::Unmounted => "unmounted",
            Ensure::Absent => "absent",
        };
        if now != ensure {
            changes.push(Change::new("ensure", now, ensure));
        }
        if let Some(wanted) = &wanted {
            let fields: [(_, Field); 4] = [
                ("source", |e| &e.source),
                ("type", |e| &e.kind),
                ("options", |e| &e.options),
                ("pass", |e| &e.pass),
            ];
            for (property, field) in fields {
                let old = current.as_ref().map(field);
                if old != Some(field(wanted)) {
                    let old = old.map_or(Value::Null, |o| json!(o));
                    changes.push(Change::new(property, old, field(wanted).as_str()));
                }
            }
        }
        if ctx.diff && current != wanted {
            let new = edited(&fstab, &path, wanted.as_ref());
            file::print_diff(Path::new(FSTAB), fstab.as_bytes(), new.as_bytes());
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<State> {
        let path = clean(&self.path);
        let fstab = read_fstab()?;
        let current = find(&fstab, &path)?;
        let wanted = self.entry(current.as_ref())?;
        let unchanged = |field: Field| match (&current, &wanted) {
            (Some(current), Some(wanted)) => field(current) == field(wanted),
            // Mounted by hand, and found to be from the right source.
            _ => true,
        };

        match &wanted {
            Some(wanted) if self.ensure == Ensure::Mounted => {
                let was_mounted = is_mounted(&path)?;
                let same = unchanged(|e| &e.source) && unchanged(|e| &e.kind);
                if was_mounted && same {
                    if current.is_none() || !unchanged(|e| &e.options) {
                        mount(wanted, &path, true).with_context(|| {
                            format!("remounting with the new options; {FSTAB} is unchanged")
                        })?;
                    }
                } else {
                    unmount(&path)?;
                    if let Err(error) = mount(wanted, &path, false) {
                        if let Some(current) = current.as_ref().filter(|_| was_mounted) {
                            mount(current, &path, false)
                                .context("putting back what was mounted before")
                                .with_context(|| format!("{error:#}"))?;
                        }
                        return Err(error);
                    }
                }
            }
            _ => unmount(&path)?,
        }
        if current != wanted {
            write_fstab(ctx, edited(&fstab, &path, wanted.as_ref()))?;
        }
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        let path = clean(&self.path);
        let entry = find(&read_fstab()?, &path)?;
        let mut state = State::from_iter([
            ("path".to_string(), json!(path)),
            ("mounted".to_string(), json!(is_mounted(&path)?)),
        ]);
        if let Some(entry) = entry {
            state.insert("source".into(), json!(entry.source));
            state.insert("type".into(), json!(entry.kind));
            state.insert("options".into(), json!(entry.options));
        }
        Ok(state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEXT: &str = "# /srv/data /srv/data ext4\n\nUUID=1  /  ext4  errors=remount-ro  0 1\n\
                        /dev/sdb1\t/srv/data/ ext4 noatime 1 2\nUUID=2 none swap sw 0 0\n\
                        tmpfs /a\\040b tmpfs";

    fn parsed(parameters: Value) -> Result<Mount> {
        let mount: Mount = serde_json::from_value(parameters)?;
        mount.validate()?;
        Ok(mount)
    }

    fn apply_to(text: &str, parameters: Value) -> String {
        let mount = parsed(parameters).unwrap();
        let path = clean(&mount.path);
        let current = find(text, &path).unwrap();
        let wanted = mount.entry(current.as_ref()).unwrap();
        let new = edited(text, &path, wanted.as_ref());
        // Doing it again finds nothing to change.
        assert_eq!(find(&new, &path).unwrap(), wanted);
        new
    }

    #[test]
    fn edits_only_its_own_line() {
        let changed = json!({ "path": "/srv/data", "source": "UUID=3", "type": "xfs" });
        let expected = TEXT.replace(
            "/dev/sdb1\t/srv/data/ ext4 noatime 1 2",
            "UUID=3 /srv/data xfs noatime 1 2",
        );
        assert_eq!(apply_to(TEXT, changed), expected);

        let gone = json!({ "path": "/srv/data", "ensure": "absent" });
        let expected = TEXT.replace("/dev/sdb1\t/srv/data/ ext4 noatime 1 2\n", "");
        assert_eq!(apply_to(TEXT, gone), expected);

        let new = json!({ "path": "/b c", "source": "//h/a#b", "type": "cifs",
                          "options": ["ro", "nofail"], "pass": 2 });
        let expected = format!("{TEXT}\n//h/a\\043b /b\\040c cifs ro,nofail 0 2\n");
        assert_eq!(apply_to(TEXT, new), expected);
        let new = json!({ "path": "/b", "source": "x", "type": "tmpfs" });
        assert_eq!(apply_to("", new), "x /b tmpfs defaults 0 0\n");
    }

    #[test]
    fn several_lines_for_a_path_are_an_error() {
        assert!(find("a /x ext4\nb /x/ ext4\n", Path::new("/x")).is_err());
    }

    #[test]
    fn finds_mounts() {
        let info = b"62 107 0:49 / /a\\040b rw - tmpfs tmpfs rw\n63 1 0:5 / /c rw - x y rw\n";
        assert!(lists(info, Path::new("/a b")));
        assert!(lists(info, Path::new("/c")));
        assert!(!lists(info, Path::new("/a")));
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        let valid = json!({ "path": "/x", "source": "a", "type": "b" });
        assert!(parsed(valid.clone()).is_ok());
        for (key, value) in [
            ("path", json!("x")),
            ("path", json!("/x/../y")),
            ("source", Value::Null),
            ("source", json!("a\nb")),
            ("type", Value::Null),
            ("type", json!("")),
            ("options", json!([])),
            ("options", json!([""])),
            ("ensure", json!("absent")),
        ] {
            let mut all = valid.clone();
            all[key] = value.clone();
            assert!(parsed(all).is_err(), "{key} = {value}");
        }
        assert!(parsed(json!({ "path": "/", "ensure": "absent" })).is_err());
    }
}
