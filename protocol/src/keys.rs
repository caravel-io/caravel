//! What a private key or another secret of Caravel looks like, to keep it out of places where others can read it.

use crate::messages::{AccessToken, Psk};

const PSK: &str = "a pre-shared key";
const TOKEN: &str = "an access token";
const AGE: &str = "a private key for secrets";
const PEM: &str = "a private key";

/// What kind of key is in a text that somebody typed or pasted, also if it is only the beginning of one. Nobody means to write that, so it
/// may be found too often.
pub fn begun_in(text: &str) -> Option<&'static str> {
    let small = text.to_lowercase();
    let pem = small.contains("-----begin") && small.contains("private key");
    [
        (small.contains("cvl1-"), PSK),
        (small.contains("cvlt1-"), TOKEN),
        (small.contains("age-secret-key-"), AGE),
        (pem, PEM),
    ]
    .into_iter()
    .find_map(|(found, what)| found.then_some(what))
}

/// What kind of key is in a file, if there is a whole one. A file that only explains what they look like has none.
pub fn whole_in(text: &str) -> Option<&'static str> {
    let is_part = |c: char| c.is_ascii_alphanumeric() || c == '-' || c == '_';
    let found = text.split(|c| !is_part(c)).find_map(|word| {
        let upper = word.to_ascii_uppercase();
        if AccessToken::parse(word).is_ok() {
            Some(TOKEN)
        } else if Psk::parse(word).is_ok() {
            Some(PSK)
        } else if upper.starts_with("AGE-SECRET-KEY-1") && upper.len() == 74 {
            Some(AGE)
        } else {
            None
        }
    });
    found.or_else(|| has_pem(text).then_some(PEM))
}

/// Whether there is a private key as OpenSSL, OpenSSH and PGP write it, with or without a password of its own.
fn has_pem(text: &str) -> bool {
    text.split("-----BEGIN ").skip(1).any(|block| {
        let Some((kind, rest)) = block.split_once("-----") else {
            return false;
        };
        // The shortest one, for Ed25519, has a line of 64.
        let is_data = |c: char| c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '=');
        let body = rest.split("-----").next().unwrap_or_default();
        let mut lines = body.split(|c| !is_data(c));
        kind.contains("PRIVATE KEY") && kind.len() < 40 && lines.any(|line| line.len() >= 40)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn text_about_keys_is_none() {
        let pem = |kind: &str| format!("-----BEGIN {kind}-----\n{}\n", "Ab1+".repeat(16));
        assert_eq!(whole_in(&pem("EC PRIVATE KEY")), Some(PEM));
        for text in [
            "a file with -----BEGIN PRIVATE KEY----- at its top",
            "-----BEGIN OPENSSH PRIVATE KEY-----\n...\n-----END OPENSSH PRIVATE KEY-----\n",
            "AGE-SECRET-KEY-1...",
            "caravel.secret(\"cvl1-...\")",
            &pem("PUBLIC KEY"),
            &pem("CERTIFICATE"),
        ] {
            assert_eq!(whole_in(text), None, "{text}");
        }
        assert_eq!(begun_in("mysql -psecret; cat /etc/ssl/private.pem"), None);
    }
}
