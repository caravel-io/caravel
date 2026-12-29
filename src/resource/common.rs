//! What several resources need. Most of it is in `caravel-devkit`, which modules use too.

use std::ffi::OsStr;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{Context as _, Result};
pub use caravel_devkit::common::*;
use tempfile::TempDir;

/// A temporary folder that no other user can look into. `tempfile` alone lets everybody read it.
pub fn private_dir(parent: &Path, prefix: &OsStr) -> Result<TempDir> {
    let mut builder = tempfile::Builder::new();
    builder
        .prefix(prefix)
        .permissions(Permissions::from_mode(0o700));
    let made = builder.tempdir_in(parent);
    made.with_context(|| format!("making a folder in {}", parent.display()))
}

/// The same for a download. Not in /tmp, which can be a small one in memory.
pub fn download_dir() -> Result<TempDir> {
    private_dir(Path::new("/var/tmp"), OsStr::new(".caravel-"))
}

/// A resource for a test, with the parameters `required` and `more`, which may replace them.
#[cfg(test)]
pub fn example<R: super::Resource>(
    mut required: serde_json::Value,
    more: serde_json::Value,
) -> Result<R> {
    if let (Some(all), serde_json::Value::Object(more)) = (required.as_object_mut(), more) {
        all.extend(more);
    }
    let resource: R = serde_json::from_value(required)?;
    resource.validate()?;
    Ok(resource)
}

/// The property `ensure` of something that is either there or not.
pub fn ensure_of(present: bool) -> String {
    if present { "present" } else { "absent" }.into()
}
