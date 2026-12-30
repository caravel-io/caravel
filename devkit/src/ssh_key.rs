//! Public keys of SSH.

/// Whether `blob`, which is the decoded text of a key, is whole: a series of values, each after its length, the first of which is
/// the key type.
pub fn is_whole(blob: &[u8], kind: &[u8]) -> bool {
    let mut rest = blob;
    let mut values = vec![];
    while !rest.is_empty() {
        let Some((length, after)) = rest.split_first_chunk::<4>() else {
            return false;
        };
        let Some((value, after)) = after.split_at_checked(u32::from_be_bytes(*length) as usize)
        else {
            return false;
        };
        values.push(value);
        rest = after;
    }
    if values.first() != Some(&kind) {
        return false;
    }
    // One that was cut off between two values. There can be types that are not known here.
    match kind {
        b"ssh-ed25519" => values.len() == 2 && values[1].len() == 32,
        b"ssh-rsa" => values.len() == 3,
        _ if kind.starts_with(b"ecdsa-sha2-") => values.len() == 3,
        _ => values.len() > 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_key_that_was_cut_off_is_not_whole() {
        let value = |v: &[u8]| [&(v.len() as u32).to_be_bytes()[..], v].concat();
        let whole = [value(b"ssh-ed25519"), value(&[7; 32])].concat();
        assert!(is_whole(&whole, b"ssh-ed25519"));
        for end in 0..whole.len() {
            assert!(!is_whole(&whole[..end], b"ssh-ed25519"), "{end}");
        }
        assert!(!is_whole(&whole, b"ssh-rsa"));
        let rsa = [value(b"ssh-rsa"), value(&[1, 0, 1]), value(&[9; 256])];
        assert!(is_whole(&rsa.concat(), b"ssh-rsa"));
        assert!(!is_whole(&rsa[..2].concat(), b"ssh-rsa"));
    }
}
