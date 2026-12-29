//! Sizes, as people write them.

use anyhow::{Result, bail};

/// Read a size such as `100MB`, or `0`.
pub fn parse(text: &str) -> Result<u64> {
    let digits = text.trim_end_matches(|c: char| c.is_ascii_alphabetic());
    let unit = match &text[digits.len()..] {
        "" if digits == "0" => 1,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes() {
        let bytes = |text| parse(text).ok();
        assert_eq!((bytes("0"), bytes("500kB")), (Some(0), Some(500_000)));
        assert_eq!(
            (bytes("2MB"), bytes("1GB")),
            (Some(2_000_000), Some(1_000_000_000))
        );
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
}
