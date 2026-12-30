//! What the examples `genshare` and `genshare_server` have in common.

use std::fs;
use std::path::Path;

use caravel::docs::ManPage;
use clap::Command;
use clap_complete::{Shell, generate};

/// Write the pages and completions below a folder, where they belong in `/usr/share`.
pub fn write(to: &Path, pages: &[ManPage], mut command: Command) -> anyhow::Result<()> {
    let put = |file: &str, text: &[u8]| {
        let file = to.join(file);
        fs::create_dir_all(file.parent().unwrap_or(to))?;
        fs::write(file, text)
    };
    for page in pages {
        put(&format!("man/{}", page.file()), page.roff().as_bytes())?;
    }
    let name = command.get_name().to_string();
    for (shell, file) in [
        (Shell::Bash, format!("bash-completion/completions/{name}")),
        (Shell::Zsh, format!("zsh/site-functions/_{name}")),
        (
            Shell::Fish,
            format!("fish/vendor_completions.d/{name}.fish"),
        ),
    ] {
        let mut text = vec![];
        generate(shell, &mut command, &name, &mut text);
        put(&file, &text)?;
    }
    Ok(())
}
