//! Installing a package from a file, for a `Package` with a `source`.

use std::fs;
use std::io;
use std::os::unix::fs::{OpenOptionsExt as _, symlink};
use std::path::{Path, PathBuf};

use anyhow::{Context as _, Result, bail};
use caravel_protocol::download::{self, download, expect_sha256, is_address, sha256_of};
use tempfile::TempDir;

use super::{Installed, Package, Provider, run, run_ok};
use crate::address::without_password;
use crate::report::Change;
use crate::resource::common::{download_dir, refuse_secret_address};
use crate::resource::{Context, UNKNOWN};
use crate::state::{self, Origins};

/// What a package file says of itself. Its file name says nothing.
#[derive(Debug, PartialEq)]
struct Contents {
    name: String,
    version: String,
    arch: String,
}

/// A package file in a folder of its own that only root can use, under a name that no program takes for
/// something else.
#[derive(Debug)]
pub(super) struct Fetched {
    folder: TempDir,
    file: PathBuf,
    contents: Contents,
}

impl Fetched {
    pub(super) fn path(&self) -> String {
        self.file.display().to_string()
    }

    pub(super) fn is(&self, version: &str) -> bool {
        without_epoch_of_0(version) == without_epoch_of_0(&self.contents.version)
    }

    /// Replace the link to the file by a copy, so that nobody can change it before it is installed.
    fn copy(&mut self, provider: Provider, from: &Path) -> Result<()> {
        let copy = self.folder.path().join("copy");
        // Not waiting, if it has become a pipe.
        let mut options = fs::OpenOptions::new();
        let options = options.read(true).custom_flags(nix::libc::O_NONBLOCK);
        let copied = options.open(from).and_then(|mut old| {
            if !old.metadata()?.is_file() {
                return Err(io::Error::other("it is no longer a file"));
            }
            io::copy(&mut old, &mut fs::File::create(&copy)?)
        });
        copied.with_context(|| format!("copying {}", from.display()))?;
        fs::rename(&copy, &self.file)?;
        if provider.contents(&self.file, &from.display().to_string())? != self.contents {
            bail!("{} changed while Caravel was reading it", from.display());
        }
        Ok(())
    }
}

/// An epoch of 0 is the same as none.
fn without_epoch_of_0(version: &str) -> &str {
    version.strip_prefix("0:").unwrap_or(version)
}

/// The value of a field in what `dpkg-deb --field` prints.
fn field(fields: &str, name: &str) -> Option<String> {
    let mut lines = fields.lines();
    lines.find_map(|line| Some(line.strip_prefix(name)?.strip_prefix(": ")?.trim().into()))
}

/// The processors whose packages rpm installs here, from `rpm --showrc`.
fn compatible(showrc: &str) -> Vec<&str> {
    let mut lines = showrc.lines();
    let line = lines.find_map(|line| line.strip_prefix("compatible archs"));
    let list = line.and_then(|line| line.split_once(':'));
    list.map_or(vec![], |(_, list)| list.split_whitespace().collect())
}

impl Provider {
    /// What the package file at `path` holds. Errors call it `shown`.
    fn contents(self, path: &Path, shown: &str) -> Result<Contents> {
        let path = path.display().to_string();
        let (out, all) = match self {
            Self::Apt => {
                let args = ["--field", &path, "Package", "Version", "Architecture"];
                let out = run("dpkg-deb", &args)?;
                let all = ["Package", "Version", "Architecture"].map(|f| field(&out.stdout, f));
                (out, all)
            }
            Self::Dnf => {
                let format = "%{NAME}\n%|EPOCH?{%{EPOCH}:}|%{VERSION}-%{RELEASE}\n\
                              %|SOURCERPM?{%{ARCH}}:{src}|\n";
                let out = run("rpm", &["-qp", "--qf", format, &path])?;
                let mut lines = out.stdout.lines().map(String::from);
                let all = [lines.next(), lines.next(), lines.next()];
                (out, all)
            }
        };
        match all {
            [Some(name), Some(version), Some(arch)] if out.status.success() => Ok(Contents {
                name,
                version,
                arch,
            }),
            _ => {
                let kind = match self {
                    Self::Apt => ".deb",
                    Self::Dnf => ".rpm",
                };
                let why = out.failure().replace(&path, shown);
                bail!("reading {shown} as a {kind} package failed {why}")
            }
        }
    }

    /// Refuse a file that is not the package declared, or not for this system.
    fn check_contents(self, contents: &Contents, name: &str, shown: &str) -> Result<()> {
        let Contents {
            name: found, arch, ..
        } = contents;
        // As in `libc6:i386` and `glibc.i686`.
        let separator = match self {
            Self::Apt => ':',
            Self::Dnf => '.',
        };
        let with_arch = format!("{found}{separator}{arch}");
        if name != found && name != with_arch {
            bail!("{shown} holds the package {with_arch}, not {name}");
        }
        match self {
            Self::Apt => {
                let own = run_ok("dpkg", &["--print-architecture"])?.stdout;
                if arch == "all" || arch == own.trim() {
                    return Ok(());
                }
                let others = run_ok("dpkg", &["--print-foreign-architectures"])?.stdout;
                if !others.lines().any(|other| other == arch) {
                    bail!("{shown} is for {arch}, and this system is {}", own.trim());
                }
                // Without it, dpkg answers for the package of this system.
                if name != with_arch {
                    bail!("{shown} is for {arch}, so its name here is {with_arch:?}");
                }
            }
            Self::Dnf => {
                if arch == "src" {
                    bail!("{shown} is a source package, which has to be built first");
                }
                let showrc = run_ok("rpm", &["--showrc"])?.stdout;
                let known = compatible(&showrc);
                // Without an answer, dnf decides.
                if !known.is_empty() && arch != "noarch" && !known.contains(&arch.as_str()) {
                    bail!("{shown} is for {arch}, and this system is {}", known[0]);
                }
            }
        }
        Ok(())
    }
}

impl Package {
    /// The `source`, if it is on the web.
    pub(super) fn address(&self) -> Option<&str> {
        self.source.as_deref()?.to_str().filter(|s| is_address(s))
    }

    pub(super) fn validate_source(&self) -> Result<()> {
        let Some(source) = &self.source else {
            if self.sha256.is_some() {
                bail!("sha256 is only used with an address as source");
            }
            return Ok(());
        };
        if self.several() || self.version.is_some() || self.ensure == super::Ensure::Latest {
            bail!(
                "source needs a single package, without version or ensure = \"latest\", as the \
                 file decides the version"
            );
        }
        if source.as_os_str().is_empty() {
            bail!("source must not be empty");
        }
        match self.address() {
            Some(url) => download::check_address(url, self.sha256.as_deref())?,
            None if self.sha256.is_some() => {
                bail!("sha256 is only used with an address as source")
            }
            None => {}
        }
        download::check_sha256(self.sha256.as_deref())
    }

    /// The package file, or `None` if nobody can know yet what will be in it.
    fn fetch(&self, ctx: &Context, provider: Provider, source: &Path) -> Result<Option<Fetched>> {
        let name = match provider {
            Provider::Apt => "package.deb",
            Provider::Dnf => "package.rpm",
        };
        let shown = match self.address() {
            Some(url) => {
                let shown = without_password(url, url);
                let instead = format!("put the package in the project instead: {shown}");
                refuse_secret_address(ctx, "a download", &instead)?;
                if ctx.check {
                    return Ok(None);
                }
                shown
            }
            None => ctx.base_dir.join(source).display().to_string(),
        };
        let folder = download_dir()?;
        let file = folder.path().join(name);
        match self.address() {
            Some(url) => {
                download(url, &file, None, download::TIMEOUT)?;
                expect_sha256(url, &sha256_of(&file)?, self.sha256.as_deref())?;
            }
            None => {
                let from = ctx.base_dir.join(source);
                let meta = fs::metadata(&from).with_context(|| format!("reading source {shown}"));
                let Some(meta) = ctx.need(meta)? else {
                    return Ok(None);
                };
                if !meta.is_file() {
                    bail!("source {shown} is not a file");
                }
                symlink(fs::canonicalize(&from)?, &file)?;
            }
        }
        let contents = provider.contents(&file, &shown)?;
        provider.check_contents(&contents, self.targets()[0], &shown)?;
        Ok(Some(Fetched {
            folder,
            file,
            contents,
        }))
    }

    /// Whether the package has to be installed from the file. In a real run, this leaves the file for `change`.
    pub(super) fn check_source(
        &self,
        ctx: &Context,
        provider: Provider,
        source: &Path,
    ) -> Result<Option<Change>> {
        let name = self.targets()[0];
        let versions = match provider.installed(name)? {
            Installed::Yes(versions) => versions,
            Installed::No => vec!["absent".into()],
            Installed::Broken => vec!["incomplete".into()],
        };
        if let Some(url) = self.address() {
            let origins = Origins::read(&state::dir()?)?;
            let is_from_there = |v: &String| origins.is(&noted_as(name), url, &self.origin(v));
            if versions.iter().any(is_from_there) {
                return Ok(None);
            }
        }
        let mut fetched = self.fetch(ctx, provider, source)?;
        if let Some(fetched) = &fetched
            && versions.iter().any(|version| fetched.is(version))
        {
            self.note_origin(ctx, fetched)?;
            return Ok(None);
        }
        if let Some(release) = provider.held(name)? {
            bail!("{name} is held; release it with {release}");
        }
        let old = versions.join(", ");
        let new = match &fetched {
            _ if old == "absent" || old == "incomplete" => "present",
            Some(fetched) => &fetched.contents.version,
            None => UNKNOWN,
        };
        let change = Change::new("ensure", old, new).of(name);
        if !ctx.check {
            if let (Some(fetched), None) = (&mut fetched, self.address()) {
                fetched.copy(provider, &ctx.base_dir.join(source))?;
            }
            // What it needs comes from the repositories.
            if self.refresh {
                provider.refresh_if_old(true)?;
            }
            self.fetched.replace(fetched);
        }
        Ok(Some(change))
    }

    /// What is noted of a download, with the version that was in it. Without this, every run would have to download it
    /// to know that.
    fn origin(&self, version: &str) -> String {
        let sha256 = self.sha256.as_deref().unwrap_or_default();
        let version = without_epoch_of_0(version);
        format!("{version}\n{}", sha256.to_ascii_lowercase())
    }

    pub(super) fn note_origin(&self, ctx: &Context, fetched: &Fetched) -> Result<()> {
        match self.address() {
            Some(url) if !ctx.check => Origins::read(&state::dir()?)?.note(
                &noted_as(self.targets()[0]),
                url,
                &self.origin(&fetched.contents.version),
            ),
            _ => Ok(()),
        }
    }
}

/// Not a path that a `File` can have, as those begin with a slash.
fn noted_as(name: &str) -> PathBuf {
    format!("Package {name}").into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_fields_of_dpkg() {
        let fields = "Package: demo\nVersion: 1:2.0-1\nArchitecture: all\n";
        assert_eq!(field(fields, "Version").as_deref(), Some("1:2.0-1"));
        assert_eq!(field(fields, "Arch"), None);
    }

    #[test]
    fn reads_the_processors_of_rpm() {
        let showrc = "build arch            : x86_64\ncompatible build archs: x86_64 noarch\n\
                      install arch          : x86_64\ncompatible archs      : x86_64 i686 noarch\n";
        assert_eq!(compatible(showrc), ["x86_64", "i686", "noarch"]);
        assert!(compatible("").is_empty());
    }
}
