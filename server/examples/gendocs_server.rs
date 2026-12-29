//! Write the generated documentation of the server: `cargo run --example gendocs_server`.

use std::path::Path;

fn main() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    for (path, contents) in caravel_server::docs::generated() {
        std::fs::write(root.join(path), contents)?;
        println!("wrote {path}");
    }
    Ok(())
}
