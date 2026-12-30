//! Reads the reports of hosts. A host can send anything, so nothing is taken over unchecked, and
//! nothing small can become very large.

use std::io::{self, Read as _};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::messages::{MOST_FACTS, MOST_UNPACKED};
use caravel_protocol::report::{Mode, Status, Summary};
use flate2::read::GzDecoder;
use serde::Deserialize;
use serde_json::Value;
use serde_json::value::RawValue;
use time::OffsetDateTime;
use time::format_description::well_known::Rfc3339;

use crate::db::{NewRun, Run};
use crate::packages;

/// The most that is kept of the resources of one run. These, and the facts, are read as a tree, which takes much more memory
/// than the text.
const MOST_DETAILS: usize = 1024 * 1024;

/// What the server needs of a report. The rest is ignored, as hosts may have a newer version.
#[derive(Deserialize)]
struct Incoming<'a> {
    run_id: uuid::Uuid,
    caravel_version: String,
    manifest: Option<String>,
    mode: Mode,
    finished_at: String,
    duration_ms: u64,
    status: Status,
    error: Option<String>,
    summary: Summary,
    #[serde(borrow)]
    resources: &'a RawValue,
    #[serde(borrow)]
    facts: &'a RawValue,
    #[serde(default, borrow, deserialize_with = "packages::field")]
    packages: Option<Option<&'a RawValue>>,
}

/// Unpack a report, and stop as soon as it is too large.
fn unpack(packed: impl io::Read) -> Result<String> {
    let mut text = String::new();
    let limit = MOST_UNPACKED as u64 + 1;
    GzDecoder::new(packed)
        .take(limit)
        .read_to_string(&mut text)
        .context("the report is not compressed text")?;
    if text.len() > MOST_UNPACKED {
        bail!("the report is too large");
    }
    Ok(text)
}

/// Unpack and check a report.
pub fn read(packed: &[u8]) -> Result<NewRun> {
    let text = unpack(packed)?;
    let report: Incoming = serde_json::from_str(&text).context("this is not a report")?;
    let facts = report.facts.get();
    // The run counts without them too, and is shown.
    let facts = Some(facts).filter(|facts| facts.len() <= MOST_FACTS);
    // This also refuses what is nested too deeply to be read again.
    let tree: Value = serde_json::from_str(facts.unwrap_or("{}")).context("reading the facts")?;
    if !tree.is_object() {
        bail!("the facts are not a table");
    }
    let os = |key: &str| tree["os"][key].as_str();
    let system = os("name").map(|name| format!("{name} {}", os("version").unwrap_or_default()));
    let resources = report.resources.get();
    let resources = match resources.len() {
        // The counts still say that there was something.
        n if n > MOST_DETAILS => None,
        _ => {
            let list: Vec<Value> =
                serde_json::from_str(resources).context("reading the resources")?;
            (!list.is_empty()).then(|| resources.to_string())
        }
    };
    let finished_at = OffsetDateTime::parse(&report.finished_at, &Rfc3339);
    Ok(NewRun {
        run: Run {
            run_id: report.run_id.to_string(),
            finished_at: finished_at.context("reading finished_at")?,
            duration_ms: report.duration_ms,
            mode: report.mode,
            status: report.status,
            manifest: report.manifest.map(|m| cut(&m, 1000)),
            error: report.error.map(|e| cut(&e, 10_000)),
            summary: report.summary,
            resources: None,
        },
        resources,
        facts: facts.map(str::to_string),
        version: cut(&report.caravel_version, 50),
        system: system.map(|s| cut(s.trim(), 100)),
        packages: packages::read(report.packages)?,
    })
}

fn cut(text: &str, most: usize) -> String {
    text.chars().take(most).collect()
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;

    use flate2::Compression;
    use flate2::write::GzEncoder;
    use serde_json::json;

    use super::*;

    fn pack(text: &str) -> Vec<u8> {
        let mut packed = GzEncoder::new(vec![], Compression::fast());
        packed.write_all(text.as_bytes()).unwrap();
        packed.finish().unwrap()
    }

    fn report() -> Value {
        json!({
            "schema_version": 1, "run_id": uuid::Uuid::nil(), "caravel_version": "9", "new": 1,
            "manifest": "a.cvl", "mode": "apply", "finished_at": "2026-12-27T10:00:00Z",
            "duration_ms": 5, "status": "changed", "error": null,
            "summary": {"total":1,"unchanged":0,"changed":1,"would_change":0,"failed":0,"skipped":0},
            "resources": [{"type": "File", "status": "changed"}],
            "facts": {"os": {"name": "Debian", "version": "13"}},
        })
    }

    #[test]
    fn a_report_is_read() {
        let new = read(&pack(&report().to_string())).unwrap();
        assert_eq!(new.system.as_deref(), Some("Debian 13"));
        assert_eq!(new.run.summary.changed, 1);
        assert_eq!(
            new.resources.unwrap(),
            r#"[{"type":"File","status":"changed"}]"#
        );
    }

    #[test]
    fn rubbish_is_refused() {
        let with = |key: &str, value: Value| {
            let mut report = report();
            report[key] = value;
            report.to_string()
        };
        // Deep enough to overflow the stack of a careless reader.
        let deep = format!("{}{}", "[".repeat(100_000), "]".repeat(100_000));
        let deep = |key: &str| with(key, json!("DEEP")).replace("\"DEEP\"", &deep);
        for (text, why) in [
            (String::new(), "not a report"),
            ("{}".into(), "not a report"),
            (with("run_id", json!("../../x")), "not a report"),
            (with("status", json!("great")), "not a report"),
            (with("duration_ms", json!(-1)), "not a report"),
            (with("finished_at", json!("yesterday")), "finished_at"),
            (with("facts", json!([1])), "not a table"),
            (with("resources", json!({})), "the resources"),
            (with("facts", json!({"x": "x".repeat(MOST_FACTS)})), "ok"),
            (deep("facts"), "the facts"),
            (deep("resources"), "the resources"),
            (deep("unknown"), "ok"),
        ] {
            match read(&pack(&text)) {
                Ok(_) => assert_eq!(why, "ok"),
                Err(e) => assert!(format!("{e:#}").contains(why), "{why}: {e:#}"),
            }
        }
        assert!(read(b"plain").is_err());
        // A few kilobytes that would become very many. Most of it must not even be looked at.
        let bomb = pack(&" ".repeat(10 * MOST_UNPACKED));
        assert!(bomb.len() < MOST_UNPACKED / 10);
        let mut rest = &bomb[..];
        assert!(
            unpack(&mut rest)
                .unwrap_err()
                .to_string()
                .contains("too large")
        );
        assert!(rest.len() > bomb.len() / 2, "unpacked all of it");
    }

    #[test]
    fn too_many_details_are_left_out() {
        let mut report = report();
        report["resources"] = json!(vec!["x".repeat(1000); 2000]);
        report["error"] = json!("é".repeat(20_000));
        let new = read(&pack(&report.to_string())).unwrap();
        assert!(new.resources.is_none() && new.facts.is_some());
        assert_eq!(new.run.error.unwrap().chars().count(), 10_000);
    }
}
