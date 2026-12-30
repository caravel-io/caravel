//! What several resources need. Most of it is in `caravel-devkit`, which modules use too.

use std::ffi::OsStr;
use std::fmt;
use std::fs::Permissions;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;

use anyhow::{Context as _, Result, bail};
pub use caravel_devkit::common::*;
use schemars::JsonSchema;
use serde::de::{Error as _, MapAccess, SeqAccess, Unexpected, Visitor};
use serde::{Deserialize, Deserializer, Serialize};
use tempfile::TempDir;

use super::Context;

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

/// Refuse a declaration with a secret in it, as it could be in the address of `what`, such as "a download". `instead` is what to do.
pub fn refuse_secret_address(ctx: &Context, what: &str, instead: &str) -> Result<()> {
    if ctx.secret {
        bail!("every user can see the address of {what}, so it must not hold a secret; {instead}");
    }
    Ok(())
}

/// One text, or a list of them.
#[derive(Clone, Serialize, JsonSchema, Debug)]
#[serde(untagged)]
#[schemars(
    inline,
    extend("x-luau" = "string | { string }", "x-type" = "string or list of strings")
)]
pub enum OneOrMore {
    One(String),
    Several(Vec<String>),
}

impl<'de> Deserialize<'de> for OneOrMore {
    fn deserialize<D: Deserializer<'de>>(given: D) -> Result<Self, D::Error> {
        struct Either;
        impl<'de> Visitor<'de> for Either {
            type Value = OneOrMore;

            fn expecting(&self, f: &mut fmt::Formatter) -> fmt::Result {
                f.write_str("a string or a list of strings")
            }

            fn visit_str<E>(self, one: &str) -> Result<OneOrMore, E> {
                Ok(OneOrMore::One(one.into()))
            }

            fn visit_seq<A: SeqAccess<'de>>(self, mut seq: A) -> Result<OneOrMore, A::Error> {
                let mut all = vec![];
                while let Some(one) = seq.next_element()? {
                    all.push(one);
                }
                Ok(OneOrMore::Several(all))
            }

            // In Lua, an empty list is an empty table like any other.
            fn visit_map<A: MapAccess<'de>>(self, mut map: A) -> Result<OneOrMore, A::Error> {
                match map.next_key::<String>()? {
                    Some(_) => Err(A::Error::invalid_type(Unexpected::Map, &self)),
                    None => Ok(OneOrMore::Several(vec![])),
                }
            }
        }
        given.deserialize_any(Either)
    }
}

impl OneOrMore {
    pub fn all(&self) -> &[String] {
        match self {
            Self::One(one) => std::slice::from_ref(one),
            Self::Several(several) => several,
        }
    }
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
