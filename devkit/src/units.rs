//! Sizes and lengths of time, as people write them. The same everywhere in Caravel.

use std::time::Duration;

use anyhow::{Result, bail};

/// Read a size such as `100MB`, or `0`.
pub fn size(text: &str) -> Result<u64> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "" if digits == "0" => 1,
        "B" => 1,
        "kB" | "KB" => 1000,
        "MB" => 1_000_000,
        "GB" => 1_000_000_000,
        _ => 0,
    };
    let bytes = digits.parse::<u64>().ok().and_then(|n| n.checked_mul(unit));
    match bytes.filter(|_| unit > 0) {
        Some(bytes) => Ok(bytes),
        None => bail!("{text:?} is not a size; write it as 500kB, 100MB or 1GB, or 0 for none"),
    }
}

/// The opposite, such as `100MB`.
pub fn show_size(bytes: u64) -> String {
    let units = [(1_000_000_000, "GB"), (1_000_000, "MB"), (1000, "kB")];
    let fits = units
        .iter()
        .find(|(unit, _)| bytes > 0 && bytes.is_multiple_of(*unit));
    let (unit, name) = fits.unwrap_or(&(1, "B"));
    format!("{}{name}", bytes / unit)
}

/// Read a length of time such as `30m`.
pub fn length(text: &str) -> Result<Duration> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "s" => 1,
        "m" | "min" => 60,
        "h" => 3600,
        "d" => 86400,
        "w" => 7 * 86400,
        _ => 0,
    };
    let seconds = digits.parse::<u64>().ok().and_then(|n| n.checked_mul(unit));
    // At most a century, so that a sum with it cannot overflow.
    match seconds.filter(|s| (1..=36_500 * 86400).contains(s)) {
        Some(seconds) => Ok(Duration::from_secs(seconds)),
        None => bail!("{text:?} is not a length of time; write it as 45s, 30m, 2h or 1d"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        let bytes = |text| size(text).ok();
        assert_eq!((bytes("0"), bytes("500kB")), (Some(0), Some(500_000)));
        assert_eq!(
            (bytes("2MB"), bytes("1GB")),
            (Some(2_000_000), Some(1_000_000_000))
        );
        assert_eq!(bytes("12B"), Some(12));
        for text in ["1GB", "1500MB", "12kB", "1001B", "0B"] {
            assert_eq!(show_size(size(text).unwrap()), text);
        }
        for wrong in [
            "",
            "100",
            "MB",
            "-1MB",
            "1.5GB",
            "1 GB",
            "1TB",
            "99999999999999GB",
        ] {
            assert_eq!(bytes(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn lengths_of_time() {
        let seconds = |text| length(text).map(|t| t.as_secs()).ok();
        assert_eq!((seconds("45s"), seconds("30m")), (Some(45), Some(1800)));
        assert_eq!(seconds("30min"), Some(1800));
        assert_eq!((seconds("2h"), seconds("1d")), (Some(7200), Some(86400)));
        assert_eq!(seconds("4w"), Some(28 * 86400));
        for wrong in ["", "0s", "5", "m", "-1m", "1.5h", "2 h", "1y", "9999999d"] {
            assert_eq!(seconds(wrong), None, "{wrong}");
        }
    }
}
