//! What a run shows on screen, and keeping secrets out of it and of the report.

use serde_json::Value;

use crate::report::{Report, ResourceReport, Status};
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
    if let Some(error) = &mut report.error {
        *error = secrets.mask(error);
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
            mask_value(secrets, &mut change.old);
            mask_value(secrets, &mut change.new);
        }
    }
}

/// How many members of one resource, such as files in a folder, are listed on screen.
const MEMBERS_SHOWN: usize = 20;

pub(super) fn print_resource(secrets: &Session, record: &ResourceReport) {
    let label = match record.status {
        Status::Unchanged => return,
        Status::Changed => "changed",
        Status::WouldChange => "would change",
        Status::Failed => "FAILED",
        Status::Skipped => "not run",
    };
    // What changed in the resource itself, then in each of its members.
    let mut parts: Vec<(Option<&str>, Vec<&str>)> = vec![];
    for change in &record.changes {
        let item = change.item.as_deref();
        // Deleting is worth more than the name of the property.
        let what = if item.is_some() && change.property == "ensure" && change.new == "absent" {
            "removed"
        } else {
            &change.property
        };
        match parts.last_mut().filter(|(last, _)| *last == item) {
            Some((_, properties)) => properties.push(what),
            None => parts.push((item, vec![what])),
        }
    }
    let mut shown: Vec<String> = (parts.iter().take(MEMBERS_SHOWN))
        .map(|(item, properties)| match item {
            Some(item) => format!("{}: {}", secrets.mask(item), properties.join(", ")),
            None => properties.join(", "),
        })
        .collect();
    if parts.len() > MEMBERS_SHOWN {
        shown.push(format!("and {} more", parts.len() - MEMBERS_SHOWN));
    }
    let within = match record.within.as_slice() {
        [] => String::new(),
        all => format!(", in {}", secrets.mask(&all.join(" > "))),
    };
    say!(
        "{label}: {} {} ({}){within}",
        record.kind,
        secrets.mask(&record.name),
        shown.join("; ")
    );
}
