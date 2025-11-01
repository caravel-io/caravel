use caravel_facts;
use anyhow::Result;

fn main() -> Result<()> {
    caravel_facts::build::run()?;
    Ok(())
}
