use std::process::ExitCode;

use paralysis_cli::Invocation;

fn main() -> ExitCode {
    match paralysis_cli::parse() {
        Invocation::Gui(start_dir) => {
            paralysis_ui::run(start_dir);
            ExitCode::SUCCESS
        }
        Invocation::Command(command) => command(),
    }
}
