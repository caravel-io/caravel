//! What Caravel and the program of a module say to each other.
//!
//! Caravel starts the program for each step, gives it a [`Request`] as JSON on standard input, and
//! reads one [`Response`] from its standard output. Anything else that the program prints ends up
//! on standard error, which Caravel shows.

use std::path::PathBuf;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::{Change, Context};

/// Changes when an older Caravel could not work with a newer module, or the other way round.
pub const VERSION: u32 = 1;

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Request {
    /// What resources there are. Answered with a [`Description`].
    Describe,
    /// Do something for one declaration.
    Step(Box<Step>),
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Step {
    /// [`VERSION`]
    pub protocol: u32,
    /// The type of resource, such as `Login`.
    pub resource: String,
    pub params: Value,
    pub context: Context,
    pub task: Task,
    /// See [`crate::command::most_output`].
    #[serde(default = "most_output")]
    pub max_output: u64,
}

fn most_output() -> u64 {
    crate::command::MOST_OUTPUT_DEFAULT
}

/// What to do, named after the methods of [`crate::Resource`].
#[derive(Serialize, Deserialize, Debug, Clone)]
#[serde(rename_all = "snake_case")]
pub enum Task {
    /// Answered with a [`Declared`].
    Declare,
    /// Answered with a list of [`Change`].
    Check,
    Apply,
    /// Answered with the properties.
    State,
    /// Whether it exists, for `get`.
    Exists,
    CheckAction(String),
    ApplyAction(String),
}

#[derive(Serialize, Deserialize, Debug)]
pub struct Response {
    pub answer: Answer,
    /// Diffs to print.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub diffs: Vec<String>,
    /// Warnings to print.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<String>,
    /// Properties that say what the run did, by [`Context::keep`].
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub kept: Map<String, Value>,
}

#[derive(Serialize, Deserialize, Debug)]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Description(Description),
    Declared(Declared),
    Changes(Vec<Change>),
    State(Value),
    Exists(bool),
    Done,
    /// Why it did not work.
    Error(String),
}

/// A declaration that is valid.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Declared {
    pub name: String,
    pub keys: Vec<String>,
    /// The paths of [`crate::Resource::writes`].
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub writes: Vec<PathBuf>,
}

/// The resources of a program.
#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Description {
    /// [`VERSION`]
    pub protocol: u32,
    /// Version of this crate.
    pub kit: String,
    pub resources: Vec<Described>,
}

#[derive(Serialize, Deserialize, Debug, Clone)]
pub struct Described {
    pub name: String,
    /// Seconds that a step may take.
    pub timeout: u64,
    /// Schema of the parameters.
    pub params: Value,
    /// Schema of what a declaration returns.
    pub handle: Value,
    /// The parameters that `get` takes.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub get: Vec<String>,
    /// See [`crate::Resource::get_with`].
    #[serde(default, skip_serializing_if = "Value::is_null")]
    pub get_with: Value,
}
