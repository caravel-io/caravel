//! Moments and lengths of time, as people read and write them.

use std::time::{Duration, SystemTime};

use anyhow::{Result, bail};
use time::{OffsetDateTime, UtcOffset};

/// To the second, which is all that anyone wants to see.
pub fn now() -> OffsetDateTime {
    let now = OffsetDateTime::now_utc();
    now.replace_nanosecond(0).unwrap_or(now)
}

/// Milliseconds since 1970, for the names of files that are kept in order.
pub fn millis() -> u128 {
    let since = SystemTime::UNIX_EPOCH.elapsed();
    since.unwrap_or_default().as_millis()
}

/// Read a length of time such as `30m`.
pub fn length(text: &str) -> Result<Duration> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "s" => 1,
        "m" | "min" => 60,
        "h" => 3600,
        "d" => 86400,
        _ => 0,
    };
    let seconds = digits.parse::<u64>().ok().and_then(|n| n.checked_mul(unit));
    // At most a century, so that a sum with it cannot overflow.
    match seconds.filter(|s| (1..=36_500 * 86400).contains(s)) {
        Some(seconds) => Ok(Duration::from_secs(seconds)),
        None => bail!("{text:?} is not a length of time; write it as 45s, 30m, 2h or 1d"),
    }
}

fn local(time: OffsetDateTime) -> OffsetDateTime {
    time.to_offset(UtcOffset::local_offset_at(time).unwrap_or(UtcOffset::UTC))
}

/// A moment with its date, also if that is today, so that those in a list line up.
pub fn with_date(time: OffsetDateTime) -> String {
    let local = local(time);
    let zone = if local.offset().is_utc() { " UTC" } else { "" };
    let (hour, minute) = (local.hour(), local.minute());
    format!("{} {hour:02}:{minute:02}{zone}", local.date())
}

/// A moment, in the time zone of this machine if that is known.
pub fn readable(time: OffsetDateTime) -> String {
    let local = local(time);
    let today = OffsetDateTime::now_utc().to_offset(local.offset()).date();
    let clock = format!("{:02}:{:02}", local.hour(), local.minute());
    let zone = if local.offset().is_utc() { " UTC" } else { "" };
    match local.date() == today {
        true => format!("{clock}{zone}"),
        false => format!("{} {clock}{zone}", local.date()),
    }
}

/// A length of time, in its largest unit.
pub fn short(time: Duration) -> String {
    match time.as_secs() {
        s @ 0..120 => format!("{s} s"),
        s @ 120..7200 => format!("{} min", s / 60),
        s @ 7200..172_800 => format!("{} h", s / 3600),
        s => format!("{} days", s / 86400),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lengths_of_time() {
        let short = |s| short(Duration::from_secs(s));
        assert_eq!((short(40), short(130)), ("40 s".into(), "2 min".into()));
        assert_eq!(
            (short(9000), short(200_000)),
            ("2 h".into(), "2 days".into())
        );
        let seconds = |text| length(text).map(|t| t.as_secs()).ok();
        assert_eq!((seconds("45s"), seconds("30m")), (Some(45), Some(1800)));
        assert_eq!(seconds("30min"), Some(1800));
        assert_eq!((seconds("2h"), seconds("1d")), (Some(7200), Some(86400)));
        for wrong in ["", "0s", "5", "m", "-1m", "1.5h", "2 h", "1w", "9999999d"] {
            assert_eq!(seconds(wrong), None, "{wrong}");
        }
    }
}
