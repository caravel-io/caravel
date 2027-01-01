//! What a run shows on screen, and keeping secrets out of it and of the report.

use serde_json::Value;

use super::run::Run;
use super::{COMMAND_LINE, Gathered};
use crate::output::{self, Color, Stream};
use crate::report::{Change, Report, ResourceReport, Status};
use crate::secrets::Session;

/// Remove decrypted values from everything the report will show or store. Facts come
/// from the host, not from secrets, and are left alone.
pub(super) fn mask_report(secrets: &Session, report: &mut Report) {
    fn mask_value(secrets: &Session, value: &mut Value) {
        match value {
            Value::String(s) => *s = secrets.mask(s),
            Value::Array(list) => list.iter_mut().for_each(|v| mask_value(secrets, v)),
            Value::Object(map) => map.values_mut().for_each(|v| mask_value(secrets, v)),
            _ => {}
        }
    }
    let texts = [&mut report.error, &mut report.details];
    for text in texts.into_iter().flatten() {
        *text = secrets.mask(text);
    }
    for resource in &mut report.resources {
        resource.name = secrets.mask(&resource.name);
        for name in &mut resource.within {
            *name = secrets.mask(name);
        }
        if let Some(error) = &mut resource.error {
            *error = secrets.mask(error);
        }
        for change in &mut resource.changes {
            if let Some(item) = &mut change.item {
                *item = secrets.mask(item);
            }
            mask_value(secrets, &mut change.old);
            mask_value(secrets, &mut change.new);
        }
    }
}

/// Say what is about to run and where, so that nobody waits without knowing that it began:
/// `applying init.cvl on web1 (Debian 13, caravel 0.8.0)`.
pub(super) fn announce(name: &str, facts: &Gathered, check: bool) {
    let (color, doing) = match check {
        true => (Color::Blue, "checking"),
        false => (Color::Green, "applying"),
    };
    let doing = output::paint(Stream::Out, color, doing);
    let what = match name {
        COMMAND_LINE => "code from -e",
        name => name,
    };
    let host = match facts.hostname() {
        host if host.is_empty() => String::new(),
        host => format!(" on {host}"),
    };
    let system = facts.system().map(|system| system + ", ");
    let system = system.unwrap_or_default();
    let version = env!("CARGO_PKG_VERSION");
    output::note(&format!("{doing} {what}{host} ({system}caravel {version})"));
}

/// How many members of one resource, such as files in a folder, are listed on screen.
const MEMBERS_SHOWN: usize = 20;

/// The most characters of a line about a resource on a terminal. Errors may be longer.
const WIDTH: usize = 120;

/// Properties whose values are shown. Not all are, as others may hold a password, such as the
/// options of a mount. A test knows for every resource which of its parameters are shown.
const SHOWN: [&str; 12] = [
    "ensure",
    "mode",
    "owner",
    "group",
    "uid",
    "gid",
    "shell",
    "commit",
    "value",
    "version",
    "strip",
    "persistent",
];

pub(super) fn print_resource(run: &Run, record: &ResourceReport) {
    // The summary ends with the error, which says more.
    if record.status == Status::Failed || record.status == Status::Unchanged && !run.verbose {
        return;
    }
    let status = record.status.word();
    let color = match record.status {
        Status::Unchanged => Color::Dim,
        Status::Changed => Color::Green,
        Status::WouldChange => Color::Blue,
        Status::Failed => Color::Red,
        Status::Skipped => Color::Bold,
    };
    let mask = |text: &str| run.ctx.secrets.mask(text);
    // Masked before anything is shortened, or a part of a secret could stay.
    let parts: Vec<String> = details(record).iter().map(|p| mask(p)).collect();
    let within: Vec<String> = record.within.iter().map(|w| mask(w)).collect();
    let place = match (&record.file, record.line) {
        (Some(file), Some(line)) if run.verbose => format!(" at {file}:{line}"),
        _ => String::new(),
    };
    // In a file or a pipe, everything must be there to be found.
    let room = match output::on_terminal() {
        true => WIDTH.saturating_sub(format!("{status}: {} ", record.kind).len()),
        false => usize::MAX,
    };
    let (name, rest) = fit(room, &mask(&record.name), &parts, &within, &place);
    let dim = |text: &str| output::paint(Stream::Out, Color::Dim, text);
    let text = match record.status {
        Status::Unchanged => dim(&format!("{} {name}{rest}", record.kind)),
        _ => format!("{} {name}{}", record.kind, dim(&rest)),
    };
    output::step(color, status, &text);
}

/// The same line for a report that is read again, from which secrets are gone already.
pub fn describe(record: &ResourceReport) -> String {
    let status = record.status.word();
    let (name, rest) = fit(
        usize::MAX,
        &record.name,
        &details(record),
        &record.within,
        "",
    );
    format!("{status}: {} {name}{rest}", record.kind)
}

/// What changed in the resource itself, and then in each of its members.
fn details(record: &ResourceReport) -> Vec<String> {
    let changes = &record.changes;
    if record.status == Status::Skipped {
        // An action such as `reload`. An `Exec` has only one.
        let actions = changes.iter().map(|c| c.property.to_string());
        return actions.filter(|_| record.kind != "Exec").collect();
    }
    // A new resource has all of its properties, and one that is gone has none.
    let whole = changes.iter().find(|c| {
        c.item.is_none() && c.property == "ensure" && (c.old == "absent" || c.new == "absent")
    });
    if let Some(change) = whole {
        return vec![what(&record.kind, change)];
    }
    let mut parts: Vec<(Option<&str>, Vec<String>)> = vec![];
    // An `Exec` that changed has run, and keys that came or went are in the content.
    let is = |property: &str| changes.iter().any(|c| c.property == property);
    let hidden = match record.kind.as_str() {
        "Exec" => "command",
        "AuthorizedKey" if is("added") || is("removed") => "content",
        _ => "",
    };
    // Of a new member too, that is all there is to say.
    let created = |item: &Option<String>| {
        let mut all = changes.iter().filter(|c| c.item == *item);
        all.any(|c| c.property == "ensure" && c.old == "absent")
    };
    for change in changes.iter().filter(|c| c.property != hidden) {
        if change.item.is_some() && change.property != "ensure" && created(&change.item) {
            continue;
        }
        let item = change.item.as_deref().filter(|item| *item != record.name);
        let text = what(&record.kind, change);
        match parts.last_mut().filter(|(last, _)| *last == item) {
            Some((_, texts)) => texts.push(text),
            None => parts.push((item, vec![text])),
        }
    }
    let parts = parts.into_iter().map(|(item, texts)| match item {
        Some(item) => format!("{item} {}", texts.join(", ")),
        None => texts.join(", "),
    });
    parts.collect()
}

/// A change in a word if there is one, and otherwise the property.
fn what(kind: &str, change: &Change) -> String {
    let was = change.old.as_str().unwrap_or_default();
    // It can also be "mounted, but not in /etc/fstab".
    let mounted = was.starts_with("mounted");
    let word = match &*change.property {
        "ensure" => match change.new.as_str() {
            Some("absent") => "removed",
            Some("running") => "started",
            Some("stopped") => "stopped",
            Some("mounted") if !mounted => "mounted",
            Some("unmounted") if mounted => "unmounted",
            _ if was == "absent" && kind == "Package" => "installed",
            _ if was == "absent" => "created",
            _ => return values(kind, change).unwrap_or_else(|| value(kind, change)),
        },
        "enable" if change.new == true => "enabled",
        "enable" => "disabled",
        "wanted" => "marked as wanted",
        "restart" => "restarted",
        "reload" => "reloaded",
        // Of a `Timer`.
        "command" => "run",
        // Of `Run::cannot_tell`.
        "unknown" if change.old == "" => return change.new.as_str().unwrap_or_default().into(),
        "added" | "removed" | "relabeled" => return format!("{} {}", change.new, change.property),
        _ => return value(kind, change),
    };
    word.to_string()
}

/// The property, with its values if they are worth showing: `mode 0600 -> 0644`.
fn value(kind: &str, change: &Change) -> String {
    match values(kind, change) {
        Some(values) => format!("{} {values}", change.property),
        None => change.property.to_string(),
    }
}

fn values(kind: &str, change: &Change) -> Option<String> {
    let short = |value: &Value| match value {
        Value::String(s) if change.property == "commit" => Some(s.chars().take(7).collect()),
        Value::String(s) => Some(s.clone()).filter(|s| s.chars().count() <= 40),
        Value::Number(n) => Some(n.to_string()),
        Value::Bool(b) => Some(b.to_string()),
        _ => None,
    };
    // Whoever writes a module in Rust says what is shown.
    // The type is all that a rule of SELinux holds.
    let is_rule = kind.starts_with("Selinux") && change.property == "type";
    if !SHOWN.contains(&&*change.property) && !kind.contains('.') && !is_rule {
        return None;
    }
    if change.new == caravel_devkit::common::SENSITIVE {
        return None;
    }
    let new: String = short(&change.new)?;
    Some(match short(&change.old) {
        Some(old) => format!("{old} -> {new}"),
        None => new,
    })
}

/// A resource's type and name for an error message, on one line and not too long. Masked before
/// it is shortened, or a part of a secret could stay.
pub(super) fn brief(secrets: &Session, kind: &str, name: &str) -> String {
    let name = secrets.mask(name);
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let name = match name.chars().count() {
        0..=60 => name,
        _ => shorten(&name, 60),
    };
    format!("{kind} {name}").trim_end().to_string()
}

/// The name, and what follows it, in at most `room` characters. Less important parts go first.
fn fit(
    room: usize,
    name: &str,
    parts: &[String],
    within: &[String],
    place: &str,
) -> (String, String) {
    let name = name.split_whitespace().collect::<Vec<_>>().join(" ");
    let count = |text: &str| text.chars().count();

    let listed = |shown: usize| match parts.len() - shown {
        _ if parts.is_empty() => String::new(),
        0 => format!(" ({})", parts.join("; ")),
        _ if shown == 0 => String::new(),
        more => format!(" ({}; +{more} more)", parts[..shown].join("; ")),
    };
    // The name of what it is in is often its own.
    let types: Vec<&str> = (within.iter())
        .map(|w| w.split_once(' ').map_or(w.as_str(), |(of, _)| of))
        .collect();
    let same = |w: &String| w.split_once(' ').is_some_and(|(_, n)| n == name);
    let whole: Vec<&str> = (within.iter().zip(&types))
        .map(|(w, of)| if same(w) { *of } else { w.as_str() })
        .collect();
    let inside = |of: &[&str]| match of {
        [] => String::new(),
        _ => format!(" in {}", of.join(" > ")),
    };

    let most = match room {
        usize::MAX => parts.len(),
        _ => parts.len().min(MEMBERS_SHOWN),
    };
    let mut choices = vec![];
    for within in [inside(&whole), inside(&types)] {
        for shown in (1.min(most)..=most).rev() {
            choices.push(format!("{}{within}{place}", listed(shown)));
        }
    }
    // Why matters more than where.
    if most > 0 {
        choices.push(format!("{}{place}", listed(1)));
    }
    choices.push(format!("{}{place}", inside(&types)));
    choices.push(inside(&types));
    choices.push(String::new());
    for rest in choices {
        if count(&name) + count(&rest) <= room {
            return (name, rest);
        }
    }
    (shorten(&name, room), String::new())
}

/// Cut a path in the middle, as its end matters most, and anything else at the end.
fn shorten(name: &str, room: usize) -> String {
    let all: Vec<char> = name.chars().collect();
    let kept = room.saturating_sub(3);
    let end = if name.starts_with('/') && !name.contains(' ') {
        kept * 2 / 3
    } else {
        0
    };
    let start = all.iter().take(kept - end).collect::<String>();
    let end = all[all.len().saturating_sub(end)..]
        .iter()
        .collect::<String>();
    format!("{start}...{end}")
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn brackets(kind: &str, status: Status, changes: Vec<Change>) -> String {
        let record = ResourceReport {
            kind: kind.into(),
            name: "x".into(),
            file: None,
            line: None,
            within: vec![],
            status,
            changes,
            error: None,
            started_at: String::new(),
            duration_ms: 0,
        };
        details(&record).join("; ")
    }

    #[test]
    fn the_details_say_what_happened() {
        let c = |property: &'static str, old: Value, new: Value| Change::new(property, old, new);
        let ensure = |old: &str, new: &str| c("ensure", json!(old), json!(new));
        let content = || c("content", json!("a"), json!("b"));
        for (kind, changes, wanted) in [
            (
                "File",
                vec![ensure("absent", "present"), content()],
                "created",
            ),
            ("File", vec![ensure("file", "absent")], "removed"),
            (
                "File",
                vec![content(), c("mode", json!("0600"), json!("0644"))],
                "content, mode 0600 -> 0644",
            ),
            (
                "File",
                vec![
                    ensure("absent", "file").of("a"),
                    ensure("file", "absent").of("b"),
                    content().of("c"),
                ],
                "a created; b removed; c content",
            ),
            (
                "Sysctl",
                vec![
                    c("value", json!("0"), json!("1")),
                    ensure("absent", "present").of("/etc/a"),
                    content().of("/etc/a"),
                    c("mode", json!(null), json!("0644")).of("/etc/a"),
                    content().of("/etc/b"),
                ],
                "value 0 -> 1; /etc/a created; /etc/b content",
            ),
            (
                "SelinuxLabel",
                vec![c("type", json!("var_t"), json!("bin_t"))],
                "type var_t -> bin_t",
            ),
            (
                "SelinuxLabel",
                vec![c("relabeled", json!(null), json!(3))],
                "3 relabeled",
            ),
            (
                "Mount",
                vec![c("type", json!("ext4"), json!("xfs"))],
                "type",
            ),
            (
                "AuthorizedKey",
                vec![
                    content(),
                    c("added", json!(null), json!(2)),
                    c("removed", json!(null), json!(1)),
                ],
                "2 added, 1 removed",
            ),
            ("AuthorizedKey", vec![content()], "content"),
            (
                "Package",
                vec![ensure("absent", "present").of("x")],
                "installed",
            ),
            (
                "Package",
                vec![
                    ensure("absent", "present").of("a"),
                    ensure("1.2", "absent").of("b"),
                ],
                "a installed; b removed",
            ),
            ("Package", vec![ensure("1.2", "1.3").of("x")], "1.2 -> 1.3"),
            (
                "Service",
                vec![
                    ensure("stopped", "running"),
                    c("enable", json!(false), json!(true)),
                ],
                "started, enabled",
            ),
            (
                "Service",
                vec![
                    c("daemon-reload", json!("needed"), json!("done")),
                    c("reload", json!("running"), json!("reloaded")),
                ],
                "daemon-reload, reloaded",
            ),
            (
                "Exec",
                vec![c("command", json!("pending"), json!("run"))],
                "",
            ),
            // It may hold a password.
            (
                "Mount",
                vec![c("options", json!("password=one"), json!("password=two"))],
                "options",
            ),
            (
                "Mount",
                vec![
                    ensure("absent", "mounted"),
                    c("source", json!(null), json!("a")),
                ],
                "mounted",
            ),
            (
                "Mount",
                vec![ensure("mounted, but not in /etc/fstab", "mounted")],
                "mounted, but not in /etc/fstab -> mounted",
            ),
            (
                "GitRepo",
                vec![c(
                    "commit",
                    json!("0123456789abcdef"),
                    json!("fedcba9876543210"),
                )],
                "commit 0123456 -> fedcba9",
            ),
        ] {
            assert_eq!(brackets(kind, Status::Changed, changes.clone()), wanted);
            assert_eq!(brackets(kind, Status::WouldChange, changes), wanted);
        }
        let run = || vec![c("command", json!("pending"), json!("run"))];
        assert_eq!(brackets("Timer", Status::Changed, run()), "run");
        let action = |name: &'static str| vec![c(name, json!(null), json!(null))];
        assert_eq!(brackets("Timer", Status::Skipped, action("run")), "run");
        assert_eq!(
            brackets("Service", Status::Skipped, action("reload")),
            "reload"
        );
        assert_eq!(brackets("Exec", Status::Skipped, action("run")), "");
    }

    #[test]
    fn a_line_never_exceeds_its_room() {
        let text = |n: usize| "x".repeat(n);
        for name in [5, 60, 100, 150, 400] {
            for (parts, within) in [(0, 0), (1, 1), (30, 0), (30, 2)] {
                let parts = vec![text(15); parts];
                let within = vec![format!("web.Site {}", text(30)); within];
                for name in [format!("/{}", text(name)), format!("echo {}", text(name))] {
                    let (short, rest) = fit(100, &name, &parts, &within, " at a.cvl:1");
                    let length = short.chars().count() + rest.chars().count();
                    assert!(length <= 100, "{length}: {short}{rest}");
                }
            }
        }
        let path = format!("/etc/{}/site.conf", text(200));
        let (short, _) = fit(100, &path, &[], &[], "");
        assert!(short.starts_with("/etc/") && short.ends_with("/site.conf"));
        assert_eq!(fit(usize::MAX, &path, &[], &[], "").0, path);
        assert_eq!(fit(100, "a\n  b", &[], &[], "").0, "a b");
    }

    #[test]
    fn why_stays_longer_than_where() {
        let within = ["a_module.With_a_long_name shop".to_string()];
        let reason = ["/etc/systemd/system/shop.timer content".to_string()];
        let rest = |room| fit(room, "shop", &reason, &within, "").1;
        assert!(rest(80).ends_with("content) in a_module.With_a_long_name"));
        assert_eq!(rest(60), " (/etc/systemd/system/shop.timer content)");
    }

    #[test]
    fn what_a_resource_is_in_is_not_repeated() {
        let within = ["motd.Banner /etc/motd".to_string()];
        let inside = |name| fit(100, name, &[], &within, "").1;
        assert_eq!(inside("/etc/motd"), " in motd.Banner");
        assert_eq!(inside("/x"), " in motd.Banner /etc/motd");
    }

    /// Whoever adds a resource or a parameter has to decide whether people may see its values, on
    /// screen and in the logs. This fails until it is in one of the two lists.
    #[test]
    fn what_is_shown_was_decided_for_every_parameter() {
        let shown = [
            ("File", "ensure group mode owner"),
            ("FileLine", "ensure"),
            ("Exec", ""),
            ("Package", "ensure version"),
            ("PackageRepo", "ensure group mode owner"),
            ("Archive", "ensure group owner strip"),
            ("GitRepo", "ensure owner"),
            ("Service", "ensure"),
            ("Timer", "ensure group mode owner persistent"),
            ("Cron", "ensure group mode"),
            ("Mount", "ensure"),
            ("Sysctl", "ensure group mode owner value"),
            ("SelinuxLabel", "ensure type"),
            ("SelinuxPort", "ensure type"),
            ("SelinuxBoolean", "value"),
            ("Group", "ensure gid"),
            ("User", "ensure group shell uid"),
            ("AuthorizedKey", "ensure group mode owner"),
        ];
        // They can hold a password, are long, or say how to do it and not what is there.
        let hidden = "\
            after all architectures before command comment components content create_home \
            creates cwd delay enable environment exact exact_groups expires force groups \
            home keep key key_fingerprint keys line locked match max_size metalink mirrorlist \
            name names on_demand onlyif options pass password path port protocol purge ref \
            refresh reload_if remove_home replace restart_if returns schedule sha256 shallow \
            source ssh_key submodules suites system target template timeout tries type \
            unless unsigned url user validate vars \
            ";
        let hidden: Vec<&str> = hidden.split_whitespace().collect();
        let kinds = crate::docs::resources();
        assert_eq!(kinds.len(), shown.len(), "a resource without a line above");
        for kind in kinds {
            let fields = crate::schema::fields(&kind.params);
            let own = fields.iter().filter(|f| !f.meta());
            let (mut yes, no): (Vec<_>, Vec<_>) = own.map(|f| f.name.as_str()).partition(|name| {
                let change = Change::new(name.to_string(), json!(1), json!(2));
                values(&kind.name, &change).is_some()
            });
            yes.sort_unstable();
            let expected = shown.iter().find(|(name, _)| *name == kind.name);
            assert_eq!(
                expected,
                Some(&(kind.name.as_str(), yes.join(" ").as_str()))
            );
            for name in no {
                assert!(
                    hidden.contains(&name),
                    "decide about {name} of {}",
                    kind.name
                );
            }
        }
    }
}
