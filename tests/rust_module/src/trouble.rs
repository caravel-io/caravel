//! Does what a program should not do.

use std::time::Duration;

use caravel_devkit::prelude::*;

/// Trouble.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Trouble {
    /// What goes wrong when it is checked.
    how: String,
    /// The same when it is applied, instead.
    #[serde(default)]
    late: bool,
}

impl Trouble {
    fn happen(&self) -> Result<()> {
        match self.how.as_str() {
            "panic" => panic!("out of cheese"),
            "abort" => std::process::abort(),
            "exit" => std::process::exit(0),
            "hang" => std::thread::sleep(Duration::from_secs(600)),
            "print" => println!("{{\"answer\":\"done\"}}\nto look at"),
            "flood" => (0..200_000).for_each(|i| println!("line {i}")),
            "error" => bail!("no luck"),
            "child" => {
                command::run_ok(clean_command("sleep").arg("600.25"), command::MINUTES)?;
            }
            _ => {}
        }
        Ok(())
    }
}

impl Resource for Trouble {
    type Handle = ();
    const TIMEOUT: Duration = Duration::from_secs(2);

    fn name(&self) -> String {
        self.how.clone()
    }

    fn keys(&self) -> Vec<String> {
        vec![]
    }

    fn writes(&self) -> Vec<PathBuf> {
        match self.how.as_str() {
            "relative" => vec!["etc/x".into()],
            "control" => vec!["/etc/x\nerror: y".into()],
            _ => vec![],
        }
    }

    fn check(&self, _ctx: &Context) -> Result<Vec<Change>> {
        if !self.late {
            self.happen()?;
            return Ok(vec![]);
        }
        Ok(vec![Change::new("trouble", "none", "some")])
    }

    fn apply(&self, _ctx: &Context) -> Result<()> {
        self.happen()
    }

    fn state(&self) -> Result<()> {
        Ok(())
    }
}
