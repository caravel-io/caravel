//! `caravel config`: change the settings of this machine.

use std::fs;
use std::io::ErrorKind;
use std::os::unix::fs::{MetadataExt, PermissionsExt, chown};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use clap::Subcommand;
use serde_json::Value as Json;
use toml::{Table, Value};

use super::scratch::Scratch;
use crate::config::{self, Config, STARTER};
use crate::output;

pub const HELP: &str = "Change the settings of this machine, in /etc/caravel/config.toml.

A change that would leave a mistake in the file is refused, and comments stay. The one exception is a
`manifest` that does not fit `source` yet, which only gives a warning, so that you can set them one by one. The agent reads the
file before every run, so there is no need to restart it.";

const EDIT: &str = "Open the settings in your editor, from VISUAL or EDITOR.

They are checked when you save, and only then put in place. If there is no file yet, you begin with
one that explains the common settings.";

const SET: &str = "Set one or more settings.

  sudo caravel config set interval 10m
  sudo caravel config set source.git https://github.com/example/my-config \\
    manifest manifests/role/web.cvl

A setting in a section is written with a dot, as `source.git` for `git` in `[source]`. With a
`[source]`, `manifest` is a path in that repository. Setting both at once, as in the second example,
leaves no moment in which they do not fit together, and in which a run of the agent would fail.";

#[derive(Subcommand)]
pub enum Command {
    /// Open the settings in your editor, and check them when you save
    #[command(long_about = EDIT)]
    Edit,
    /// Set one or more settings
    #[command(long_about = SET)]
    Set {
        /// A setting, and what to set it to
        #[arg(required = true, num_args = 2.., value_names = ["KEY", "VALUE"])]
        settings: Vec<String>,
    },
    /// Take settings out of the file, so that their defaults apply
    Unset {
        /// Such as `interval` or `source.branch`, or `source` for the whole section
        #[arg(required = true, value_name = "KEY")]
        keys: Vec<String>,
    },
}

pub fn run(command: Command) -> Result<bool> {
    let file = Settings::open()?;
    match command {
        Command::Edit => file.edit()?,
        Command::Set { settings } => {
            let (pairs, rest) = settings.as_chunks::<2>();
            if let [key] = rest {
                bail!("there is no value for `{key}`");
            }
            let mut text = file.text.clone();
            for [key, value] in pairs {
                let value = typed(key, value)?;
                text = set(&text, key, value).with_context(|| file.name())?;
            }
            file.save(&text)?;
        }
        Command::Unset { keys } => {
            let mut text = file.text.clone();
            for key in &keys {
                find(key)?;
                text = unset(&text, key).with_context(|| file.name())?;
            }
            file.save(&text)?;
        }
    }
    Ok(true)
}

/// The file with the settings.
struct Settings {
    /// Where it really is, if the usual path is a link.
    path: PathBuf,
    /// What it holds, or the starter if there is none.
    text: String,
    exists: bool,
}

impl Settings {
    /// Read the file. Fails if this user could not write it, before they spend time on it.
    fn open() -> Result<Settings> {
        let path = config::path();
        let path = path.canonicalize().unwrap_or_else(|_| path.into());
        let (text, exists) = match fs::read_to_string(&path) {
            Ok(text) => (text, true),
            Err(e) if e.kind() == ErrorKind::NotFound => (STARTER.to_string(), false),
            Err(e) => return Err(e).with_context(|| format!("reading {}", path.display())),
        };
        let writable = || match folder(&path) {
            folder if !exists && !folder.exists() => fs::create_dir_all(folder),
            folder => tempfile::tempfile_in(folder).map(drop),
        };
        match writable() {
            Err(e) if e.kind() == ErrorKind::PermissionDenied => {
                bail!("you may not change {}; use sudo", path.display())
            }
            other => other.with_context(|| format!("writing {}", path.display()))?,
        }
        Ok(Settings { path, text, exists })
    }

    fn name(&self) -> String {
        self.path.display().to_string()
    }

    fn edit(&self) -> Result<()> {
        let scratch = Scratch::new(Path::new("config.toml"), &self.text)?;
        loop {
            let edited = scratch.change(&self.text)?;
            let Err(e) = config::parse(&self.path, &edited) else {
                return self.save(&edited);
            };
            complain!("{} {e:#}", output::error());
            let again = output::can_ask() && {
                let answer = output::ask("Edit it again? [Y/n] ")?.trim().to_lowercase();
                answer.is_empty() || answer.starts_with('y')
            };
            if !again {
                bail!("nothing was changed");
            }
        }
    }

    /// Put `text` in place if it is right, with the owner and mode that the file had.
    fn save(&self, text: &str) -> Result<()> {
        if text == self.text {
            say!("nothing to change in {}", self.name());
            return Ok(());
        }
        let config = config::parse_in_part(&self.path, text).context("nothing was changed")?;
        let now = fs::read_to_string(&self.path).ok();
        if now.as_ref() != self.exists.then_some(&self.text) {
            bail!("{} was changed by someone else meanwhile", self.name());
        }
        let old = self.exists.then(|| fs::metadata(&self.path)).transpose()?;
        let mode = old.as_ref().map_or(0o644, |m| m.permissions().mode());
        output::write_file(&self.path, text.as_bytes(), mode & 0o7777)?;
        if let Some(old) = &old {
            let new = fs::metadata(&self.path)?;
            if (new.uid(), new.gid()) != (old.uid(), old.gid()) {
                chown(&self.path, Some(old.uid()), Some(old.gid()))?;
            }
        }
        let done = if self.exists { "changed" } else { "created" };
        say!("{done} {}", self.name());
        // Whoever moves to a repository changes two settings, and may do it one by one.
        if let Some(mistake) = config.misplaced() {
            complain!("{} {mistake}", output::warning());
        }
        Ok(())
    }
}

fn folder(path: &Path) -> &Path {
    let parent = path.parent();
    parent
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
}

// --- keys --------------------------------------------------------------------

enum Known {
    Section,
    /// Whether it takes text, rather than a number and so on.
    Key(bool),
}

/// Every key, those in sections as `source.git`.
fn known() -> Vec<(String, Known)> {
    let schema = Json::from(schemars::schema_for!(Config));
    let mut all = vec![];
    for (name, about) in schema["properties"].as_object().into_iter().flatten() {
        let options = about["anyOf"].as_array().into_iter().flatten();
        let mut section = options.chain([about]).filter_map(|s| s["$ref"].as_str());
        let Some(section) = section.next() else {
            all.push((name.clone(), Known::Key(is_text(about))));
            continue;
        };
        all.push((name.clone(), Known::Section));
        let section = schema.pointer(section.trim_start_matches('#'));
        let keys = section.and_then(|s| s["properties"].as_object());
        for (key, about) in keys.into_iter().flatten() {
            all.push((format!("{name}.{key}"), Known::Key(is_text(about))));
        }
    }
    all
}

fn is_text(about: &Json) -> bool {
    let kind = &about["type"];
    kind == "string"
        || kind
            .as_array()
            .is_some_and(|k| k.contains(&"string".into()))
}

fn find(key: &str) -> Result<Known> {
    let mut all = known();
    if let Some(at) = all.iter().position(|(name, _)| name == key) {
        return Ok(all.swap_remove(at).1);
    }
    let keys = all.iter().filter(|(_, k)| matches!(k, Known::Key(_)));
    let keys: Vec<_> = keys.map(|(name, _)| name.as_str()).collect();
    bail!("there is no setting `{key}`; there are {}", keys.join(", "))
}

/// The value that was typed for `key`.
fn typed(key: &str, value: &str) -> Result<Value> {
    match find(key)? {
        Known::Section => bail!("`{key}` is a section; set a key in it, as in `{key}.KEY`"),
        Known::Key(true) => Ok(value.into()),
        Known::Key(false) => {
            let table: Table = toml::from_str(&format!("x = {value}"))
                .map_err(|_| anyhow!("`{key}` cannot be `{value}`"))?;
            let value = table.into_iter().next().map(|(_, value)| value);
            value.with_context(|| format!("`{key}` needs a value"))
        }
    }
}

// --- text --------------------------------------------------------------------

/// `text` with `key` set. It goes where the key is now, or is in a comment, or else at the end of
/// its section.
fn set(text: &str, key: &str, value: Value) -> Result<String> {
    let (section, name) = split(key);
    let mut wanted: Table = toml::from_str(text)?;
    let table = match section {
        None => Some(&mut wanted),
        Some(section) => {
            let table = wanted.entry(section).or_insert_with(|| Table::new().into());
            table.as_table_mut()
        }
    };
    let table = table.with_context(|| format!("`{key}` is not in a section"))?;
    let line = format!("{name} = {value}");
    if table.insert(name.into(), value.clone()).is_some() {
        return checked(replace(text, section, name, &value)?, &wanted);
    }
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    match (part(&lines, section), section) {
        (Some((from, to)), _) => {
            let part = &lines[from..to];
            if let Some(at) = part.iter().position(|l| is_comment_for(l, name)) {
                lines[from + at] = line;
            } else {
                // Not between the next section and the comments above it.
                let mut at = to;
                if to < lines.len() {
                    while at > from && lines[at - 1].starts_with('#') {
                        at -= 1;
                    }
                }
                while at > from && lines[at - 1].trim().is_empty() {
                    at -= 1;
                }
                lines.insert(at, line);
            }
        }
        (None, Some(section)) => {
            if lines.last().is_some_and(|l| !l.trim().is_empty()) {
                lines.push(String::new());
            }
            lines.extend([format!("[{section}]"), line]);
        }
        (None, None) => lines.push(line),
    }
    checked(joined(&lines), &wanted)
}

/// Change a value that is there, whichever way it is written, and leave a comment after it.
fn replace(text: &str, section: Option<&str>, name: &str, value: &Value) -> Result<String> {
    let mut document: toml_edit::DocumentMut = text.parse()?;
    let item = match section {
        None => document.get_mut(name),
        Some(section) => document.get_mut(section).and_then(|s| s.get_mut(name)),
    };
    let old = item.and_then(|item| item.as_value_mut());
    let old = old.with_context(|| format!("`{name}` has no value"))?;
    let decor = old.decor().clone();
    *old = value.to_string().parse()?;
    *old.decor_mut() = decor;
    Ok(document.to_string())
}

/// `text` without `key`, which may be a section.
fn unset(text: &str, key: &str) -> Result<String> {
    let (section, name) = split(key);
    let mut wanted: Table = toml::from_str(text)?;
    let table = match section {
        None => Some(&mut wanted),
        Some(section) => wanted.get_mut(section).and_then(|s| s.as_table_mut()),
    };
    if table.and_then(|table| table.remove(name)).is_none() {
        return Ok(text.to_string());
    }
    let mut lines: Vec<String> = text.lines().map(String::from).collect();
    if let (None, Some((from, to))) = (section, part(&lines, Some(name))) {
        // With its header, but without the comments of the next section.
        let mut to = to;
        if to < lines.len() {
            while lines[to - 1].starts_with('#') {
                to -= 1;
            }
        }
        lines.drain(from - 1..to);
    } else if let Some((from, to)) = part(&lines, section) {
        let at = lines[from..to].iter().position(|l| is_key(l, name));
        if let Some(at) = at {
            lines.remove(from + at);
        }
    }
    checked(joined(&lines), &wanted)
}

/// Only what was asked for may have changed: the lines are not really parsed above.
fn checked(text: String, wanted: &Table) -> Result<String> {
    if toml::from_str::<Table>(&text).ok().as_ref() != Some(wanted) {
        bail!("this cannot change the way that it is written; use `caravel config edit`");
    }
    Ok(text)
}

fn split(key: &str) -> (Option<&str>, &str) {
    match key.split_once('.') {
        Some((section, name)) => (Some(section), name),
        None => (None, key),
    }
}

fn joined(lines: &[String]) -> String {
    let text = lines.join("\n");
    format!("{}\n", text.trim_end())
}

/// Which lines are in a section, after its header, or before the first one.
fn part(lines: &[String], section: Option<&str>) -> Option<(usize, usize)> {
    let from = match section {
        None => 0,
        Some(name) => {
            let is_header = |line: &String| {
                let rest = line.trim().strip_prefix('[');
                let rest = rest.and_then(|rest| rest.split_once(']'));
                rest.is_some_and(|(section, _)| section.trim() == name)
            };
            lines.iter().position(is_header)? + 1
        }
    };
    let next = lines[from..].iter().position(|l| l.trim().starts_with('['));
    Some((from, next.map_or(lines.len(), |next| from + next)))
}

fn is_key(line: &str, name: &str) -> bool {
    let rest = line.trim_start().strip_prefix(name);
    rest.is_some_and(|rest| rest.trim_start().starts_with('='))
}

fn is_comment_for(line: &str, name: &str) -> bool {
    let rest = line.trim_start().strip_prefix('#');
    rest.is_some_and(|rest| is_key(rest, name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_is_known() {
        let all: Vec<String> = known().into_iter().map(|(name, _)| name).collect();
        for key in ["manifest", "interval", "source", "source.git", "state_dir"] {
            assert!(all.iter().any(|k| k == key), "{key} in {all:?}");
        }
        assert!(matches!(find("source"), Ok(Known::Section)));
        assert!(matches!(find("interval"), Ok(Known::Key(true))));
        assert!(find("color").is_err());
    }

    #[test]
    fn a_setting_goes_where_the_starter_explains_it() {
        let text = set(STARTER, "interval", "5m".into()).unwrap();
        let wanted = STARTER.replace("# interval = \"30min\"", "interval = \"5m\"");
        assert_eq!(text, wanted);
        let text = set(&text, "source.git", "/srv/x".into()).unwrap();
        assert_eq!(text, format!("{wanted}\n[source]\ngit = \"/srv/x\"\n"));
        // Above the section that is there now, in the comment that explains it.
        let text = set(&text, "manifest", "a.cvl".into()).unwrap();
        assert!(
            text.contains("\nmanifest = \"a.cvl\"\n\n# How often"),
            "{text}"
        );
        assert_eq!(unset(&text, "source").unwrap().matches('[').count(), 0);
    }

    #[test]
    fn everything_else_stays_as_it_is() {
        let text = "a = 1 # one\n\n# About b.\n[b]\nc = 2 # two\n\n# About d.\n[d]\ne = 3\n";
        let cases = [
            (set(text, "a", 9.into()), text.replace("a = 1", "a = 9")),
            (set(text, "b.c", 9.into()), text.replace("c = 2", "c = 9")),
            (
                set(text, "x", 9.into()),
                text.replace("one\n", "one\nx = 9\n"),
            ),
            (
                set(text, "b.x", 9.into()),
                text.replace("two\n", "two\nx = 9\n"),
            ),
            (set(text, "x.y", 9.into()), format!("{text}\n[x]\ny = 9\n")),
            (set("", "x", 9.into()), "x = 9\n".into()),
            (unset(text, "a"), text.replace("a = 1 # one\n", "")),
            (unset(text, "b.c"), text.replace("c = 2 # two\n", "")),
            (unset(text, "b"), text.replace("[b]\nc = 2 # two\n\n", "")),
            (unset(text, "d"), text.replace("\n[d]\ne = 3", "")),
            (unset(text, "x.y"), text.into()),
        ];
        for (got, wanted) in cases {
            assert_eq!(got.unwrap(), wanted);
        }
    }

    #[test]
    fn what_only_looks_like_a_key_is_left_alone() {
        let text = "a = '''\nb = 1\n'''\nb = 2\n";
        assert!(unset(text, "b").is_err());
        let inline = "source = { git = \"x\", branch = \"y\" }\n";
        assert!(unset(inline, "source.git").is_err());
        let text = set(inline, "source.git", "z".into()).unwrap();
        assert_eq!(text, inline.replace("\"x\"", "\"z\""));
    }
}
