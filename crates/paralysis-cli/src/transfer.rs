//! `import` and `export`: requests from and to other tools.

use std::io::Read;
use std::process::ExitCode;
use std::sync::Arc;

use paralysis_import::curl;
use paralysis_resolve::{prepare, Context, StoredResponses};
use paralysis_workspace::{ops::split_id, State, TreeNode, Workspace};

use crate::{run, targets};

/// The command text: the argument, or stdin for `-`.
fn command_text(command: &str) -> Result<String, String> {
    if command != "-" {
        return Ok(command.to_string());
    }
    let mut text = String::new();
    std::io::stdin().read_to_string(&mut text).map_err(|err| format!("cannot read stdin: {err}"))?;
    Ok(text)
}

/// `import curl`: save the command as a request. `into` is a folder (ending in `/`
/// or existing) or a request id.
pub(crate) fn import_curl(workspace: &mut Workspace, command: &str, into: Option<&str>) -> Result<ExitCode, String> {
    let text = command_text(command)?;
    let imported = curl::parse(&text, "imported")?;
    for flag in &imported.ignored {
        eprintln!("paralysis: warning: ignored {flag}");
    }
    let suggested = curl::suggested_stem(&imported.request);
    let (folder, stem) = match into.map(|into| into.trim_matches('/')) {
        None | Some("") => (String::new(), suggested),
        Some(into) => match TreeNode::find(&workspace.tree, into) {
            Some(TreeNode::Folder { .. }) => (into.to_string(), suggested),
            _ if into.ends_with('/') => (into.to_string(), suggested),
            _ => {
                let (folder, stem) = split_id(into);
                (folder.to_string(), stem.to_string())
            }
        },
    };
    let saved = workspace.add_request(&folder, &stem, imported.request).map_err(|err| err.to_string())?;
    println!("{}", saved.id);
    eprintln!("paralysis: saved {}", saved.file.display());
    Ok(ExitCode::SUCCESS)
}

/// `import openapi` / `import insomnia`: write the document's requests into a folder,
/// merging with an earlier import of it.
pub(crate) fn import_document(
    workspace: &mut Workspace,
    format: paralysis_import::Format,
    source: &str,
    into: Option<&str>,
    envs: &[String],
) -> Result<ExitCode, String> {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|err| err.to_string())?;
    let client = paralysis_http::HttpClient::new().map_err(|err| err.to_string())?;
    let cwd = std::env::current_dir().map_err(|err| err.to_string())?;
    let text = runtime.block_on(paralysis_import::read_source(&client, source, &cwd))?;
    let label = paralysis_import::source_label(source, workspace.project_dir());
    let (plan, folder) = paralysis_import::plan_for(&text, Some(format), &label, into)?;
    let report = paralysis_import::apply(workspace, plan, &folder, envs)?;
    println!("{}", report.summary());
    Ok(ExitCode::SUCCESS)
}

/// `export curl`: print the request as a curl command, resolved for the selected
/// environment unless `raw`.
pub(crate) fn export_curl(workspace: &Workspace, target: &str, env: Option<&str>, raw: bool) -> Result<ExitCode, String> {
    let request = match targets::find(workspace, target)? {
        TreeNode::Request(request) => request,
        TreeNode::Invalid { file, error, .. } => return Err(format!("{}: {error}", file.display())),
        TreeNode::Folder { .. } => return Err(format!("`{target}` is a folder; export one request")),
    };
    if raw {
        println!("{}", curl::export_raw(request, workspace.config.defaults.base_url.as_deref()));
        return Ok(ExitCode::SUCCESS);
    }
    let (state, _) = State::load(&workspace.dir);
    let environment = run::environment(workspace, &state, env)?;
    let env = environment.as_deref();
    let ctx = Context {
        environment: env,
        runtime: state.runtime(env),
        responses: Some(Arc::new(StoredResponses(paralysis_resolve::history(workspace)))),
        ..Context::new(workspace, request)
    };
    let prepared = prepare(&ctx).map_err(|err| err.to_string())?;
    // OAuth 2 and Digest need a round trip first; say so instead of printing a
    // command that cannot authenticate.
    if !matches!(prepared.auth, paralysis_resolve::PendingAuth::None) {
        eprintln!("paralysis: warning: the request's auth needs a token or challenge first; it is not in the command");
    }
    println!("{}", curl::export(&prepared.http));
    Ok(ExitCode::SUCCESS)
}
