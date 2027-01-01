//! Mounted filesystems, and their lines in `/etc/fstab`.

use std::ffi::OsString;
use std::fs;
use std::os::unix::ffi::OsStringExt;
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail};
use nix::errno::Errno;
use nix::sys::statvfs::statvfs;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use super::common::{SENSITIVE, check_path, clean, supported, tool};
use super::file::{self, File};
use super::selinux::label_new_disk;
use super::service::systemctl;
use super::{Asked, Context, Resource};
use crate::command;
use crate::place::Place;
use crate::report::Change;
use crate::secrets::SHORTEST;

/// A filesystem mounted on a directory, and its line in `/etc/fstab`.
///
/// The directory must exist: declare a `File` for it first. A new filesystem is mounted before
/// its line is written, so that a wrong one does not stop the system from booting. Add the
/// option `nofail` for one that the system can boot without.
///
/// Only `/etc/fstab` is compared with `options`, not the longer list that `mount` shows. When
/// they change, the filesystem is remounted. When `source` or `type` changes it is unmounted
/// first, which fails if something is using it. Another name for the same disk, such as `UUID=` instead
/// of `/dev/sdb1`, is a change of `source` too. For the root filesystem, both have to be changed by hand.
///
/// Some options only have an effect when the filesystem is mounted anew, and a remount does not refuse
/// all that a mount refuses: `size` and `mode` of `tmpfs` stay when they are taken away, and `data=` of
/// `ext4` or the quotas of `xfs` cannot change while it is mounted. `sb=` of `ext4` and `logdev=` of `xfs`
/// are not tried. A `vfat`, such as `/boot/efi`, is
/// unmounted and mounted again to try its options, unless something is using it.
///
/// Swap and lines with several entries for one path are not supported.
///
/// Every user can read `/etc/fstab`, so a secret here is an error. For a Windows share, use
/// the option `credentials=` with the path of a `File`.
///
/// Where SELinux is on, the top folder of a new disk has no type, and services may not use it.
/// Caravel gives it the type of its path. A filesystem in memory or on the network keeps no types of
/// its own: give all of it one with an option, such as
/// `context=system_u:object_r:httpd_sys_content_t:s0`. See [SELinux](../guide/selinux.md#new-disks).
///
/// ```lua
/// caravel.core.File{
///   path   = "/srv/data",
///   ensure = "directory",
/// }
/// caravel.core.Mount{
///   path    = "/srv/data",
///   source  = "UUID=3e6be9de-8139-11d1-9106-a43f08d823a6",
///   type    = "ext4",
///   options = { "noatime", "nofail" },
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct Mount {
    /// Absolute path of the directory to mount on.
    pub path: PathBuf,
    /// `"mounted"`, the default, is mounted now and at boot. `"unmounted"` is only listed in
    /// `/etc/fstab`, and needs the option `noauto`, which keeps it unmounted at boot, or `nofail`. Nothing has tried such
    /// a line, so without them a mistake in it could stop the system from booting. `"absent"` is
    /// neither, and removes every line for the path.
    #[serde(default)]
    pub ensure: Ensure,
    /// What to mount, such as `"UUID=..."`, `"/dev/sdb1"` or `"server:/export"`. A directory or an image
    /// file, with the option `bind` or `loop`, needs its absolute path. Required unless `ensure = "absent"`.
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
#[derive(Serialize, JsonSchema)]
pub struct MountHandle {
    /// The normalized path.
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
    /// Size of the filesystem that is mounted there, in bytes; `nil` if there is none. As with `free`, a network filesystem
    /// whose server does not answer can hold this up.
    size: Asked<u64>,
    /// What of that users other than root can still fill, in bytes.
    free: Asked<u64>,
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
        let octal = octal.filter(|d| d.iter().all(|b| (b'0'..=b'7').contains(b)));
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
            // In a field that is kept, as declared ones have none.
            c if c.is_ascii_control() => out += &format!("\\{:03o}", u32::from(c)),
            _ => out.push(c),
        }
    }
    out
}

/// The name and the password in an option that holds one.
fn password_in(option: &str) -> Option<(&str, &str)> {
    let (name, password) = option.split_once('=')?;
    ["password", "pass", "password2", "secret"]
        .contains(&name)
        .then_some((name, password))
}

/// The options without the passwords in them, for output and reports.
fn without_passwords(options: &str) -> String {
    let hidden = options.split(',').map(|option| match password_in(option) {
        Some((name, _)) => format!("{name}={SENSITIVE}"),
        None => option.to_string(),
    });
    hidden.collect::<Vec<_>>().join(",")
}

/// What a program printed that was given these options. It can repeat them.
fn hide_passwords(text: &str, options: &str) -> String {
    let mut text = text.replace(options, &without_passwords(options));
    for (name, password) in options.split(',').filter_map(password_in) {
        text = text.replace(
            &format!("{name}={password}"),
            &format!("{name}={SENSITIVE}"),
        );
        // Anything shorter would be found by chance.
        if password.len() >= SHORTEST {
            text = text.replace(password, SENSITIVE);
        }
    }
    text
}

/// What to add to a remount from the options `old` to `new`: it only changes what it names, so a flag that
/// is taken away would stay.
fn opposites(old: &str, new: &str) -> String {
    const FLAGS: [(&str, &str); 7] = [
        ("ro", "rw"),
        ("noexec", "exec"),
        ("nosuid", "suid"),
        ("nodev", "dev"),
        ("noatime", "relatime"),
        ("nodiratime", "diratime"),
        ("sync", "async"),
    ];
    let has = |options: &str, flag: &str| options.split(',').any(|o| o == flag);
    let gone = FLAGS
        .iter()
        .filter(|(flag, _)| has(old, flag) && !has(new, flag));
    // Before the new ones, as the last one counts.
    gone.map(|(_, opposite)| format!("{opposite},")).collect()
}

impl Entry {
    fn parse(line: &str) -> Option<Self> {
        // Only at spaces and tabs, as the system does: names of shares can hold other white space.
        let mut fields = line
            .trim_end_matches(['\n', '\r'])
            .split([' ', '\t'])
            .filter(|f| !f.is_empty())
            .map(|f| String::from_utf8_lossy(&unescape(f.as_bytes())).into_owned());
        let source = fields.next()?;
        if line.trim_start_matches([' ', '\t']).starts_with('#') {
            return None;
        }
        Some(Self {
            source,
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

    /// Whether it is mounted at `path`, also if it says so with a link. `points` is where something is mounted: those
    /// are no links, and to look at one whose server is gone could take for ever.
    fn is_at(&self, path: &Path, points: &[PathBuf]) -> bool {
        if !self.path.starts_with('/') {
            return false;
        }
        let own = clean(Path::new(&self.path));
        own == path
            || !points.contains(&own) && fs::canonicalize(&own).is_ok_and(|real| real == path)
    }

    fn has_option(&self, name: &str) -> bool {
        self.options.split(',').any(|o| o == name)
    }

    fn is_bind(&self) -> bool {
        self.has_option("bind") || self.has_option("rbind")
    }
}

/// The only entry for `path`.
fn find(fstab: &str, path: &Path) -> Result<Option<Entry>> {
    let points = read_mount_points().unwrap_or_default();
    let mut found = fstab
        .lines()
        .filter_map(Entry::parse)
        .filter(|e| e.is_at(path, &points));
    let first = found.next();
    if found.next().is_some() {
        bail!("{FSTAB} has several lines for {}", path.display());
    }
    Ok(first)
}

/// Some entry for `path`, of which there can be several when they are all to go.
fn find_any(fstab: &str, path: &Path) -> Option<Entry> {
    let points = read_mount_points().unwrap_or_default();
    let mut all = fstab.lines().filter_map(Entry::parse);
    all.find(|e| e.is_at(path, &points))
}

/// `/etc/fstab` with the entry for `path` replaced, added or removed. Other lines stay as
/// they are.
fn edited(fstab: &str, path: &Path, entry: Option<&Entry>) -> String {
    let mut new = String::with_capacity(fstab.len() + 100);
    let mut entry = entry.map(|e| e.line() + "\n");
    let points = read_mount_points().unwrap_or_default();
    for line in fstab.split_inclusive('\n') {
        if Entry::parse(line).is_some_and(|e| e.is_at(path, &points)) {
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

/// Where `mountinfo` lists something, without links.
fn mount_points(mountinfo: &[u8]) -> Vec<PathBuf> {
    let fields = |line: &[u8]| line.split(|b| *b == b' ').nth(4).map(unescape);
    let lines = mountinfo.split(|b| *b == b'\n');
    lines
        .filter_map(fields)
        .map(|path| OsString::from_vec(path).into())
        .collect()
}

fn read_mount_points() -> Result<Vec<PathBuf>> {
    let mountinfo = fs::read(MOUNTINFO).with_context(|| format!("reading {MOUNTINFO}"))?;
    Ok(mount_points(&mountinfo))
}

/// `path` as it is in `mountinfo`.
fn without_links(path: &Path) -> PathBuf {
    fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Something mounted in the directory `path`, if anything. Knows of none without `/proc`.
pub(super) fn below(path: &Path) -> Result<Option<PathBuf>> {
    if !Path::new(MOUNTINFO).exists() {
        return Ok(None);
    }
    let real = without_links(path);
    let mut all = read_mount_points()?.into_iter();
    Ok(all.find(|on| *on != real && on.starts_with(&real)))
}

/// Whether something is mounted at `path` itself. Knows of nothing without `/proc`.
pub(super) fn is_at(path: &Path) -> Result<bool> {
    Ok(Path::new(MOUNTINFO).exists() && is_mounted(path)?)
}

fn is_mounted(path: &Path) -> Result<bool> {
    Ok(read_mount_points()?.contains(&without_links(path)))
}

/// How many are mounted at `path`, on top of each other.
fn count(path: &Path) -> Result<usize> {
    let real = without_links(path);
    Ok(read_mount_points()?.iter().filter(|p| **p == real).count())
}

fn unmount(path: &Path) -> Result<()> {
    let mut left = count(path)?;
    while left > 0 {
        command::run_ok(tool("umount").arg("--").arg(path), TIMEOUT)?;
        let now = count(path)?;
        if now >= left {
            bail!("umount succeeded, but {} is still mounted", path.display());
        }
        left = now;
    }
    Ok(())
}

/// The package that `mount` needs for this type, on Debian and on RHEL.
fn helper(kind: &str) -> Option<&'static str> {
    match kind {
        "nfs" | "nfs4" => Some("nfs-common, or nfs-utils on RHEL"),
        "cifs" | "smb3" => Some("cifs-utils"),
        _ => None,
    }
}

/// Mount `entry` at `path`, or with `was`, change the options of what is mounted from those.
fn mount(entry: &Entry, path: &Path, was: Option<&str>) -> Result<()> {
    let options = match was {
        Some(was) => format!(
            "remount,{}{}",
            opposites(was, &entry.options),
            entry.options
        ),
        None => entry.options.clone(),
    };
    // Not by asking where the path leads now, as that is what a user could change meanwhile.
    let real = Place::find(path)?.real();
    let before = read_mount_points()?;
    let mut program = tool("mount");
    // At boot, no other directory is the current one either.
    program.current_dir("/");
    program.args(["-t", &entry.kind, "-o", &options, "--", &entry.source]);
    let output = command::run(program.arg(path), TIMEOUT)?;
    // Not with `run_ok`, whose error has the options as they are.
    let result = match output.status.success() {
        true => Ok(()),
        false => Err(anyhow!(
            "mount -t {} -o {} -- {} {} failed {}",
            entry.kind,
            without_passwords(&options),
            entry.source,
            path.display(),
            hide_passwords(&output.failure(), &options)
        )),
    };
    if let (Err(error), Some(package)) = (&result, helper(&entry.kind))
        && !Path::new(&format!("/sbin/mount.{}", entry.kind)).exists()
    {
        bail!("{error:#}; {:?} needs the package {package}", entry.kind);
    }
    if was.is_some() {
        return result;
    }
    // `mount` follows links, and a user could have put one in a directory of theirs since it was checked.
    let after = read_mount_points()?;
    let times = |all: &[PathBuf], path: &Path| all.iter().filter(|p| *p == path).count();
    if let Err(error) = result {
        // systemd mounts what is in fstab too, and can do so at the same moment, such as when it was still waiting for the
        // disk. Then it is there, but maybe with the options of an earlier line. A bind mount never fails for this reason.
        let is_there = times(&after, &real) > times(&before, &real);
        if is_there && !entry.is_bind() && live_is(&real, entry) {
            return mount(entry, path, Some(""));
        }
        return Err(error);
    }
    let is_new = |p: &&PathBuf| times(&after, p) > times(&before, p);
    // Nothing else mounts in these places at the same moment, or it is not ours to undo.
    let missed = times(&after, &real) <= times(&before, &real);
    if let Some(wrong) = after
        .iter()
        .find(|p| missed && is_new(p) && live_is(p, entry))
    {
        command::run_ok(tool("umount").arg("--").arg(wrong), TIMEOUT)?;
        bail!(
            "{} was replaced by a link to {} while it was mounted; nothing is mounted now",
            path.display(),
            wrong.display()
        );
    }
    if missed {
        bail!(
            "mount succeeded, but nothing is mounted on {}; with the option nofail, it ignores \
             that {} is missing",
            path.display(),
            entry.source
        );
    }
    label_new_disk(path);
    Ok(())
}

/// What is mounted somewhere, from `mountinfo`.
#[derive(Debug, PartialEq)]
struct Live {
    /// Major and minor number, such as `8:1`.
    device: String,
    kind: String,
    source: String,
    /// The disk is read-only, although it was mounted to be written to.
    broken: bool,
}

/// Whether what is on top at `path` is of the type of `entry` and has its source.
fn live_is(path: &Path, entry: &Entry) -> bool {
    let mountinfo = fs::read(MOUNTINFO).unwrap_or_default();
    live(&String::from_utf8_lossy(&mountinfo), path).is_some_and(|live| {
        entry.is_bind() || live.source == entry.source || device(&entry.source) == Some(live.device)
    })
}

/// The one on top of all that are mounted at `real`.
fn live(mountinfo: &str, real: &Path) -> Option<Live> {
    let at = |line: &&str| {
        let point = line.split(' ').nth(4).map(|p| unescape(p.as_bytes()));
        point.is_some_and(|p| Path::new(&OsString::from_vec(p)) == real)
    };
    let line = mountinfo.lines().rfind(at)?;
    let (start, end) = line.split_once(" - ")?;
    let mut end = end.split(' ');
    let kind = end.next()?;
    let source = String::from_utf8_lossy(&unescape(end.next()?.as_bytes())).into_owned();
    let has = |options: &str, option: &str| options.split(',').any(|o| o == option);
    let writable = start.split(' ').nth(5).is_some_and(|o| has(o, "rw"));
    // These cannot be written to at all.
    let never = ["iso9660", "udf", "squashfs", "erofs", "cramfs", "romfs"].contains(&kind);
    // Since Linux 6.15, ext4 calls it `emergency_ro`.
    let read_only = end
        .next()
        .is_some_and(|o| has(o, "ro") || has(o, "emergency_ro"));
    Some(Live {
        device: start.split(' ').nth(2)?.into(),
        broken: writable && !never && source.starts_with('/') && read_only,
        kind: kind.into(),
        source,
    })
}

/// Whether a filesystem that is mounted as `live` can be of the declared type.
fn fits(live: &str, declared: &str) -> bool {
    let family = |kind: &str| match kind {
        "ext2" | "ext3" => "ext4".to_string(),
        "nfs4" => "nfs".to_string(),
        "smb3" => "cifs".to_string(),
        "msdos" => "vfat".to_string(),
        other => other.to_string(),
    };
    // One that a program provides, or that is only mounted when it is needed, has another name than its type.
    ["auto", "none", "bind"].contains(&declared)
        || live.starts_with("fuse")
        || declared.starts_with("fuse")
        || live == "autofs"
        || family(live) == family(declared)
}

/// The device that `source` stands for, such as `8:1`, if it is one that can be found.
fn device(source: &str) -> Option<String> {
    let path = match source.split_once('=') {
        Some((tag, name)) => {
            let folder = match tag {
                "UUID" | "LABEL" | "PARTUUID" | "PARTLABEL" => tag.to_ascii_lowercase(),
                _ => return None,
            };
            Path::new("/dev/disk")
                .join(format!("by-{folder}"))
                .join(name)
        }
        None if source.starts_with("/dev/") => source.into(),
        None => return None,
    };
    let meta = fs::metadata(path).ok()?;
    let is_block = meta.file_type().is_block_device();
    is_block.then(|| device_number(meta.rdev()))
}

/// A device as Linux writes it in `/proc`, such as `8:1`. The functions of `nix` for this are not there on macOS,
/// where this has to compile.
fn device_number(device: u64) -> String {
    let major = ((device >> 32) & 0xffff_f000) | ((device >> 8) & 0xfff);
    let minor = ((device >> 12) & 0xffff_ff00) | (device & 0xff);
    format!("{major}:{minor}")
}

/// Whether both are the same disk, if maybe by different names, such as `UUID=...` and `/dev/sdb1`.
fn same_source(one: &str, other: &str) -> bool {
    one == other || device(one).is_some_and(|d| Some(d) == device(other))
}

/// Whether what is mounted is surely something else than `entry`. Many sources have several names, so in doubt it
/// is not.
fn is_other(entry: &Entry, live: &Live) -> bool {
    if entry.is_bind() {
        return false;
    }
    // These have a device number of their own, not that of the disk.
    let own_number = ["btrfs", "zfs", "bcachefs", "autofs", "overlay"].contains(&&*live.kind)
        || live.kind.starts_with("fuse");
    let other = device(&entry.source).is_some_and(|d| d != live.device);
    !fits(&live.kind, &entry.kind) || other && !own_number
}

/// Whether what is mounted on `path`, without a line in fstab, is `entry`.
fn is_from(path: &Path, entry: &Entry, live: &Live) -> Result<bool> {
    let (Ok(here), source) = (fs::metadata(path), fs::metadata(&entry.source).ok()) else {
        return Ok(false);
    };
    if entry.is_bind() {
        return Ok(source.is_some_and(|s| (s.dev(), s.ino()) == (here.dev(), here.ino())));
    }
    if source.is_some_and(|s| s.is_file()) {
        // An image, which is mounted through a loop device.
        let name = live.source.trim_start_matches("/dev/");
        let backing = fs::read_to_string(format!("/sys/block/{name}/loop/backing_file"));
        let image = without_links(Path::new(&entry.source));
        return Ok(backing.is_ok_and(|b| Path::new(b.trim_end_matches('\n')) == image));
    }
    let mut find = tool("findmnt");
    find.args(["--noheadings", "--source", &entry.source, "--mountpoint"]);
    let found = command::run(find.arg(path), TIMEOUT)?.status.success();
    Ok(found && !is_other(entry, live))
}

/// Whether what is mounted on `path` no longer answers, as its program or server is gone.
fn is_dead(path: &Path) -> bool {
    let error = fs::symlink_metadata(path).err();
    let code = error.and_then(|e| e.raw_os_error()).map(Errno::from_raw);
    matches!(code, Some(Errno::ENOTCONN | Errno::ESTALE))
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

/// Refuse a line that could stop the boot, as nothing has tried it.
fn check_untried(options: &str) -> Result<()> {
    if !options.split(',').any(|o| o == "noauto" || o == "nofail") {
        bail!(
            "ensure = \"unmounted\" needs the option noauto or nofail; nothing has tried the line, and a mistake in it \
             could stop the system from booting"
        );
    }
    Ok(())
}

impl Mount {
    /// The current entry. When all of them are to go, there can be several.
    fn current(&self, fstab: &str, path: &Path) -> Result<Option<Entry>> {
        match self.ensure {
            Ensure::Absent => Ok(find_any(fstab, path)),
            _ => find(fstab, path),
        }
    }

    /// Refuse to go on if something else is mounted there.
    fn check_live(
        &self,
        ctx: &Context,
        path: &Path,
        current: Option<&Entry>,
        wanted: &Entry,
    ) -> Result<()> {
        let mountinfo = fs::read(MOUNTINFO).with_context(|| format!("reading {MOUNTINFO}"))?;
        let mountinfo = String::from_utf8_lossy(&mountinfo);
        let Some(live) = live(&mountinfo, &without_links(path)) else {
            return Ok(());
        };
        let Some(current) = current else {
            if !is_from(path, wanted, &live)? {
                bail!(
                    "something other than {} ({}) is mounted on {}, and is not in {FSTAB}: {} ({}); \
                     unmount it first",
                    wanted.source,
                    wanted.kind,
                    path.display(),
                    live.source,
                    live.kind
                );
            }
            return Ok(());
        };
        let moves = !same_source(&current.source, &wanted.source) || current.kind != wanted.kind;
        if moves && path == Path::new("/") {
            bail!(
                "{FSTAB} has {} ({}) for the root filesystem; change that by hand, as it cannot be \
                 mounted anew while the system runs",
                current.source,
                current.kind
            );
        }
        if live.broken && !wanted.has_option("ro") {
            ctx.warn(format!(
                "{} on {} is read-only, although it was mounted to be written to; the disk probably had an error, \
                 so look at the output of dmesg",
                live.source,
                path.display()
            ));
        }
        if is_other(current, &live) {
            bail!(
                "{} ({}) is mounted on {}, but {FSTAB} has {} ({}); unmount it first",
                live.source,
                live.kind,
                path.display(),
                current.source,
                current.kind
            );
        }
        Ok(())
    }

    /// Mount `wanted`, or if that fails, what was there before.
    fn mount_or_restore(path: &Path, before: Option<&Entry>, wanted: &Entry) -> Result<()> {
        match mount(wanted, path, None) {
            Ok(()) => Ok(()),
            Err(error) => Self::put_back(path, before, error),
        }
    }

    /// Mount what was there `before`, after an `error`, which is returned.
    fn put_back(path: &Path, before: Option<&Entry>, error: anyhow::Error) -> Result<()> {
        if let Some(before) = before {
            mount(before, path, None)
                .context("putting back what was mounted before")
                .with_context(|| format!("{error:#}"))?;
        }
        Err(error)
    }

    /// Mount it anew, as a remount of this type accepts options that do not exist, and the system would then not
    /// boot.
    fn try_anew(ctx: &Context, path: &Path, current: Option<&Entry>, wanted: &Entry) -> Result<()> {
        if unmount(path).is_err() {
            ctx.warn(format!(
                "{} is in use, so its new options could not be tried; check them with findmnt --verify",
                path.display()
            ));
            return Ok(());
        }
        let by_hand = Entry {
            options: "defaults".into(),
            ..wanted.clone()
        };
        Self::mount_or_restore(path, Some(current.unwrap_or(&by_hand)), wanted)
    }
}

impl Resource for Mount {
    const TYPE: &'static str = "Mount";
    const NAMED_BY: &'static [&'static str] = &["path"];
    fn get_with() -> Option<Value> {
        Some(json!({ "ensure": "absent" }))
    }
    type Handle = MountHandle;

    fn check_params(params: &mlua::Table) -> Result<()> {
        if let Ok(mlua::Value::String(options)) = params.raw_get("options") {
            let options = options.to_string_lossy();
            bail!("options takes a list, such as {{\"noatime\"}}, got {options:?}");
        }
        Ok(())
    }

    fn name(&self) -> String {
        clean(&self.path).display().to_string()
    }

    fn writes(&self) -> Vec<PathBuf> {
        match self.ensure {
            Ensure::Absent => vec![],
            Ensure::Mounted | Ensure::Unmounted => vec![FSTAB.into()],
        }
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
        if kind == "swap" {
            bail!("Mount is not for swap");
        }
        let options = self.options.as_deref().unwrap_or_default();
        let needs_path = |o: &String| ["bind", "rbind", "loop"].contains(&o.as_str());
        if options.iter().any(needs_path) && !source.starts_with('/') {
            bail!("source must be an absolute path with the option bind or loop, got {source:?}");
        }
        if self.options.is_some() && options.is_empty() {
            bail!("options must not be empty; use {{\"defaults\"}}");
        }
        if self.ensure == Ensure::Unmounted && self.options.is_some() {
            check_untried(&options.join(","))?;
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
        let mounted = is_mounted(&path)?;
        let dead = mounted && is_dead(&path);
        let there = match dead {
            true => true,
            false => {
                let there = Place::find(&path)?.lstat()?;
                if there.as_ref().is_some_and(fs::Metadata::is_symlink) {
                    bail!("{} is a link; use the path it leads to", path.display());
                }
                there.is_some()
            }
        };
        let fstab = read_fstab()?;
        let current = self.current(&fstab, &path)?;
        let wanted = self.entry(current.as_ref())?;
        if let (Ensure::Unmounted, Some(wanted)) = (self.ensure, &wanted) {
            check_untried(&wanted.options)?;
        }

        if self.ensure == Ensure::Mounted {
            if !there && !ctx.may_be_supplied() {
                bail!("{} does not exist; declare a File first", path.display());
            }
            if let (Some(wanted), true, false) = (&wanted, mounted, dead) {
                self.check_live(ctx, &path, current.as_ref(), wanted)?;
            }
        }

        let mut changes = Vec::new();
        let now = match (&current, mounted) {
            (Some(_), true) if dead => "not answering",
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
                    let shown = |value: &String| match property {
                        "options" => without_passwords(value),
                        _ => value.clone(),
                    };
                    let old = old.map_or(Value::Null, |o| json!(shown(o)));
                    changes.push(Change::new(property, old, shown(field(wanted))));
                }
            }
        }
        if ctx.diff && current != wanted {
            let new = edited(&fstab, &path, wanted.as_ref());
            let path = Path::new(FSTAB);
            let meta = fs::metadata(path).ok();
            file::print_diff(path, meta.as_ref(), None, fstab.as_bytes(), new.as_bytes());
        }
        Ok(changes)
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<()> {
        let path = clean(&self.path);
        let fstab = read_fstab()?;
        let current = self.current(&fstab, &path)?;
        let wanted = self.entry(current.as_ref())?;
        let unchanged = |field: Field| match (&current, &wanted) {
            (Some(current), Some(wanted)) => field(current) == field(wanted),
            // Mounted by hand, and found to be from the right source.
            _ => true,
        };

        match &wanted {
            Some(wanted) if self.ensure == Ensure::Mounted => {
                let was_mounted = is_mounted(&path)?;
                let same = (current.as_ref())
                    .is_none_or(|c| same_source(&c.source, &wanted.source))
                    && unchanged(|e| &e.kind);
                if was_mounted && same && !is_dead(&path) {
                    if current.is_none() || !unchanged(|e| &e.options) {
                        let old = current.as_ref().map_or("", |c| c.options.as_str());
                        mount(wanted, &path, Some(old)).with_context(|| {
                            format!("remounting with the new options; {FSTAB} is unchanged")
                        })?;
                        if ["vfat", "msdos"].contains(&&*wanted.kind) {
                            Self::try_anew(ctx, &path, current.as_ref(), wanted)?;
                        }
                    }
                } else {
                    unmount(&path)?;
                    let before = current.as_ref().filter(|_| was_mounted);
                    match &current {
                        Some(old) if !same_source(&old.source, &wanted.source) => {
                            // While the line names a disk that is gone, systemd unmounts whatever is mounted here, as it waits
                            // for that disk. The new line is not tried yet, so it must not count at boot.
                            let options = format!("{},noauto", wanted.options);
                            let untried = Entry {
                                options,
                                ..wanted.clone()
                            };
                            write_fstab(ctx, edited(&read_fstab()?, &path, Some(&untried)))?;
                            if let Err(error) = mount(wanted, &path, None) {
                                write_fstab(ctx, edited(&read_fstab()?, &path, Some(old)))?;
                                return Self::put_back(&path, before, error);
                            }
                        }
                        _ => Self::mount_or_restore(&path, before, wanted)?,
                    }
                }
            }
            _ => unmount(&path)?,
        }
        if current != wanted {
            // Read again: mounting can take minutes, and someone may have changed another line.
            write_fstab(ctx, edited(&read_fstab()?, &path, wanted.as_ref()))?;
        }
        Ok(())
    }

    fn exists(&self, _state: &super::State) -> Result<bool> {
        let path = clean(&self.path);
        Ok(is_mounted(&path)? || self.current(&read_fstab()?, &path)?.is_some())
    }

    fn state(&self) -> Result<Self::Handle> {
        let path = clean(&self.path);
        let entry = self.current(&read_fstab()?, &path)?;
        let entry = entry.as_ref();
        Ok(MountHandle {
            mounted: is_mounted(&path)?,
            source: entry.map(|entry| entry.source.clone()),
            kind: entry.map(|entry| entry.kind.clone()),
            options: entry.map(|entry| without_passwords(&entry.options)),
            path: path.display().to_string(),
            size: Asked::default(),
            free: Asked::default(),
        })
    }

    fn read(&self, property: &str, _warn: &dyn Fn(String)) -> Result<Value> {
        let path = clean(&self.path);
        if !is_mounted(&path)? {
            return Ok(Value::Null);
        }
        let known = statvfs(&path).with_context(|| format!("asking {}", path.display()))?;
        let blocks = match property {
            "size" => known.blocks(),
            _ => known.blocks_available(),
        };
        Ok((blocks as u64)
            .saturating_mul(known.fragment_size() as u64)
            .into())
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
    fn passwords_in_options_are_hidden() {
        let shown = without_passwords(
            "ro,password=a,pass=b,password2=c,secret=d,secretfile=/etc/key,name=web",
        );
        assert_eq!(
            shown,
            format!(
                "ro,password={0},pass={0},password2={0},secret={0},secretfile=/etc/key,name=web",
                SENSITIVE
            )
        );
        // A helper such as `mount.cifs` may say what it was given.
        let options = "username=x,password=TOPSECRET,pass=b";
        let said = "bad option password=TOPSECRET, TOPSECRET and pass=b in username=x,password=TOPSECRET,pass=b";
        assert_eq!(
            hide_passwords(said, options),
            format!(
                "bad option password={0}, {0} and pass={0} in username=x,password={0},pass={0}",
                SENSITIVE
            )
        );
    }

    #[test]
    fn devices_have_the_numbers_of_linux() {
        for (device, number) in [(0x801, "8:1"), (0x10_0305, "3:261"), (0xfd00, "253:0")] {
            assert_eq!(device_number(device), number);
            #[cfg(target_os = "linux")]
            assert_eq!(
                number,
                format!(
                    "{}:{}",
                    nix::sys::stat::major(device),
                    nix::sys::stat::minor(device)
                )
            );
        }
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
        assert_eq!(mount_points(info), ["/a b", "/c"].map(PathBuf::from));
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
