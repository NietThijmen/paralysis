use std::path::PathBuf;
use std::process::ExitCode;

fn main() -> ExitCode {
    // TODO: dispatch to the CLI (`init`, `run`, ...) once it exists.
    let start_dir = match std::env::args_os().nth(1) {
        Some(path) => PathBuf::from(path),
        None => match std::env::current_dir() {
            Ok(dir) => dir,
            Err(err) => {
                eprintln!("paralysis: cannot read the current directory: {err}");
                return ExitCode::FAILURE;
            }
        },
    };
    let start_dir = std::fs::canonicalize(&start_dir).unwrap_or(start_dir);
    paralysis_ui::run(start_dir);
    ExitCode::SUCCESS
}
