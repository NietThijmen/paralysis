//! curl in and out: a pasted command becomes the open request, and the open request
//! can be copied as a command.

use std::sync::Arc;

use gpui::{AppContext, ClipboardItem, Context, Window};
use paralysis_import::curl;
use paralysis_resolve::{Context as Resolve, PendingAuth, StoredResponses};

use super::Workspace;
use crate::actions::{CopyAsCurl, CopyAsCurlRaw, ImportDocument};
use crate::runtime::Network;
use crate::sidebar::SidebarCommand;

impl Workspace {
    /// Replace the open request's method, URL, query, headers, auth, body and options
    /// with a pasted curl command's, as an unsaved edit.
    pub(super) fn paste_curl(&mut self, command: &str, cx: &mut Context<Self>) {
        let Some(current) = self.editor.read(cx).request().cloned() else { return };
        let imported = match curl::parse(command, &current.id) {
            Ok(imported) => imported,
            Err(err) => return self.notify(&format!("Not a curl command Paralysis can read: {err}"), cx),
        };
        let parsed = imported.request;
        let mut request = current.clone();
        request.method = parsed.method;
        request.url = parsed.url;
        request.query = parsed.query;
        request.headers = parsed.headers;
        request.auth = parsed.auth;
        request.body = parsed.body;
        request.options = parsed.options;
        self.editor.update(cx, |editor, cx| editor.replace_draft(request, cx));
        let message = if imported.ignored.is_empty() {
            "Imported the curl command. Save to keep it.".to_string()
        } else {
            format!("Imported the curl command; ignored {}. Save to keep it.", imported.ignored.join(", "))
        };
        self.notify(&message, cx);
    }

    /// Copy the open request as curl, with variables resolved for the environment.
    pub(super) fn copy_as_curl(&mut self, _: &CopyAsCurl, _: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else { return };
        let Some(request) = self.editor.read(cx).request().cloned() else { return };
        let environment = self.environment(cx);
        let ctx = Resolve {
            environment: environment.as_deref(),
            runtime: self.state.runtime(environment.as_deref()),
            responses: Some(Arc::new(StoredResponses(paralysis_resolve::history(project)))),
            ..Resolve::new(project, &request)
        };
        match paralysis_resolve::prepare(&ctx) {
            Ok(prepared) => {
                cx.write_to_clipboard(ClipboardItem::new_string(curl::export(&prepared.http)));
                let message = match prepared.auth {
                    PendingAuth::None => "Copied as curl, with values filled in (secrets included).",
                    _ => "Copied as curl. Its OAuth 2 or Digest auth needs a round trip, so it is not in the command.",
                };
                self.notify(message, cx);
            }
            Err(err) => self.notify(&format!("Cannot fill in the request: {err}"), cx),
        }
    }

    /// Copy the open request as curl, `{{ variables }}` as written.
    pub(super) fn copy_as_curl_raw(&mut self, _: &CopyAsCurlRaw, _: &mut Window, cx: &mut Context<Self>) {
        let Some(project) = self.project.as_ref() else { return };
        let Some(request) = self.editor.read(cx).request() else { return };
        let command = curl::export_raw(request, project.config.defaults.base_url.as_deref());
        cx.write_to_clipboard(ClipboardItem::new_string(command));
        self.notify("Copied as curl, with {{ variables }} as written.", cx);
    }

    pub(super) fn import_document(&mut self, _: &ImportDocument, window: &mut Window, cx: &mut Context<Self>) {
        let folder = self.sidebar.read(cx).current_folder();
        self.command(SidebarCommand::Import { folder }, window, cx);
    }

    /// Import `source` (a path relative to the project, or a URL): into `folder` when
    /// given (a re-import), else into a new folder in `parent` named after the
    /// document. Reading and writing happen off the UI thread; a notice reports back.
    pub(super) fn start_import(&mut self, source: &str, parent: &str, folder: Option<String>, cx: &mut Context<Self>) -> Result<(), String> {
        let project = self.project.clone().ok_or("No workspace")?;
        if source.is_empty() {
            return Err("Type a file path or a URL".into());
        }
        let base = project.project_dir().to_path_buf();
        let source = if source.contains("://") { source.to_string() } else { base.join(source).to_string_lossy().into_owned() };
        let label = paralysis_import::source_label(&source, &base);
        let network = Network::get(cx);
        let client = network.client();
        let fetch = {
            let source = source.clone();
            network.spawn(async move { paralysis_import::read_source(&client, &source, &base).await })
        };
        let parent = parent.to_string();
        self.notify(&format!("Importing {label}…"), cx);
        cx.spawn(async move |this, cx| {
            let text = match fetch.await {
                Ok(result) => result,
                Err(err) => Err(err.to_string()),
            };
            let done = cx
                .background_spawn(async move {
                    let text = text?;
                    let (plan, default) = paralysis_import::plan_for(&text, None, &label, folder.as_deref())?;
                    let into = folder.unwrap_or_else(|| paralysis_workspace::ops::join_id(&parent, &default));
                    let mut project = project;
                    let report = paralysis_import::apply(&mut project, plan, &into, &[])?;
                    Ok::<_, String>((project, report, into))
                })
                .await;
            this.update(cx, |this, cx| match done {
                Ok((project, report, into)) => {
                    eprintln!("paralysis: import\n{}", report.summary());
                    this.project = Some(project);
                    this.sync_tree(cx);
                    this.sidebar.update(cx, |sidebar, cx| sidebar.reveal(&into, cx));
                    let mut message = format!(
                        "Imported {into}: {} added, {} updated, {} unchanged",
                        report.added.len(),
                        report.updated.len(),
                        report.unchanged.len()
                    );
                    let kept: usize = report.updated.iter().filter(|(_, kept)| !kept.is_empty()).count() + report.kept.len();
                    if kept > 0 {
                        message.push_str(&format!(" · kept your edits in {kept}"));
                    }
                    if !report.removed_upstream.is_empty() {
                        message.push_str(&format!(" · {} no longer in the source", report.removed_upstream.len()));
                    }
                    if !report.warnings.is_empty() {
                        message.push_str(&format!(" · {} warnings (see the terminal)", report.warnings.len()));
                    }
                    this.notify(&message, cx);
                }
                Err(err) => this.notify(&format!("Import failed: {err}"), cx),
            })
            .ok();
        })
        .detach();
        Ok(())
    }
}
