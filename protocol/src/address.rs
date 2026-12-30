//! What the address of a download or a repository says: whether it holds a password, and whether it is safe.

/// Leave the user and password in `address` out of `text`, which may be the address itself, or a
/// message of git about it.
pub fn without_password(text: &str, address: &str) -> String {
    let user = address.split_once("://").and_then(|(scheme, rest)| {
        let host = rest.split('/').next().unwrap_or(rest);
        // `ssh://git@...` is part of the address, and holds no secret.
        host.rfind('@')
            .filter(|_| scheme != "ssh")
            .map(|at| &rest[..=at])
    });
    match user {
        Some(user) => text.replace(user, ""),
        None => text.into(),
    }
}

/// The name or address of a host as it is in a URL, or before a port.
pub fn host_in_address(host: &str) -> String {
    match host.contains(':') {
        true => format!("[{host}]"),
        false => host.into(),
    }
}

/// Whether someone on the network could change what this address sends.
pub fn is_unencrypted(address: &str) -> bool {
    ["http://", "git://", "ftp://"]
        .iter()
        .any(|p| address.starts_with(p))
}

/// Whether this is a web address with a password in it.
pub fn has_password(address: &str) -> bool {
    let Some((scheme, rest)) = address.split_once("://") else {
        return false;
    };
    let host = rest.split('/').next().unwrap_or_default();
    let user = host.rsplit_once('@').map(|(user, _)| user);
    scheme.starts_with("http") && user.is_some_and(|u| u.contains(':'))
}

/// Whether this is a commit with all of its digits.
pub fn is_commit(name: &str) -> bool {
    matches!(name.len(), 40 | 64) && name.bytes().all(|b| b.is_ascii_hexdigit())
}
