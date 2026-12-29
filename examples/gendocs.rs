//! Write the generated documentation: `cargo run --example gendocs`.

use std::path::Path;

fn main() -> anyhow::Result<()> {
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let skill = std::fs::read_to_string(root.join("skills/caravel/SKILL.md"))?;
    let mut files = caravel::docs::generated(&skill)?;
    let skill = std::fs::read_to_string(root.join(caravel::docs::MODULE_SKILL))?;
    let devkit = |file: &str| Ok(std::fs::read_to_string(root.join("devkit/src").join(file))?);
    let skill = caravel::docs::module_skill(&skill, devkit)?;
    files.push((caravel::docs::MODULE_SKILL.into(), skill));
    for (path, contents) in files {
        let path = root.join(path);
        std::fs::create_dir_all(path.parent().unwrap_or(root))?;
        std::fs::write(&path, contents)?;
        println!("wrote {}", path.display());
    }
    Ok(())
}
