//! The headless side of Paralysis: `init`, `list`, `run` and `env`.
//!
//! The binary parses its arguments with [`parse`]. With no subcommand it opens the GUI,
//! which this crate knows nothing about: [`Invocation::Gui`] hands the start folder
//! back to the caller. Everything else runs here, without GPUI.

mod output;
mod run;
mod targets;

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use clap::{Args, Parser, Subcommand};
use paralysis_workspace::{TreeNode, Workspace};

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
}

#[derive(Debug, Subcommand)]
enum EnvCommand {
    /// List the environments; the default one is marked with `*`.
    #[command(visible_alias = "ls")]
    List,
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
            Command::Run(args) => load(start).and_then(|ws| run::run(&ws, &args)),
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
    let default = workspace.default_environment().map(|env| env.name.as_str());
    for env in &workspace.environments {
        let mark = if Some(env.name.as_str()) == default { '*' } else { ' ' };
        output::out!("{mark} {}", env.name);
    }
    ExitCode::SUCCESS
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
