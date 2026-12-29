//! Write the generated documentation of the server: `cargo run --example gendocs_server`.

use std::path::Path;

#[path = "../docs/reference.rs"]
#[allow(dead_code)]
mod reference;

fn main() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for (path, contents) in reference::generated() {
        std::fs::write(root.join(path), contents)?;
        println!("wrote {path}");
    }
    Ok(())
}
