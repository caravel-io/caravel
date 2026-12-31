//! One line of a file that something else owns the rest of.

use std::fs::Metadata;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;

use anyhow::{Context as _, Result, anyhow, bail};
use caravel_devkit::block::block_around;
use caravel_devkit::file::Advice;
use regex::Regex;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::common::{Ensure, SENSITIVE, check_path, clean, sha256_hex};
use super::file::{self, File};
use super::{Asked, Context, Resource, Sensitive};
use crate::place::Place;
use crate::report::Change;

/// One line in a file, leaving the rest alone.
///
/// Without `match`, the line is added at the end unless the file has it. With `match`, the
/// line that matches is replaced, and the line is added at the end if none does. If several
/// different lines match, the run stops, as it cannot tell which one is meant. To remove them all, set `all`.
///
/// `before` and `after` choose another place to add it. They do not move a line that is
/// already there. With `before`, only the lines above that place count, for both `line` and `match`.
///
/// The file must exist, except with `ensure = "absent"`. A new file takes its place, with the
/// same owner, mode, line endings, ACLs and extended attributes. Another name for it, made with
/// a hard link, keeps the old content. A symbolic link is an error, and so is a file that
/// is mounted, such as `/etc/hosts` in a container. If something else changes the file while
/// `validate` runs, the run stops.
///
/// Do not also set the content of the same file with `File`: each would undo the other. There is
/// a warning when this adds a decrypted secret to a file that every user can read.
///
/// The patterns are those of the [regex crate](https://docs.rs/regex/latest/regex/#syntax), which
/// has no look-around and no `\1`. Write one that has a backslash in double brackets, as in
/// `match = [[^\s*Port\s]]`: in a quoted string, Luau drops the backslash.
///
/// In this example, `before` keeps the line out of the `Match` blocks at the end of the file, and
/// `match` away from what is in them. On a
/// new machine, declare the `Service` first, as `sshd -t` needs what sshd makes when it first
/// starts.
///
/// ```lua
/// caravel.core.FileLine{
///   path     = "/etc/ssh/sshd_config",
///   line     = "PermitRootLogin no",
///   match    = "^#?PermitRootLogin",
///   before   = "^Match",
///   validate = "sshd -t -f %s",
/// }
/// ```
///
/// Remove every entry for a server that is gone, whatever it says:
///
/// ```lua
/// caravel.core.FileLine{
///   path   = "/etc/fstab",
///   match  = "^nfs1:",
///   ensure = "absent",
///   all    = true,
/// }
/// ```
#[derive(Deserialize, JsonSchema, Debug)]
#[serde(deny_unknown_fields)]
pub struct FileLine {
    /// Absolute path of the file.
    pub path: PathBuf,
    /// The whole line, without a line ending. Required, except that with
    /// `ensure = "absent"` there can be a `match` instead.
    pub line: Option<String>,
    /// Regular expression for the line to replace. It must also match `line`, so that the
    /// next run finds it again. It can match any part of a line unless it has `^` or `$`.
    #[serde(rename = "match")]
    pub pattern: Option<String>,
    /// Regular expression. If the line has to be added, put it above the first line that
    /// this matches, or at the end if there is none. `match` then only looks above that line, so that it
    /// leaves a setting of the same name in a later section alone.
    pub before: Option<String>,
    /// Regular expression. If the line has to be added, put it below the last line that this
    /// matches, or at the end if there is none. Only one of `before` and `after`.
    pub after: Option<String>,
    /// Whether the line should be there. Defaults to `"present"`. `"absent"` removes
    /// every copy.
    #[serde(default)]
    pub ensure: Ensure,
    /// With `ensure = "absent"` and `match`, remove every line that matches, also if they differ. Without it, that is
    /// an error, so that a `match` that is too wide does not take away more than you expect. `--check --diff` shows
    /// which lines go. A `match` that fits every line is an error even so.
    #[serde(default)]
    pub all: bool,
    /// Command that must succeed before the file is replaced. `%s` is the file to check;
    /// do not quote it. Not run in check mode.
    pub validate: Option<String>,
    #[serde(default)]
    pub sensitive: Sensitive,
}

/// What a `FileLine` declaration returns.
#[derive(Serialize, JsonSchema)]
pub struct FileLineHandle {
    /// The normalized path.
    path: String,
    /// The line that is there now: that of `line`, or else the first one that `match` fits. `nil` if there is none.
    line: Asked<String>,
}

/// `text` split after each newline, so that joining the parts gives it back.
fn lines(text: &[u8]) -> Vec<&[u8]> {
    text.split_inclusive(|b| *b == b'\n').collect()
}

/// A line without its line ending.
fn bare(line: &[u8]) -> &[u8] {
    let line = line.strip_suffix(b"\n").unwrap_or(line);
    line.strip_suffix(b"\r").unwrap_or(line)
}

/// Whether a pattern matches a line. Bytes that are not UTF-8, as in an old file in Latin-1, count as a
/// character of which nothing is known, so that `.` matches them.
fn fits(regex: &Regex, line: &[u8]) -> bool {
    regex.is_match(&String::from_utf8_lossy(line))
}

/// A line for an error, without the rest if it is long.
fn quoted(line: &[u8]) -> String {
    let text = String::from_utf8_lossy(line);
    match text.char_indices().nth(80) {
        Some((end, _)) => format!("{:?}...", &text[..end]),
        None => format!("{text:?}"),
    }
}

impl FileLine {
    fn regex(&self, name: &str, pattern: Option<&String>) -> Result<Option<Regex>> {
        let compile = |p: &String| {
            Regex::new(p).map_err(|e| {
                if self.sensitive.is_on() {
                    anyhow!("{name} is not a valid regular expression")
                } else {
                    anyhow!("{name} is not a valid regular expression: {e}")
                }
            })
        };
        pattern.map(compile).transpose()
    }

    /// Below which of `lines` to add the line.
    fn position(&self, lines: &[&[u8]]) -> Result<usize> {
        let after = self.regex("after", self.after.as_ref())?;
        let last = after.and_then(|after| lines.iter().rposition(|l| fits(&after, bare(l))));
        let at = last.map_or(lines.len(), |i| i + 1);
        Ok(block_around(lines, at).map_or(at, |(_, end)| end))
    }

    /// The file as it should be. An error only shows lines if the file is not `private`.
    fn edited(&self, current: &[u8], private: bool) -> Result<Vec<u8>> {
        let mut lines = lines(current);
        let wanted = self.line.as_deref().map(str::as_bytes);
        let regex = self.regex("match", self.pattern.as_ref())?;
        let concerns = |line: &[u8]| match &regex {
            Some(regex) => fits(regex, line),
            None => Some(line) == wanted,
        };
        let before = self.regex("before", self.before.as_ref())?;
        let end = before.and_then(|before| {
            // If it fits the line itself too, the next run would find no other and add it again.
            let is_end = |l: &&[u8]| fits(&before, bare(l)) && !concerns(bare(l));
            let end = lines.iter().position(is_end)?;
            Some(block_around(&lines, end).map_or(end, |(begin, _)| begin))
        });
        let rest = lines.split_off(end.unwrap_or(lines.len()));
        let mut found: Vec<&[u8]> = lines
            .iter()
            .map(|l| bare(l))
            .filter(|l| concerns(l))
            .collect();
        found.sort_unstable();
        found.dedup();
        if let [first, second, ..] = found[..]
            && !self.all
        {
            if self.sensitive.is_on() || private {
                bail!("match fits several different lines; make it more exact");
            }
            bail!(
                "match fits several different lines, such as {} and {}; make it more exact",
                quoted(first),
                quoted(second)
            );
        }
        if self.ensure == Ensure::Absent {
            let kept = lines.into_iter().filter(|l| !concerns(bare(l)));
            return Ok(kept.collect::<Vec<_>>().concat());
        }

        let wanted = wanted.context("line is required")?;
        let mut new = Vec::with_capacity(current.len() + wanted.len() + 2);
        if found.is_empty() {
            let ending: &[u8] = match lines.first().or(rest.first()) {
                Some(line) if line.ends_with(b"\r\n") => b"\r\n",
                _ => b"\n",
            };
            let (above, below) = lines.split_at(self.position(&lines)?);
            new.extend(above.concat());
            if !new.is_empty() && !new.ends_with(b"\n") {
                new.extend(ending);
            }
            new.extend(wanted);
            new.extend(ending);
            new.extend(below.concat());
        } else {
            for line in lines {
                let old = bare(line);
                new.extend(if concerns(old) { wanted } else { old });
                new.extend(&line[old.len()..]);
            }
        }
        new.extend(rest.concat());
        Ok(new)
    }
}

/// Whether some users cannot read a file.
fn is_private(meta: &Metadata) -> bool {
    meta.mode() & 0o004 == 0
}

impl Resource for FileLine {
    const TYPE: &'static str = "FileLine";
    const NAMED_BY: &'static [&'static str] = &["path"];
    const GET: Option<&'static str> = None;
    type Handle = FileLineHandle;

    fn name(&self) -> String {
        let path = clean(&self.path).display().to_string();
        match self.line.as_ref().or(self.pattern.as_ref()) {
            Some(what) if !self.sensitive.is_on() => format!("{path}: {what}"),
            _ => path,
        }
    }

    fn keys(&self) -> Vec<String> {
        let path = clean(&self.path).display().to_string();
        let key = |kind: &str, what: &String| {
            // The key can end up in an error message.
            match self.sensitive.is_on() {
                true => format!("{path}{kind}: (sensitive)\0{what}"),
                false => format!("{path}{kind}: {what}"),
            }
        };
        let line = self.line.iter().map(|l| key("", l));
        line.chain(self.pattern.iter().map(|p| key(" (match)", p)))
            .collect()
    }

    fn writes(&self) -> Vec<PathBuf> {
        match self.ensure {
            Ensure::Absent => vec![],
            Ensure::Present => vec![clean(&self.path)],
        }
    }

    fn validate(&self) -> Result<()> {
        check_path(&self.path)?;
        if let Some(line) = &self.line
            && (line.is_empty() || line.contains(['\n', '\r']))
        {
            bail!("line must be one line, without a line ending, and not empty");
        }
        file::check_validate(self.validate.as_deref())?;
        let regex = self.regex("match", self.pattern.as_ref())?;
        self.regex("before", self.before.as_ref())?;
        self.regex("after", self.after.as_ref())?;
        if self.before.is_some() && self.after.is_some() {
            bail!("set only one of before and after");
        }
        if self.ensure == Ensure::Absent && (self.before.is_some() || self.after.is_some()) {
            bail!("before and after are not valid with ensure = \"absent\"");
        }
        if self.all {
            let Some(regex) = regex.as_ref().filter(|_| self.ensure == Ensure::Absent) else {
                bail!("all is only valid with ensure = \"absent\" and match");
            };
            // An empty one, and one that is like nothing in particular.
            if regex.is_match("") && regex.is_match("\u{1}") {
                bail!("match fits every line, so all would empty the file");
            }
        }
        match (self.ensure, &self.line, regex) {
            (Ensure::Present, None, _) => bail!("line is required"),
            (Ensure::Present, Some(line), Some(regex)) if !regex.is_match(line) => {
                bail!("match must also match line, or the next run would not find it")
            }
            (Ensure::Absent, Some(_), Some(_)) | (Ensure::Absent, None, None) => {
                bail!("ensure = \"absent\" takes either line or match")
            }
            _ => Ok(()),
        }
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let place = Place::find(&clean(&self.path))?;
        let path = place.declared();
        let Some((meta, current)) = place.read()? else {
            if self.ensure == Ensure::Absent {
                return Ok(vec![]);
            }
            if ctx.may_be_supplied() {
                return Ok(vec![Change::new("content", Value::Null, Value::Null)]);
            }
            bail!("{} does not exist; declare a File first", path.display());
        };
        if self.ensure != Ensure::Absent {
            ctx.files.claim(&place)?;
        }
        ctx.history.manages(&place, false);
        let new = match self.edited(&current, is_private(&meta)) {
            // An earlier step may change the lines that are in the way.
            Err(_) if ctx.may_be_supplied() => {
                return Ok(vec![Change::new("content", Value::Null, Value::Null)]);
            }
            new => new?,
        };
        if new == current {
            return Ok(vec![]);
        }
        // Only now, as someone who wants it this way cannot say so here. In check mode, the File that
        // sets the mode may be about to.
        if ctx.secret && self.ensure == Ensure::Present && !ctx.may_be_supplied() {
            file::warn_if_exposed(ctx, path, meta.mode(), Advice::SetModeOfFile);
        }
        if ctx.diff && !self.sensitive.is_on() {
            file::print_diff(path, Some(&meta), None, &current, &new);
        }
        let hash = |bytes: &[u8]| match self.sensitive.is_on() {
            true => SENSITIVE.to_string(),
            false => sha256_hex(bytes),
        };
        Ok(vec![Change::new("content", hash(&current), hash(&new))])
    }

    fn apply(&self, ctx: &Context, _changes: &[Change]) -> Result<()> {
        let place = Place::find(&clean(&self.path))?;
        let (meta, current) = place
            .read()?
            .with_context(|| format!("{} went away", place.declared().display()))?;
        let file = File {
            path: clean(&self.path),
            validate: self.validate.clone(),
            sensitive: self.sensitive,
            edits: true,
            ..File::default()
        };
        let new = self.edited(&current, is_private(&meta))?;
        file.replace_content(ctx, &place, Some(&meta), &*new)?;
        Ok(())
    }

    fn state(&self) -> Result<Self::Handle> {
        Ok(FileLineHandle {
            path: clean(&self.path).display().to_string(),
            line: Asked::default(),
        })
    }

    fn read(&self, _property: &str, _warn: &dyn Fn(String)) -> Result<Value> {
        let Some((_, current)) = Place::find(&clean(&self.path))?.read()? else {
            return Ok(Value::Null);
        };
        let regex = self.regex("match", self.pattern.as_ref())?;
        let wanted = self.line.as_deref().map(str::as_bytes);
        let all = || lines(&current).into_iter().map(bare);
        let exact = all().find(|line| Some(*line) == wanted);
        let found =
            exact.or_else(|| all().find(|line| regex.as_ref().is_some_and(|r| fits(r, line))));
        Ok(found
            .map(|line| String::from_utf8_lossy(line).into_owned())
            .into())
    }

    fn follow(_change: &Change) -> &'static [&'static str] {
        &["line"]
    }

    fn looks_at(&self) -> Vec<PathBuf> {
        vec![clean(&self.path)]
    }
}

#[cfg(test)]
mod tests {
    use super::super::common::example;
    use serde_json::json;

    use super::*;

    fn edit(parameters: Value, text: &str) -> Result<String> {
        let line: FileLine = example(json!({ "path": "/f" }), parameters)?;
        let new = line.edited(text.as_bytes(), false)?;
        // Doing it again changes nothing.
        assert_eq!(line.edited(&new, false)?, new);
        Ok(String::from_utf8(new)?)
    }

    #[test]
    fn a_line_is_not_added_inside_a_block() {
        let block = "# BEGIN b, managed by Caravel\nMatch x\n  y\n# END b, managed by Caravel\n";
        let text = format!("a\n{block}z\n");
        let new = |place: &str| edit(json!({ "line": "new", place: "^Match" }), &text).unwrap();
        assert_eq!(new("before"), format!("a\nnew\n{block}z\n"));
        assert_eq!(new("after"), format!("a\n{block}new\nz\n"));
        // Half a block is none.
        let half = "# BEGIN b, managed by Caravel\nMatch x\n";
        assert_eq!(
            edit(json!({ "line": "new", "before": "^Match" }), half).unwrap(),
            "# BEGIN b, managed by Caravel\nnew\nMatch x\n"
        );
    }

    #[test]
    fn adds_a_line_once() {
        let add = |text| edit(json!({ "line": "b" }), text).unwrap();
        assert_eq!(add(""), "b\n");
        assert_eq!(add("a\n"), "a\nb\n");
        assert_eq!(add("a"), "a\nb\n");
        assert_eq!(add("a\r\n"), "a\r\nb\r\n");
        assert_eq!(add("b\na\n"), "b\na\n");
        assert_eq!(add("bb\n"), "bb\nb\n");
    }

    #[test]
    fn replaces_the_line_that_matches() {
        let set = |text| edit(json!({ "line": "Root no", "match": "^#?Root" }), text);
        assert_eq!(set("a\n#Root yes\nb\n").unwrap(), "a\nRoot no\nb\n");
        assert_eq!(set("Root yes").unwrap(), "Root no");
        assert_eq!(set("Root yes\r\nb\r\n").unwrap(), "Root no\r\nb\r\n");
        assert_eq!(set("a\n").unwrap(), "a\nRoot no\n");
        // `$` in the line is only text.
        let dollar = json!({ "line": "x=$1", "match": "^(x)=" });
        assert_eq!(edit(dollar, "x=2\n").unwrap(), "x=$1\n");
        let error = set("#Root yes\nRoot yes\n").unwrap_err().to_string();
        assert!(error.contains("several different lines"), "{error}");
        assert!(set("Root yes\na\nRoot maybe\nRoot yes\n").is_err());
    }

    #[test]
    fn finds_lines_that_are_not_utf8_and_keeps_them() {
        let parameters = json!({ "line": "name=x", "match": "^name=.*$", "before": "^.z$" });
        let line: FileLine = example(json!({ "path": "/f" }), parameters).unwrap();
        let new = line.edited(b"a\xe9\nname=caf\xe9\n", false).unwrap();
        assert_eq!(new, b"a\xe9\nname=x\n");
        assert_eq!(line.edited(b"\xe9z\n", false).unwrap(), b"name=x\n\xe9z\n");
        let error = line.edited(b"name=1\nname=2\n", true).unwrap_err();
        assert!(!error.to_string().contains("name="), "{error}");
    }

    #[test]
    fn adds_a_line_in_the_place_asked_for() {
        let text = "a\nMatch x\n in\nMatch y\n in";
        let before = json!({ "line": "new", "before": "^Match" });
        let expected = "a\nnew\nMatch x\n in\nMatch y\n in";
        assert_eq!(edit(before.clone(), text).unwrap(), expected);
        assert_eq!(edit(before.clone(), "a\n").unwrap(), "a\nnew\n");
        assert_eq!(edit(before, "Match\n").unwrap(), "new\nMatch\n");
        let after = json!({ "line": "new", "after": "^( in|a)" });
        assert_eq!(edit(after.clone(), text).unwrap(), format!("{text}\nnew\n"));
        assert_eq!(edit(after, "a\nb\n").unwrap(), "a\nnew\nb\n");
        // A line that matches is replaced where it is.
        let both = json!({ "line": "x=1", "match": "^x=", "before": "^a" });
        assert_eq!(edit(both.clone(), "x=2\na\n").unwrap(), "x=1\na\n");
        // One further down belongs to something else.
        assert_eq!(edit(both, "a\nx=2\n").unwrap(), "x=1\na\nx=2\n");
        let own = json!({ "line": "x=1", "before": "^x" });
        assert_eq!(edit(own, "a\nx=2\n").unwrap(), "a\nx=1\nx=2\n");
    }

    #[test]
    fn removes_lines() {
        let line = json!({ "ensure": "absent", "line": "b" });
        assert_eq!(edit(line, "b\na\nbb\nb").unwrap(), "a\nbb\n");
        let pattern = json!({ "ensure": "absent", "match": "^b" });
        assert_eq!(edit(pattern.clone(), "a\nb2\n").unwrap(), "a\n");
        assert!(edit(pattern, "b1\nb2\n").is_err());
        let all = json!({ "ensure": "absent", "match": "^b", "all": true });
        assert_eq!(edit(all, "b1\na\nb2\nab\nb1").unwrap(), "a\nab\n");
        let blank = json!({ "ensure": "absent", "match": r"^\s*$", "all": true });
        assert_eq!(edit(blank, "a\n\n \nb\n").unwrap(), "a\nb\n");
    }

    #[test]
    fn unsuitable_parameters_are_rejected() {
        for bad in [
            json!({}),
            json!({ "line": "a\nb" }),
            json!({ "line": "" }),
            json!({ "line": "a", "match": "(" }),
            json!({ "line": "a", "match": "b" }),
            json!({ "line": "a", "validate": "true" }),
            json!({ "line": "a", "before": "(" }),
            json!({ "line": "a", "before": "b", "after": "b" }),
            json!({ "ensure": "absent", "line": "a", "after": "b" }),
            json!({ "ensure": "absent" }),
            json!({ "ensure": "absent", "line": "a", "match": "a" }),
            json!({ "ensure": "absent", "line": "a", "all": true }),
            json!({ "line": "a", "match": "a", "all": true }),
            json!({ "ensure": "absent", "match": "", "all": true }),
            json!({ "ensure": "absent", "match": "^.*$", "all": true }),
            json!({ "ensure": "absent", "match": "#?", "all": true }),
        ] {
            assert!(edit(bad.clone(), "").is_err(), "{bad}");
        }
    }
}
