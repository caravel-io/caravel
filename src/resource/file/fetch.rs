//! Downloading, for a `File` whose `source` is an address.

use std::fs;
use std::io::Read;

use anyhow::{Result, bail};
use caravel_protocol::download::{self, download, expect_sha256, sha256_from, sha256_of};

use super::{File, MAX_CONTENT};
use crate::address::without_password;
use crate::place::Place;
use crate::report::Change;
use crate::resource::Context;
use crate::resource::common::{SENSITIVE, download_dir};
use crate::state::{self, Origins};

impl File {
    /// Whether to download, which is decided by what is there now.
    pub(super) fn check_download(
        &self,
        ctx: &Context,
        place: &Place,
        (meta, is_link): (Option<&fs::Metadata>, bool),
        url: &str,
        changes: &mut Vec<Change>,
    ) -> Result<()> {
        if ctx.secret {
            bail!(
                "every user can see the address of a download, so it must not hold a secret; \
                 put the file in the project instead"
            );
        }
        let found = match meta {
            Some(_) => Some(sha256_from(Self::open_current(place, is_link)?)?),
            None => None,
        };
        if let Some(found) = &found {
            let fits = match &self.sha256 {
                Some(wanted) => wanted.eq_ignore_ascii_case(found),
                None => Origins::read(&state::dir()?)?.is(place.declared(), url, found),
            };
            if fits {
                return Ok(());
            }
        }
        let shown = |text: String| match self.sensitive.is_on() {
            true => SENSITIVE.to_string(),
            false => text,
        };
        let new = match &self.sha256 {
            Some(sha256) => sha256.to_ascii_lowercase(),
            None => without_password(url, url),
        };
        changes.push(Change::new("content", found.map(shown), shown(new)));
        Ok(())
    }

    pub(super) fn apply_download(
        &self,
        ctx: &Context,
        place: &Place,
        meta: Option<&fs::Metadata>,
        url: &str,
    ) -> Result<()> {
        let dir = download_dir()?;
        let file = dir.path().join("download");
        let fetch = || -> Result<String> {
            download(url, &file, None, download::TIMEOUT)?;
            let found = sha256_of(&file)?;
            expect_sha256(url, &found, self.sha256.as_deref())?;
            Ok(found)
        };
        let found = match fetch() {
            Err(_) if self.sensitive.is_on() => bail!("downloading failed (details hidden)"),
            result => result?,
        };
        if ctx.diff && !self.sensitive.is_on() {
            let mut new = vec![];
            let mut start = fs::File::open(&file)?.take(MAX_CONTENT + 1);
            start.read_to_end(&mut new)?;
            self.show_diff(place, meta, &new)?;
        }
        // First, as this does not fit the old content: if the rest fails, the next run tries again.
        if self.sha256.is_none() {
            Origins::read(&state::dir()?)?.note(place.declared(), url, &found)?;
        }
        self.replace_content(ctx, place, meta, fs::File::open(&file)?)
    }
}
