//! The passwords of admins, and the other secrets that let someone in.

use anyhow::{Result, anyhow, bail};
use aws_lc_rs::constant_time::verify_slices_are_equal;
use caravel_protocol::messages::{self as protocol, sha256};

use crate::rights::Role;

/// Someone whom the provider knows.
#[derive(Debug, PartialEq)]
pub struct Person {
    /// What the provider calls them forever. A name can change, and go to someone else.
    pub subject: String,
    pub name: String,
    /// `None` if nothing that the provider says gives them one.
    pub role: Option<Role>,
    /// What the provider sent, for an admin who wonders why somebody has no role.
    pub said: String,
}

/// The shortest password. NIST SP 800-63B asks for this many if there is no second factor.
pub const SHORTEST: usize = 15;
const LONGEST: usize = 256;

/// The cost of guessing: 2^15 * 8 * 128 bytes = 32 MB, three times over. Stored with each password, so
/// that it can be raised later.
const COST: (u8, u32, u32) = (15, 8, 3);

/// Check and tidy what someone signs in as.
pub fn name(name: &str) -> Result<String> {
    let name = name.trim().to_lowercase();
    let allowed = |c: char| c.is_ascii_alphanumeric() || "-_.@".contains(c);
    let fine = (1..=64).contains(&name.len())
        && name.chars().all(allowed)
        && name.starts_with(|c: char| c.is_ascii_alphanumeric());
    match fine {
        true => Ok(name),
        false => bail!("a name is made of letters, digits, `-`, `_`, `.` and `@`"),
    }
}

/// A new secret of 256 random bits, for a link, a session or a token.
pub fn secret() -> Result<String> {
    protocol::nonce()
}

/// Whether this looks like what [`secret`] makes.
pub fn is_secret(text: &str) -> bool {
    text.len() == 64 && text.bytes().all(|b| b.is_ascii_hexdigit())
}

/// Under which such a secret is stored. It cannot be guessed, so this need not be slow, and looking it
/// up by its hash tells nobody anything by how long it takes.
pub fn hash(secret: &str) -> String {
    hex::encode(sha256(secret.as_bytes()))
}

/// Whether two texts are the same, without telling by the time it takes where they differ.
pub fn same(a: &str, b: &str) -> bool {
    verify_slices_are_equal(a.as_bytes(), b.as_bytes()).is_ok()
}

/// Why a password is not good enough, if so.
pub fn weakness(name: &str, password: &str) -> Option<String> {
    let mut characters: Vec<char> = password.chars().collect();
    if characters.len() < SHORTEST {
        return Some(format!(
            "The password needs at least {SHORTEST} characters. A few words make a good one."
        ));
    }
    if password.len() > LONGEST {
        return Some("The password is too long.".into());
    }
    characters.sort_unstable();
    characters.dedup();
    if characters.len() < 5 || password.to_lowercase().replace(name, "").len() < SHORTEST / 2 {
        return Some("The password is too easy to guess.".into());
    }
    None
}

fn derive(password: &str, salt: &[u8], cost: (u8, u32, u32)) -> Result<String> {
    let params = scrypt::Params::new(cost.0, cost.1, cost.2).map_err(|e| anyhow!("scrypt: {e}"))?;
    let mut key = [0; 32];
    scrypt::scrypt(password.as_bytes(), salt, &params, &mut key)
        .map_err(|e| anyhow!("scrypt: {e}"))?;
    Ok(hex::encode(key))
}

/// What is stored of a password: `scrypt$15$8$3$<salt>$<key>`. Takes about a tenth of a second.
pub fn protect(password: &str) -> Result<String> {
    let salt = secret()?;
    let (n, r, p) = COST;
    let key = derive(password, salt.as_bytes(), COST)?;
    Ok(format!("scrypt${n}${r}${p}${salt}${key}"))
}

/// Whether this is the password. Without one to compare with, it takes as long, so that nobody finds
/// out which names there are.
pub fn is_password(password: &str, stored: Option<&str>) -> Result<bool> {
    // Nobody has one so long, and working on it would take time.
    if password.len() > LONGEST {
        return Ok(false);
    }
    let Some(stored) = stored else {
        derive(password, &[0; 64], COST)?;
        return Ok(false);
    };
    let parts: Vec<&str> = stored.split('$').collect();
    let ["scrypt", n, r, p, salt, key] = parts[..] else {
        bail!("a password in the database is damaged");
    };
    let cost = (n.parse()?, r.parse()?, p.parse()?);
    Ok(same(&derive(password, salt.as_bytes(), cost)?, key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn passwords() {
        let stored = protect("correct horse battery").unwrap();
        assert!(!stored.contains("horse"));
        assert_ne!(stored, protect("correct horse battery").unwrap(), "salted");
        assert!(is_password("correct horse battery", Some(&stored)).unwrap());
        assert!(!is_password("correct horse batterY", Some(&stored)).unwrap());
        assert!(!is_password("", None).unwrap());
        assert!(!is_password(&"x".repeat(10_000), Some(&stored)).unwrap());
        assert!(is_password("x", Some("plain")).is_err());

        assert_eq!(weakness("blackbeard", "correct horse battery"), None);
        assert_eq!(weakness("blackbeard", "ööö ßßß äää üüü xyz"), None);
        for weak in ["short", "aaaaaaaaaaaaaaaaaaaa", &"x1y2z3".repeat(100)] {
            assert!(weakness("blackbeard", weak).is_some(), "{weak}");
        }
        assert!(weakness("edward.teach", "edward.teach123").is_some());
    }

    #[test]
    fn names() {
        assert_eq!(
            name(" Blackbeard@Example.org").unwrap(),
            "blackbeard@example.org"
        );
        for wrong in ["", "a b", "-x", "<b>", "é", &"a".repeat(65)] {
            assert!(name(wrong).is_err(), "{wrong}");
        }
    }
}
