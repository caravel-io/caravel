//! Writes the reference in the book and the skills, for `gendocs` and its tests. Nothing here runs on a machine.

use clap::CommandFactory;
use schemars::generate::SchemaSettings;
use serde_json::Value;

use super::luau::{fact_fields, luau_definitions, luau_documentation};
use super::{
    GENERATED, META, cell, extras_page, guide_to_modules, markdown, resources, starter, table,
};
use crate::cli::Cli;
use crate::config;
use crate::engine;
use crate::project;
use crate::report::{Change, Report, ResourceReport, Status, Summary};
use crate::resource;
use crate::schema::{self, fields, text};
use crate::secrets;

const SKILL: &str = "skills/caravel/SKILL.md";

/// The skill for writing modules, which [`module_skill`] makes.
pub const MODULE_SKILL: &str = "skills/caravel-module/SKILL.md";

const BEGIN: &str = "<!-- BEGIN GENERATED: cargo run --example gendocs -->\n";

const END: &str = "<!-- END GENERATED -->\n";

fn facts_page() -> String {
    let (types, root) = engine::fact_schemas();
    let mut out = format!(
        "{GENERATED}# Facts\n\nWhat the `facts` table holds. `caravel facts` shows the values \
         on a host. A value that is unknown is `nil`; reading a section that could not be \
         gathered stops the run. Custom facts appear beside these sections. The facts also cover macOS and Windows, which is \
         why values for them are in the tables, but Caravel only manages Linux.\n\n## Sections\n\n"
    );
    out += &table("Section", fact_fields(&root), None);
    for (name, schema) in &types {
        out += &format!("## {name}\n\n{}\n\n", text(schema).replace("Null", "`nil`"));
        out += &table("Name", fact_fields(schema), Some("`nil`"));
    }
    out
}

fn config_page() -> String {
    let start = format!("{GENERATED}# {}\n\n", project::CONFIG_FILE);
    start + &keys(&project::config_schema())
}

fn secrets_page() -> String {
    let start = format!("{GENERATED}# {}\n\n", secrets::SECRETS_FILE);
    start + &keys(&schema_with_defs::<secrets::Config>())
}

/// The settings of a machine.
fn settings_page() -> String {
    let start = format!("{GENERATED}# Machine settings\n\n");
    start + &keys(&schema_with_defs::<config::Config>())
}

/// What a settings file is, its keys, and a section for each of its tables.
fn keys(file: &Value) -> String {
    let mut out = format!("{}\n\n{}", text(file), table("Key", fields(file), None));
    for (name, schema) in schema::sections(file) {
        out += &format!("## `[{name}]`\n\n{}\n\n", text(&schema));
        out += &table("Key", fields(&schema), None);
    }
    out
}

/// What a generated page of another program begins with.
pub struct Page {
    /// The example that writes it.
    pub generator: &'static str,
    pub title: &'static str,
    pub introduction: &'static str,
}

impl Page {
    fn start(&self) -> String {
        let generated = GENERATED.replace("gendocs", self.generator);
        format!("{generated}# {}\n\n{}\n\n", self.title, self.introduction)
    }
}

/// The commands of another program.
pub fn commands_page(page: &Page, mut root: clap::Command) -> String {
    root.build();
    let mut out = page.start();
    commands(&root, root.get_name(), &mut out);
    out
}

/// The settings of another program. The introduction is the description of `T`.
pub fn keys_page<T: schemars::JsonSchema>(page: &Page) -> String {
    format!(
        "{}\n\n{}",
        page.start().trim_end(),
        keys(&schema_with_defs::<T>())
    )
}

pub fn undocumented_commands(command: &clap::Command, path: &str) -> Vec<String> {
    let mut missing = vec![];
    unhelped(command, path, &mut missing);
    missing
}

pub fn undocumented_keys<T: schemars::JsonSchema>(name: &str) -> Vec<String> {
    keys_without_description(name, &schema_with_defs::<T>())
}

fn keys_without_description(name: &str, file: &Value) -> Vec<String> {
    let own = [(name.to_string(), file.clone())].into_iter();
    let tables = own.chain(schema::sections(file));
    let empty = tables.flat_map(|(table, schema)| {
        let empty = fields(&schema)
            .into_iter()
            .filter(|f| f.description.is_empty());
        let named = empty.map(move |f| format!("{table} field {}", f.name));
        named.collect::<Vec<_>>()
    });
    empty.collect()
}

fn report_page() -> String {
    let report = schema_with_defs::<Report>();
    let mut out = format!("{GENERATED}# Run report\n\n{}\n\n", text(&report));
    out += "## Top level\n\n";
    out += &table("Field", fields(&report), None);
    for (title, schema) in [
        (
            "Entries of `resources`",
            schema_with_defs::<ResourceReport>(),
        ),
        ("Entries of `changes`", schema_with_defs::<Change>()),
        ("`summary`", schema_with_defs::<Summary>()),
    ] {
        out += &format!("## {title}\n\n");
        out += &table("Field", fields(&schema), None);
    }
    out += "## Status values\n\n| Status | Meaning |\n|---|---|\n";
    let status = resource::schema::<Status>();
    for variant in status["oneOf"].as_array().into_iter().flatten() {
        let names = variant["enum"].as_array().cloned().unwrap_or_default();
        for name in names.iter().chain([&variant["const"]]) {
            if let Some(name) = name.as_str() {
                out += &format!("| `{name}` | {} |\n", cell(&text(variant)));
            }
        }
    }
    out
}

/// Nested types stay as references, so tables can name them.
fn schema_with_defs<T: schemars::JsonSchema>() -> Value {
    SchemaSettings::default()
        .into_generator()
        .into_root_schema_for::<T>()
        .to_value()
}

/// Every command, from the same definitions that parse the command line.
fn command_page() -> String {
    let mut root = Cli::command();
    root.build();
    let mut out = format!(
        "{GENERATED}# Command line\n\nEvery command exits with 0 on success and 1 on failure; a \
         mistake in the command line itself exits with 2. `caravel apply --check` exits with 0 \
         even when something would change: the report's `status` tells the two apart.\n\n\
         Add `--help` to any command for the same information in your terminal, and \
         `--no-color` to print without colors. `--config FILE` uses that file for the \
         [settings of this machine](config-toml.md).\n\n"
    );
    commands(&root, "caravel", &mut out);
    out
}

fn commands(command: &clap::Command, path: &str, out: &mut String) {
    let visible = commands_of(command);
    // Some do something themselves as well, such as `history`.
    let runs = visible.is_empty() || command.get_positionals().next().is_some();
    if runs {
        describe(command, path, out);
    } else if path.contains(' ') {
        // The introduction of the page describes the program itself.
        *out += &format!("## {path}\n\n{}.\n\n", about(command));
    }
    for sub in visible {
        commands(sub, &format!("{path} {}", sub.get_name()), out);
    }
}

/// The section of a command that can be run.
fn describe(command: &clap::Command, path: &str, out: &mut String) {
    let usage = command.clone().render_usage().to_string();
    let usage = usage.trim_start_matches("Usage: ");
    *out += &format!("## {path}\n\n");
    match command.get_long_about() {
        Some(long) => *out += &format!("```text\n{long}\n```\n\n"),
        None => *out += &format!("{}.\n\n", about(command)),
    }
    *out += &format!("```text\n{usage}\n```\n\n");
    // The introduction describes those that every command has.
    let args = arguments(command, false);
    if args.is_empty() {
        return;
    }
    *out += "| Argument | Description | Default |\n|---|---|---|\n";
    for arg in args {
        let name = match (arg.get_long(), arg.get_short()) {
            (Some(long), Some(short)) => format!("--{long}`, `-{short}"),
            (Some(long), None) => format!("--{long}"),
            (None, _) => {
                let names = value_names(arg).iter().map(|name| format!("<{name}>"));
                names.collect::<Vec<_>>().join(" ")
            }
        };
        let mut help = arg.get_help().map(ToString::to_string).unwrap_or_default();
        let values = values_of(arg);
        if let Some((last, others)) = values.split_last() {
            let others: Vec<_> = others.iter().map(|v| format!("`{v}`")).collect();
            help += &format!(". One of {} and `{last}`", others.join(", "));
        }
        let default = default_of(arg).map_or(String::new(), |text| format!("`{text}`"));
        *out += &format!("| `{}` | {} | {default} |\n", cell(&name), cell(&help));
    }
    out.push('\n');
}

/// The commands of a command, apart from those that are not for people.
pub(super) fn commands_of(command: &clap::Command) -> Vec<&clap::Command> {
    let all = command.get_subcommands();
    all.filter(|c| c.get_name() != "help" && !c.is_hide_set())
        .collect()
}

/// The arguments of a command, with those that every command has or without.
pub(super) fn arguments(command: &clap::Command, shared: bool) -> Vec<&clap::Arg> {
    let all = command.get_arguments();
    all.filter(|a| shared || !a.is_global_set())
        .filter(|a| !matches!(a.get_id().as_str(), "help" | "version"))
        .collect()
}

/// What the values of an argument are called in the usage line, such as `HOST`. Only its code knows the name of the field.
pub(super) fn value_names(arg: &clap::Arg) -> &[clap::builder::Str] {
    match arg.get_action().takes_values() {
        true => arg.get_value_names().unwrap_or_default(),
        false => &[],
    }
}

/// The values that an argument can have, if there are only some.
pub(super) fn values_of(arg: &clap::Arg) -> Vec<String> {
    let all = match arg.get_action().takes_values() {
        true => arg.get_possible_values(),
        false => vec![],
    };
    all.iter().map(|v| v.get_name().to_string()).collect()
}

/// What an argument is without it. Switches report "false", which says nothing.
pub(super) fn default_of(arg: &clap::Arg) -> Option<String> {
    let values = arg.get_default_values().iter();
    let values: Vec<_> = values
        .filter(|v| arg.get_action().takes_values() && !v.is_empty())
        .map(|v| v.to_string_lossy())
        .collect();
    (!values.is_empty()).then(|| values.join(" "))
}

pub(super) fn about(command: &clap::Command) -> String {
    command
        .get_about()
        .map(ToString::to_string)
        .unwrap_or_default()
}

/// Commands and arguments without help text.
fn unhelped(command: &clap::Command, path: &str, missing: &mut Vec<String>) {
    if command.get_about().is_none() {
        missing.push(format!("command {path}"));
    }
    for arg in command.get_arguments() {
        if arg.get_help().is_none() && arg.get_id() != "help" && arg.get_id() != "version" {
            missing.push(format!("{path} argument {}", arg.get_id()));
        }
    }
    for sub in command.get_subcommands().filter(|c| c.get_name() != "help") {
        unhelped(sub, &format!("{path} {}", sub.get_name()), missing);
    }
}

/// Where the public parts of `caravel-devkit` are, and what the skill for modules shows of each file.
const DEVKIT: [(&str, &[&str]); 4] = [
    (
        "resource.rs",
        &[
            "pub trait Resource",
            "pub struct Context",
            "// impl Context",
            "pub fn may_be_supplied",
            "pub fn need",
            "pub fn warn",
            "pub struct Change",
            "// impl Change",
            "pub fn new",
            "pub fn of",
            "pub struct Action",
            "pub struct Sensitive",
            "// impl Sensitive",
            "pub fn is_on",
            "pub fn hide",
            "pub struct ProjectPath",
        ],
    ),
    (
        "file.rs",
        &[
            "pub struct File",
            "// impl File",
            "pub fn at",
            "pub fn owner",
            "pub fn group",
            "pub fn mode",
            "pub fn validate",
            "pub fn check_parameters",
            "pub fn read",
            "pub fn read_bytes",
            "pub fn check",
            "pub fn check_permissions",
            "pub fn show_diff",
            "pub fn write",
            "pub fn remove",
        ],
    ),
    (
        "command.rs",
        &[
            "// Called as command::MINUTES, command::run and so on",
            "pub const MINUTES",
            "pub fn run",
            "pub fn run_ok",
            "pub fn run_with_input",
            "pub struct Output",
            "// impl Output",
            "pub fn code",
            "pub fn failure",
        ],
    ),
    ("common.rs", &["pub fn clean_command", "pub enum Ensure"]),
];

/// The skill for writing modules, with its marked sections made anew. `devkit` reads a file of that crate.
pub fn module_skill(
    skill: &str,
    devkit: impl Fn(&str) -> anyhow::Result<String>,
) -> anyhow::Result<String> {
    let rust = |text: &str| {
        starter(text, "web", "Login", &guide_to_modules(true)).replace("FILE", "login")
    };
    let mut api = String::new();
    for (file, items) in DEVKIT {
        let source = devkit(file)?;
        api += &format!("// {file}\n");
        for item in items {
            if item.starts_with("//") {
                api += &format!("{item}\n\n");
                continue;
            }
            api += &signature(&source, item)
                .ok_or_else(|| anyhow::anyhow!("{file} of the devkit has no `{item}`"))?;
            api.push('\n');
        }
    }
    let (kit, _) = caravel_devkit::VERSION.rsplit_once('.').unwrap_or_default();
    let cargo = include_str!("../cli/starter/Cargo.toml.txt").replace("KIT", kit);
    let sections = [
        (
            "luau",
            "lua,ignore",
            starter(
                include_str!("../cli/starter/resource.cvl.txt"),
                "web",
                "Site",
                &guide_to_modules(false),
            ),
        ),
        ("cargo", "toml", rust(&cargo)),
        (
            "main",
            "rust",
            rust(include_str!("../cli/starter/main.rs.txt")),
        ),
        (
            "rust",
            "rust",
            rust(include_str!("../cli/starter/resource.rs.txt")),
        ),
        ("api", "rust", api),
    ];
    let mut skill = skill.to_string();
    for (name, language, text) in sections {
        let begin = format!("<!-- BEGIN GENERATED: {name} -->\n");
        let parts = skill
            .split_once(&begin)
            .and_then(|(before, rest)| Some((before, rest.split_once(END)?.1)));
        let (before, after) =
            parts.ok_or_else(|| anyhow::anyhow!("{MODULE_SKILL} has lost its section {name}"))?;
        // Four, as the text has examples with three.
        let text = text.trim_end();
        skill = format!("{before}{begin}````{language}\n{text}\n````\n{END}{after}");
    }
    Ok(skill)
}

/// An item in Rust source with its documentation: a type or trait as it is, and a function without its body.
fn signature(source: &str, item: &str) -> Option<String> {
    let lines: Vec<&str> = source.lines().collect();
    let is_it = |line: &str| {
        let rest = line.trim_start().strip_prefix(item);
        rest.is_some_and(|rest| !rest.starts_with(|c: char| c.is_alphanumeric() || c == '_'))
    };
    let at = lines.iter().position(|line| is_it(line))?;
    let is_above = |line: &&&str| {
        let line = line.trim_start();
        line.starts_with("///") || line.starts_with("#[")
    };
    let first = at - lines[..at].iter().rev().take_while(is_above).count();
    let indent = lines[at].len() - lines[at].trim_start().len();
    let end = format!("{}}}", " ".repeat(indent));
    let mut out = String::new();
    for (i, line) in lines.iter().enumerate().skip(first) {
        let is_function = item.starts_with("pub fn");
        let ends_here = i >= at && (line.ends_with(';') || (is_function && line.ends_with('{')));
        let line = match is_function && ends_here {
            true => format!("{};", line.trim_end_matches([' ', '{', ';'])),
            false => line.to_string(),
        };
        out += line.get(indent..).unwrap_or_default();
        out.push('\n');
        // In a type, only the first line can end it early, as in `struct Action;`.
        if (ends_here && (is_function || i == at)) || (i > at && line == end) {
            break;
        }
    }
    Some(out)
}

/// Every generated file, as (path relative to the repository, contents). `skill` is
/// the current skill file, whose marked section is replaced.
pub fn generated(skill: &str) -> anyhow::Result<Vec<(String, String)>> {
    let docs = resources();
    let mut files = vec![];
    let mut sections = String::new();
    for d in &docs {
        let page = format!("{GENERATED}{}", markdown(d, &d.name, 1));
        let page = page.replace(
            "## Metaparameters\n\n",
            &format!("## Metaparameters\n\n{META}\n\n"),
        );
        files.push((
            format!("docs/src/reference/{}.md", d.name.to_lowercase()),
            page,
        ));
        sections += &markdown(d, &format!("caravel.core.{}", d.name), 3);
        sections.push('\n');
    }
    #[cfg(feature = "extras")]
    for kind in crate::module::Module::extras()?.kinds() {
        let page = format!(
            "{GENERATED}{}",
            markdown(kind, &format!("caravel.{}", kind.name), 1)
        );
        let meta = META.replace("../guide/", "../../guide/");
        let page = page.replace(
            "## Metaparameters\n\n",
            &format!("## Metaparameters\n\n{meta}\n\n"),
        );
        // In the repository of the extras, a page has the name of its resource.
        let page = crate::module::Module::extras()?
            .kinds()
            .iter()
            .fold(page, |page, other| {
                let (_, name) = other.name.split_once('.').unwrap_or_default();
                page.replace(
                    &format!("]({name}.md)"),
                    &format!("]({}.md)", name.to_lowercase()),
                )
            });
        files.push((format!("docs/src/{}.md", extras_page(kind)), page));
    }
    let (before, rest) = skill
        .split_once(BEGIN)
        .ok_or_else(|| anyhow::anyhow!("{SKILL} has lost its begin marker"))?;
    let (_, after) = rest
        .split_once(END)
        .ok_or_else(|| anyhow::anyhow!("{SKILL} has lost its end marker"))?;
    files.push((
        SKILL.into(),
        format!("{before}{BEGIN}{sections}{END}{after}"),
    ));
    for (name, page) in [
        ("cli", command_page()),
        ("facts", facts_page()),
        ("caravel-toml", config_page()),
        ("secrets-toml", secrets_page()),
        ("config-toml", settings_page()),
        ("report", report_page()),
    ] {
        files.push((format!("docs/src/reference/{name}.md"), page));
    }
    files.push(("types/caravel.d.luau".into(), luau_definitions(&[])));
    files.push(("types/caravel.docs.json".into(), luau_documentation(&[])));
    Ok(files)
}

/// Public things that have no doc comment.
pub fn undocumented() -> Vec<String> {
    let mut missing = vec![];
    unhelped(&Cli::command(), "caravel", &mut missing);
    missing.extend(keys_without_description(
        project::CONFIG_FILE,
        &project::config_schema(),
    ));
    missing.extend(undocumented_keys::<config::Config>("config.toml"));
    missing.extend(undocumented_keys::<secrets::Config>(secrets::SECRETS_FILE));
    for (name, schema) in [
        ("report", schema_with_defs::<Report>()),
        ("report entry", schema_with_defs::<ResourceReport>()),
        ("report change", schema_with_defs::<Change>()),
        ("report summary", schema_with_defs::<Summary>()),
    ] {
        for f in fields(&schema) {
            if f.description.is_empty() {
                missing.push(format!("{name} field {}", f.name));
            }
        }
    }
    let (types, root) = engine::fact_schemas();
    for (name, schema) in types.iter().chain([(&"Facts".to_string(), &root)]) {
        for f in fact_fields(schema) {
            if f.description.is_empty() {
                missing.push(format!("fact-rs {name} field {}", f.name));
            }
        }
    }
    for d in resources() {
        if text(&d.params).is_empty() {
            missing.push(d.name.clone());
        }
        for (what, schema) in [("parameter", &d.params), ("property", &d.handle)] {
            for f in fields(schema) {
                if f.description.is_empty() {
                    missing.push(format!("{} {what} {}", d.name, f.name));
                }
            }
        }
    }
    missing
}
