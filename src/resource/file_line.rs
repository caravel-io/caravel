//! One line of a file that something else owns the rest of.

use std::path::{Component, PathBuf};

use anyhow::{Context as _, Result, anyhow, bail};
use regex::bytes::Regex;
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};

use super::file::{self, File, SENSITIVE, sha256_hex};
use super::{Context, Resource, State};
use crate::place::Place;
use crate::report::Change;

#[derive(Deserialize, JsonSchema, Debug, Clone, Copy, Default, PartialEq)]
#[serde(rename_all = "lowercase")]
pub enum Ensure {
    #[default]
    Present,
    Absent,
}

/// One line in a file, leaving the rest alone.
///
/// Without `match`, the line is added at the end unless the file has it. With `match`, the
/// line that matches is replaced, and the line is added at the end if none does. If several
/// different lines match, the run stops, as it cannot tell which one is meant.
///
/// `before` and `after` choose another place to add it. They do not move a line that is
/// already there.
///
/// The file must exist. Its owner, mode and line endings are kept. Do not also set the
/// content of the same file with `File`: each would undo the other.
///
/// ```lua
/// caravel.core.FileLine{
///   path = "/etc/ssh/sshd_config",
///   line = "PermitRootLogin no",
///   match = "^#?PermitRootLogin",
///   before = "^Match",
///   validate = "sshd -t -f %s",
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
    /// this matches, or at the end if there is none.
    pub before: Option<String>,
    /// Regular expression. If the line has to be added, put it below the last line that this
    /// matches, or at the end if there is none. Only one of `before` and `after`.
    pub after: Option<String>,
    /// Whether the line should be there. Defaults to `"present"`. `"absent"` removes
    /// every copy.
    #[serde(default)]
    pub ensure: Ensure,
    /// Command that must succeed before the file is replaced. `%s` is the file to check;
    /// do not quote it. Not run in check mode.
    pub validate: Option<String>,
    /// Keep the line off the screen and out of reports, and show no diff.
    #[serde(default)]
    #[schemars(extend("x-meta" = true))]
    pub sensitive: bool,
}

/// What a `FileLine` declaration returns.
#[derive(JsonSchema)]
#[allow(dead_code)]
pub struct FileLineHandle {
    /// The normalised path.
    path: String,
    /// Whether it changed, or in check mode would change.
    changed: bool,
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

impl FileLine {
    fn clean(&self) -> PathBuf {
        self.path
            .components()
            .filter(|c| *c != Component::CurDir)
            .collect()
    }

    fn regex(&self, name: &str, pattern: Option<&String>) -> Result<Option<Regex>> {
        let compile = |p: &String| {
            Regex::new(p).map_err(|e| {
                if self.sensitive {
                    anyhow!("{name} is not a valid regular expression")
                } else {
                    anyhow!("{name} is not a valid regular expression: {e}")
                }
            })
        };
        pattern.map(compile).transpose()
    }

    /// Before which of `lines` to add the line.
    fn position(&self, lines: &[&[u8]]) -> Result<usize> {
        let before = self.regex("before", self.before.as_ref())?;
        let after = self.regex("after", self.after.as_ref())?;
        let found = match (before, after) {
            (Some(before), _) => lines.iter().position(|l| before.is_match(bare(l))),
            (_, Some(after)) => {
                let last = lines.iter().rposition(|l| after.is_match(bare(l)));
                last.map(|i| i + 1)
            }
            _ => None,
        };
        Ok(found.unwrap_or(lines.len()))
    }

    /// The file as it should be.
    fn edited(&self, current: &[u8]) -> Result<Vec<u8>> {
        let lines = lines(current);
        let wanted = self.line.as_deref().map(str::as_bytes);
        let regex = self.regex("match", self.pattern.as_ref())?;
        let concerns = |line: &[u8]| match &regex {
            Some(regex) => regex.is_match(line),
            None => Some(line) == wanted,
        };
        let mut found: Vec<&[u8]> = lines
            .iter()
            .map(|l| bare(l))
            .filter(|l| concerns(l))
            .collect();
        found.sort_unstable();
        found.dedup();
        if let [first, second, ..] = found[..] {
            if self.sensitive {
                bail!("match fits several different lines; make it more exact");
            }
            bail!(
                "match fits several different lines, such as {:?} and {:?}; make it more exact",
                String::from_utf8_lossy(first),
                String::from_utf8_lossy(second)
            );
        }
        if self.ensure == Ensure::Absent {
            let kept = lines.into_iter().filter(|l| !concerns(bare(l)));
            return Ok(kept.collect::<Vec<_>>().concat());
        }

        let wanted = wanted.context("line is required")?;
        let mut new = Vec::with_capacity(current.len() + wanted.len() + 2);
        if found.is_empty() {
            let ending: &[u8] = match lines.first() {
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
        Ok(new)
    }

    /// The file now, or `None` if there is none.
    fn read(&self, place: &Place) -> Result<Option<(std::fs::Metadata, Vec<u8>)>> {
        let path = place.declared();
        let Some(meta) = place.lstat()? else {
            return Ok(None);
        };
        if meta.is_symlink() {
            bail!(
                "{} is a symlink; declare its target instead",
                path.display()
            );
        }
        if !meta.is_file() {
            bail!("{} is not a file", path.display());
        }
        let content =
            std::fs::read(place.path()?).with_context(|| format!("reading {}", path.display()))?;
        Ok(Some((meta, content)))
    }
}

impl Resource for FileLine {
    const TYPE: &'static str = "FileLine";
    type Handle = FileLineHandle;

    fn name(&self) -> String {
        let path = self.clean().display().to_string();
        match self.line.as_ref().or(self.pattern.as_ref()) {
            Some(what) if !self.sensitive => format!("{path}: {what}"),
            _ => path,
        }
    }

    fn keys(&self) -> Vec<String> {
        let path = self.clean().display().to_string();
        let key = |kind: &str, what: &String| {
            // The key can end up in an error message.
            let what = if self.sensitive {
                format!("(sensitive {})", &sha256_hex(what.as_bytes())[..8])
            } else {
                what.clone()
            };
            format!("{path}: {kind}{what}")
        };
        let line = self.line.iter().map(|l| key("", l));
        line.chain(self.pattern.iter().map(|p| key("match ", p)))
            .collect()
    }

    fn validate(&self) -> Result<()> {
        if !self.path.is_absolute() {
            bail!("path must be absolute, got {:?}", self.path);
        }
        if self.path.components().any(|c| c == Component::ParentDir) {
            bail!("path must not contain '..'");
        }
        if let Some(line) = &self.line
            && (line.is_empty() || line.contains(['\n', '\r']))
        {
            bail!("line must be one line, without a line ending, and not empty");
        }
        file::check_validate(self.validate.as_deref())?;
        let regex = self.regex("match", self.pattern.as_ref())?;
        self.position(&[])?;
        if self.before.is_some() && self.after.is_some() {
            bail!("set only one of before and after");
        }
        if self.ensure == Ensure::Absent && (self.before.is_some() || self.after.is_some()) {
            bail!("before and after are not valid with ensure = \"absent\"");
        }
        match (self.ensure, &self.line, regex) {
            (Ensure::Present, None, _) => bail!("line is required"),
            (Ensure::Present, Some(line), Some(regex)) if !regex.is_match(line.as_bytes()) => {
                bail!("match must also match line, or the next run would not find it")
            }
            (Ensure::Absent, Some(_), Some(_)) | (Ensure::Absent, None, None) => {
                bail!("ensure = \"absent\" takes either line or match")
            }
            _ => Ok(()),
        }
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        let place = Place::find(&self.clean())?;
        let path = place.declared();
        let Some((_, current)) = self.read(&place)? else {
            if self.ensure == Ensure::Absent {
                return Ok(vec![]);
            }
            if ctx.may_be_supplied() {
                return Ok(vec![Change::new("content", Value::Null, Value::Null)]);
            }
            bail!("{} does not exist; declare a File first", path.display());
        };
        let new = self.edited(&current)?;
        if new == current {
            return Ok(vec![]);
        }
        if ctx.diff && !self.sensitive {
            file::print_diff(path, &current, &new);
        }
        let hash = |bytes: &[u8]| match self.sensitive {
            true => SENSITIVE.to_string(),
            false => sha256_hex(bytes),
        };
        Ok(vec![Change::new("content", hash(&current), hash(&new))])
    }

    fn apply(&self, _ctx: &Context, _changes: &[Change]) -> Result<State> {
        let place = Place::find(&self.clean())?;
        let (meta, current) = self
            .read(&place)?
            .with_context(|| format!("{} went away", place.declared().display()))?;
        let file = File {
            path: self.clean(),
            validate: self.validate.clone(),
            sensitive: self.sensitive,
            ..File::default()
        };
        file.replace_content(&place, Some(&meta), &self.edited(&current)?, 0o644)?;
        Ok(State::new())
    }

    fn state(&self) -> Result<State> {
        Ok(State::from_iter([(
            "path".to_string(),
            json!(self.clean()),
        )]))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn edit(parameters: Value, text: &str) -> Result<String> {
        let mut all = json!({ "path": "/f" });
        if let (Some(all), Value::Object(more)) = (all.as_object_mut(), parameters) {
            all.extend(more);
        }
        let line: FileLine = serde_json::from_value(all)?;
        line.validate()?;
        let new = line.edited(text.as_bytes())?;
        // Doing it again changes nothing.
        assert_eq!(line.edited(&new)?, new);
        Ok(String::from_utf8(new)?)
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
        assert_eq!(edit(both, "a\nx=2\n").unwrap(), "a\nx=1\n");
    }

    #[test]
    fn removes_lines() {
        let line = json!({ "ensure": "absent", "line": "b" });
        assert_eq!(edit(line, "b\na\nbb\nb").unwrap(), "a\nbb\n");
        let pattern = json!({ "ensure": "absent", "match": "^b" });
        assert_eq!(edit(pattern.clone(), "a\nb2\n").unwrap(), "a\n");
        assert!(edit(pattern, "b1\nb2\n").is_err());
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
        ] {
            assert!(edit(bad.clone(), "").is_err(), "{bad}");
        }
    }
}
