//! Uses most of what the devkit has.

use std::collections::BTreeMap;

use caravel_devkit::prelude::*;

/// A line of text in a file.
///
/// ```lua
/// caravel.web.Note{ path = "/tmp/note", text = "ahoy" }
/// ```
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Note {
    /// Absolute path of the file.
    path: PathBuf,
    /// What to write.
    text: String,
    /// How often. Defaults to once.
    times: Option<u8>,
    /// Ends each line.
    mark: Option<Mark>,
    /// Lines below it.
    #[serde(default)]
    more: Vec<Line>,
    /// More text, by name.
    #[serde(default)]
    labels: BTreeMap<String, f64>,
    /// Where the labels go. Defaults to the end.
    order: Option<Order>,
    /// A file in the project to add.
    from: Option<ProjectPath>,
    /// Whether the file should be there. Defaults to `"present"`.
    #[serde(default)]
    ensure: Ensure,
    /// Octal mode.
    mode: Option<String>,
    /// Command that must succeed first.
    validate: Option<String>,
    #[serde(default)]
    sensitive: Sensitive,
}

/// One more line.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
struct Line {
    /// The line.
    text: String,
    /// Whether to shout.
    #[serde(default)]
    loud: bool,
}

#[derive(Deserialize, JsonSchema, PartialEq)]
#[serde(rename_all = "lowercase")]
enum Order {
    First,
    Last,
}

#[derive(Deserialize, JsonSchema)]
#[serde(untagged)]
enum Mark {
    Number(u8),
    Text(String),
}

/// What it returns.
#[derive(Serialize, JsonSchema)]
pub struct Handle {
    /// What is in the file.
    text: Option<String>,
    /// Add a line, which the next run removes.
    add: Action,
}

impl Note {
    fn file(&self) -> File {
        let file = File::at(&self.path).mode(self.mode.as_deref());
        file.validate(self.validate.as_deref())
    }

    fn wanted(&self) -> Result<String> {
        let mark = match &self.mark {
            None => String::new(),
            Some(Mark::Number(n)) => n.to_string(),
            Some(Mark::Text(text)) => text.clone(),
        };
        let mut text = format!("{}{mark}\n", self.text).repeat(self.times.unwrap_or(1).into());
        for line in &self.more {
            text += &match line.loud {
                true => line.text.to_uppercase(),
                false => line.text.clone(),
            };
            text += "\n";
        }
        let labels = self.labels.iter().map(|(name, n)| format!("{name}={n}\n"));
        let labels: String = labels.collect();
        text = match &self.order {
            Some(Order::First) => labels + &text,
            Some(Order::Last) | None => text + &labels,
        };
        if let Some(from) = &self.from {
            text += &std::fs::read_to_string(from).context("reading from")?;
        }
        Ok(text)
    }
}

impl Resource for Note {
    type Handle = Handle;

    fn name(&self) -> String {
        self.path.display().to_string()
    }

    fn validate(&self) -> Result<()> {
        if self.text.contains('\n') {
            bail!("text must be one line, not {:?}", self.sensitive.hide(&self.text));
        }
        self.file().check_parameters()
    }

    fn check(&self, ctx: &Context) -> Result<Vec<Change>> {
        if self.ensure == Ensure::Absent {
            return Ok(match self.file().read()? {
                Some(_) => vec![Change::new("ensure", "present", "absent")],
                None => vec![],
            });
        }
        self.file().check(ctx, self.wanted()?)
    }

    fn apply(&self, ctx: &Context) -> Result<()> {
        match self.ensure {
            Ensure::Absent => self.file().remove(),
            Ensure::Present => self.file().write(ctx, self.wanted()?),
        }
    }

    fn state(&self) -> Result<Handle> {
        Ok(Handle {
            text: self.file().read()?,
            add: Action,
        })
    }

    fn apply_action(&self, ctx: &Context, _action: &str) -> Result<()> {
        let text = self.file().read()?.unwrap_or_default();
        self.file().write(ctx, text + "added\n")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn runs_without_caravel() {
        let folder = std::env::temp_dir().join(format!("note-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let note = Note::declare(json!({ "path": folder.join("x"), "text": "a" })).unwrap();
        let ctx = Context::default();
        assert_eq!(note.check(&ctx).unwrap()[0].property, "ensure");
        note.apply(&ctx).unwrap();
        assert!(note.check(&ctx).unwrap().is_empty());
        std::fs::remove_dir_all(&folder).unwrap();
        assert!(Note::declare(json!({ "path": "x", "text": "a" })).is_err());
    }
}
