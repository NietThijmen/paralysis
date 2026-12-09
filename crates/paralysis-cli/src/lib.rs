//! The headless side of Paralysis: `init`, `list`, `run`, `env`, `vars`, `import`
//! and `export`.
//!
//! The binary parses its arguments with [`parse`]. With no subcommand it opens the GUI,
//! which this crate knows nothing about: [`Invocation::Gui`] hands the start folder
//! back to the caller. Everything else runs here, without GPUI.

mod output;
mod run;
mod targets;
mod transfer;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use paralysis_workspace::{State, TreeNode, Workspace};

pub use run::RunArgs;

/// Exit code for a request that failed (no response, an unreadable file, or an HTTP
/// error status with `--fail`).
const EXIT_REQUEST_FAILED: u8 = 1;
/// Exit code for a usage or workspace error: nothing was sent.
const EXIT_USAGE: u8 = 2;

#[derive(Debug, Parser)]
#[command(
    name = "paralysis",
    version,
    about = "A fast, native HTTP client that keeps requests as YAML in your repo",
    after_help = "Run without a command to open the GUI for the workspace found from PATH \
                  (or the current directory)."
)]
pub struct Cli {
    #[command(subcommand)]
    command: Option<Command>,

    /// Folder to open in the GUI.
    path: Option<PathBuf>,

    #[command(flatten)]
    global: Global,
}

#[derive(Debug, Args)]
struct Global {
    /// Look for the workspace from DIR instead of the current directory.
    #[arg(short = 'C', long = "dir", value_name = "DIR", global = true)]
    dir: Option<PathBuf>,
}

#[derive(Debug, Subcommand)]
enum Command {
    /// Create a .paralysis/ workspace with a config and a .gitignore.
    Init {
        /// The project folder to create it in [default: the current directory].
        dir: Option<PathBuf>,
    },
    /// List the requests in the workspace, or in one folder of it.
    #[command(visible_alias = "ls")]
    List {
        /// A folder id such as `auth`, or a request id.
        target: Option<String>,
    },
    /// Send requests and print the response.
    ///
    /// A single request prints its body to stdout and a status line to stderr. A
    /// folder, or more than one target, prints one line per request.
    Run(RunArgs),
    /// Work with environments.
    #[command(subcommand)]
    Env(EnvCommand),
    /// Runtime variables set by `extract` and scripts.
    #[command(subcommand)]
    Vars(VarsCommand),
    /// Add requests from another tool.
    #[command(subcommand)]
    Import(ImportCommand),
    /// Print a request in another tool's format.
    #[command(subcommand)]
    Export(ExportCommand),
}

#[derive(Debug, Subcommand)]
enum ImportCommand {
    /// Save a curl command as a request; prints the new request's id.
    Curl {
        /// The command, quoted as one argument, or `-` to read it from stdin.
        command: String,
        /// A folder (`users/`) or a request id (`users/create`) [default: named after the URL, in the root].
        #[arg(long, value_name = "ID")]
        into: Option<String>,
    },
    /// Import an OpenAPI 3.0/3.1 document (JSON or YAML) as a folder of requests.
    /// Importing the same source again updates what you have not edited.
    Openapi(ImportDocument),
    /// Import an Insomnia v4 export: folders, requests and environments.
    Insomnia(ImportDocument),
}

#[derive(Debug, clap::Args)]
struct ImportDocument {
    /// A file, or an http(s):// URL.
    source: String,
    /// The folder to import into [default: named after the document].
    #[arg(long, value_name = "FOLDER")]
    into: Option<String>,
    /// Environment to add the document's variables to; repeat for more [default: all].
    #[arg(short, long = "env", value_name = "NAME")]
    envs: Vec<String>,
}

#[derive(Debug, Subcommand)]
enum ExportCommand {
    /// Print a request as a curl command.
    Curl {
        /// A request id such as `auth/basic`.
        request: String,
        /// Resolve variables for this environment instead of the selected one.
        #[arg(short, long, value_name = "NAME", conflicts_with = "raw")]
        env: Option<String>,
        /// Keep `{{ variables }}` as written instead of resolving them.
        #[arg(long)]
        raw: bool,
    },
}

#[derive(Debug, Subcommand)]
enum VarsCommand {
    /// List the runtime variables of the selected environment.
    #[command(visible_alias = "ls")]
    List {
        /// Another environment's.
        #[arg(short, long, value_name = "NAME")]
        env: Option<String>,
    },
    /// Forget the runtime variables of the selected environment.
    Clear {
        /// Another environment's.
        #[arg(short, long, value_name = "NAME", conflicts_with = "all")]
        env: Option<String>,
        /// Of every environment.
        #[arg(long)]
        all: bool,
    },
}

#[derive(Debug, Subcommand)]
enum EnvCommand {
    /// List the environments; the selected one is marked with `*`.
    #[command(visible_alias = "ls")]
    List,
    /// Select the environment that the app and `run` use (stored in local/state.yaml).
    Use {
        /// An environment name; `--none` to use none.
        #[arg(required_unless_present = "none")]
        name: Option<String>,
        #[arg(long, conflicts_with = "name")]
        none: bool,
    },
}

/// What the binary should do after parsing its arguments.
pub enum Invocation {
    /// Open the GUI for the workspace found from this folder.
    Gui(PathBuf),
    /// A headless command; call it to run it and get the exit code.
    Command(Box<dyn FnOnce() -> ExitCode>),
}

/// Parse the process arguments. Exits on `--help`, `--version` and usage errors.
pub fn parse() -> Invocation {
    let cli = Cli::parse();
    let start = cli.global.dir.clone();
    match cli.command {
        None => match gui_dir(cli.path.or(start)) {
            Ok(dir) => Invocation::Gui(dir),
            Err(message) => Invocation::Command(Box::new(move || fail(&message))),
        },
        Some(command) => Invocation::Command(Box::new(move || command.run(start))),
    }
}

impl Command {
    fn run(self, start: Option<PathBuf>) -> ExitCode {
        let result = match self {
            Command::Init { dir } => init(dir.or(start)),
            Command::List { target } => load(start).and_then(|ws| list(&ws, target.as_deref())),
            Command::Env(EnvCommand::List) => load(start).map(|ws| env_list(&ws)),
            Command::Env(EnvCommand::Use { name, .. }) => load(start).and_then(|ws| env_use(&ws, name)),
            Command::Vars(VarsCommand::List { env }) => load(start).and_then(|ws| vars_list(&ws, env)),
            Command::Vars(VarsCommand::Clear { env, all }) => load(start).and_then(|ws| vars_clear(&ws, env, all)),
            Command::Run(args) => load(start).and_then(|ws| run::run(&ws, &args)),
            Command::Import(ImportCommand::Curl { command, into }) => {
                load(start).and_then(|mut ws| transfer::import_curl(&mut ws, &command, into.as_deref()))
            }
            Command::Import(ImportCommand::Openapi(doc)) => load(start).and_then(|mut ws| {
                transfer::import_document(&mut ws, paralysis_import::Format::OpenApi, &doc.source, doc.into.as_deref(), &doc.envs)
            }),
            Command::Import(ImportCommand::Insomnia(doc)) => load(start).and_then(|mut ws| {
                transfer::import_document(&mut ws, paralysis_import::Format::Insomnia, &doc.source, doc.into.as_deref(), &doc.envs)
            }),
            Command::Export(ExportCommand::Curl { request, env, raw }) => {
                load(start).and_then(|ws| transfer::export_curl(&ws, &request, env.as_deref(), raw))
            }
        };
        result.unwrap_or_else(|message| fail(&message))
    }
}

fn fail(message: &str) -> ExitCode {
    eprintln!("paralysis: {message}");
    ExitCode::from(EXIT_USAGE)
}

fn current_dir() -> Result<PathBuf, String> {
    std::env::current_dir().map_err(|err| format!("cannot read the current directory: {err}"))
}

/// The folder to open the GUI on. A path that does not exist is far more likely a
/// mistyped command than a folder, so it is an error rather than an empty window.
fn gui_dir(path: Option<PathBuf>) -> Result<PathBuf, String> {
    let dir = match path {
        Some(path) if !path.is_dir() => {
            return Err(format!(
                "`{}` is neither a folder nor a command; see `paralysis --help`",
                path.display()
            ))
        }
        Some(path) => path,
        None => current_dir()?,
    };
    Ok(std::fs::canonicalize(&dir).unwrap_or(dir))
}

/// Find and load the workspace from `start`, warning about files that did not load.
fn load(start: Option<PathBuf>) -> Result<Workspace, String> {
    let start = match start {
        Some(dir) => dir,
        None => current_dir()?,
    };
    let start = std::fs::canonicalize(&start).map_err(|err| format!("{}: {err}", start.display()))?;
    let dir = paralysis_workspace::find(&start).ok_or_else(|| {
        format!(
            "no {} folder in {} or any parent; create one with `paralysis init`",
            paralysis_workspace::DIR_NAME,
            start.display()
        )
    })?;
    let workspace = Workspace::load(&dir).map_err(|err| err.to_string())?;
    for problem in &workspace.problems {
        eprintln!("paralysis: warning: {problem}");
    }
    Ok(workspace)
}

fn init(dir: Option<PathBuf>) -> Result<ExitCode, String> {
    let project = match dir {
        Some(dir) => dir,
        None => current_dir()?,
    };
    let existed = project.join(paralysis_workspace::DIR_NAME).is_dir();
    let created = Workspace::init(&project).map_err(|err| err.to_string())?;
    if existed {
        println!("{} already exists; added any missing files", created.display());
    } else {
        println!("Created {}", created.display());
    }
    Ok(ExitCode::SUCCESS)
}

fn list(workspace: &Workspace, target: Option<&str>) -> Result<ExitCode, String> {
    let nodes = match target {
        Some(target) if !targets::is_everything(target) => vec![targets::find(workspace, target)?],
        _ => workspace.tree.iter().collect(),
    };
    let mut rows = Vec::new();
    for node in nodes {
        targets::leaves(node, &mut rows);
    }
    if rows.is_empty() {
        eprintln!("No requests in {}", relative(&workspace.requests_dir()).display());
        return Ok(ExitCode::SUCCESS);
    }
    let width = rows.iter().map(|node| node.id().len()).max().unwrap_or(0);
    let style = output::Style::stdout();
    for node in rows {
        match node {
            TreeNode::Request(request) => {
                let method = request.method.as_str();
                let named = request.name != paralysis_workspace::request::default_name(&request.id);
                let name = if named { style.dim(&request.name) } else { String::new() };
                let line = format!("{} {:<width$}  {name}", style.method(method), request.id);
                output::out!("{}", line.trim_end());
            }
            TreeNode::Invalid { id, error, .. } => {
                output::out!("{:<7} {id:<width$}  {}", style.red("ERROR"), first_line(error));
            }
            TreeNode::Folder { .. } => unreachable!("leaves() returns no folders"),
        }
    }
    Ok(ExitCode::SUCCESS)
}

fn env_list(workspace: &Workspace) -> ExitCode {
    if workspace.environments.is_empty() {
        eprintln!("No environments in {}", relative(&workspace.dir.join("environments")).display());
        return ExitCode::SUCCESS;
    }
    let (state, _) = State::load(&workspace.dir);
    let selected = selected_environment(workspace, &state);
    for env in &workspace.environments {
        let mark = if Some(env.name.as_str()) == selected.as_deref() { '*' } else { ' ' };
        let unset = workspace.unset_secrets(Some(&env.name));
        let note = if unset.is_empty() {
            String::new()
        } else {
            output::Style::stdout().red(&format!("  unset secrets: {}", unset.join(", ")))
        };
        output::out!("{mark} {}{note}", env.name);
    }
    ExitCode::SUCCESS
}

/// The environment selected in `state.yaml`, else the default.
fn selected_environment(workspace: &Workspace, state: &State) -> Option<String> {
    state
        .environment
        .as_deref()
        .and_then(|name| workspace.environment(name))
        .or_else(|| workspace.default_environment())
        .map(|env| env.name.clone())
}

fn env_use(workspace: &Workspace, name: Option<String>) -> Result<ExitCode, String> {
    if let Some(name) = &name {
        if workspace.environment(name).is_none() {
            return Err(format!("no environment `{name}`"));
        }
    }
    let (mut state, _) = State::load(&workspace.dir);
    state.environment = name.clone();
    state.save(&workspace.dir).map_err(|err| err.to_string())?;
    match name {
        Some(name) => eprintln!("Using {name}"),
        None => eprintln!("Using no environment"),
    }
    Ok(ExitCode::SUCCESS)
}

fn vars_list(workspace: &Workspace, env: Option<String>) -> Result<ExitCode, String> {
    let (state, _) = State::load(&workspace.dir);
    let env = env.or_else(|| selected_environment(workspace, &state));
    let Some(vars) = state.runtime(env.as_deref()).filter(|vars| !vars.is_empty()) else {
        eprintln!("No runtime variables{}", env.map(|e| format!(" for {e}")).unwrap_or_default());
        return Ok(ExitCode::SUCCESS);
    };
    let width = vars.keys().map(String::len).max().unwrap_or(0);
    for (name, value) in vars {
        output::out!("{name:<width$}  {value}");
    }
    Ok(ExitCode::SUCCESS)
}

fn vars_clear(workspace: &Workspace, env: Option<String>, all: bool) -> Result<ExitCode, String> {
    let (mut state, _) = State::load(&workspace.dir);
    if all {
        state.clear_runtime(None);
    } else {
        let env = env.or_else(|| selected_environment(workspace, &state));
        state.clear_runtime(Some(env.as_deref()));
    }
    state.save(&workspace.dir).map_err(|err| err.to_string())?;
    Ok(ExitCode::SUCCESS)
}

/// `path` relative to the current directory when it is inside it.
fn relative(path: &Path) -> &Path {
    std::env::current_dir()
        .ok()
        .and_then(|cwd| path.strip_prefix(cwd).ok().filter(|p| !p.as_os_str().is_empty()))
        .unwrap_or(path)
}

fn first_line(text: &str) -> &str {
    text.lines().next().unwrap_or_default()
}
