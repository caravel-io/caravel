//! The program of a module.

use std::fs::File;
use std::io::{IsTerminal, Read, Write, stderr, stdin, stdout};
use std::process::ExitCode;

use anyhow::{Context as _, Result, bail};
use serde_json::{Map, Value};

use crate::protocol::{Answer, Declared, Described, Description, Request, Response, Step, Task};
use crate::resource::schema;
use crate::{Resource, command, protocol};

type Perform = fn(&Step) -> Result<Answer>;

/// The resources of a module. `main` returns what [`Module::run`] does:
///
/// ```ignore
/// fn main() -> ExitCode {
///     Module::new().resource::<Login>().run()
/// }
/// ```
#[derive(Default)]
pub struct Module {
    resources: Vec<(Described, Perform)>,
}

impl Module {
    pub fn new() -> Self {
        Self::default()
    }

    /// Add a resource.
    pub fn resource<R: Resource>(mut self) -> Self {
        let described = Described {
            name: R::schema_name().into_owned(),
            timeout: R::TIMEOUT.as_secs(),
            params: schema::<R>(),
            handle: schema::<R::Handle>(),
            get: R::NAMED_BY.iter().map(ToString::to_string).collect(),
            get_with: match R::NAMED_BY.is_empty() {
                true => Value::Null,
                false => R::get_with(),
            },
        };
        self.resources.push((described, perform::<R>));
        self
    }

    /// Answer the question that Caravel asks.
    pub fn run(self) -> ExitCode {
        match self.converse() {
            Ok(()) => ExitCode::SUCCESS,
            Err(e) => {
                let _ = writeln!(stderr(), "error: {e:#}");
                ExitCode::FAILURE
            }
        }
    }

    fn converse(&self) -> Result<()> {
        if stdin().is_terminal() {
            bail!("this program is part of a Caravel module, and is started by `caravel apply`");
        }
        // What the module prints must not end up in the answer.
        let mut out = File::from(nix::unistd::dup(stdout())?);
        nix::unistd::dup2_stdout(stderr())?;
        command::in_module()?;

        let mut request = vec![];
        stdin().read_to_end(&mut request)?;
        let request: Request = serde_json::from_slice(&request)
            .context("reading the request; is this Caravel older or newer than the module?")?;
        let response = match request {
            Request::Describe => Response {
                answer: Answer::Description(self.describe()),
                diffs: vec![],
                warnings: vec![],
                kept: Map::new(),
            },
            Request::Step(step) => {
                let answer = self.perform(&step);
                Response {
                    answer: answer.unwrap_or_else(|e| Answer::Error(format!("{e:#}"))),
                    diffs: step.context.take_shown(),
                    warnings: step.context.take_warnings(),
                    kept: step.context.kept.take(),
                }
            }
        };
        out.write_all(&serde_json::to_vec(&response)?)?;
        Ok(())
    }

    /// What Caravel has to know about the resources.
    pub fn describe(&self) -> Description {
        Description {
            protocol: protocol::VERSION,
            kit: crate::VERSION.into(),
            resources: self.resources.iter().map(|(d, _)| d.clone()).collect(),
        }
    }

    fn perform(&self, step: &Step) -> Result<Answer> {
        let mut resources = self.resources.iter();
        let (_, perform) = resources
            .find(|(described, _)| described.name == step.resource)
            .with_context(|| format!("the program has no resource {}", step.resource))?;
        perform(step)
    }
}

fn perform<R: Resource>(step: &Step) -> Result<Answer> {
    let resource = R::declare(step.params.clone())?;
    command::set_most_output(step.max_output);
    let ctx = &step.context;
    Ok(match &step.task {
        Task::Declare => Answer::Declared(Declared {
            name: resource.name(),
            keys: resource.keys(),
            writes: resource.writes(),
        }),
        Task::Check => Answer::Changes(resource.check(ctx)?),
        Task::CheckAction(action) => Answer::Changes(resource.check_action(ctx, action)?),
        Task::Apply => resource.apply(ctx).map(|()| Answer::Done)?,
        Task::ApplyAction(action) => resource.apply_action(ctx, action).map(|()| Answer::Done)?,
        Task::Exists => Answer::Exists(resource.exists()?),
        Task::State => {
            let state = serde_json::to_value(resource.state()?)?;
            if !matches!(state, Value::Object(_) | Value::Null) {
                bail!(
                    "the Handle of {} must be a struct with fields",
                    step.resource
                );
            }
            Answer::State(state)
        }
    })
}
