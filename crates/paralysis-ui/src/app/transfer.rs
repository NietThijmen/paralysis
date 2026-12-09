//! curl in and out: a pasted command becomes the open request, and the open request
//! can be copied as a command.

use std::sync::Arc;

use gpui::{ClipboardItem, Context, Window};
use paralysis_import::curl;
use paralysis_resolve::{Context as Resolve, PendingAuth, StoredResponses};

use super::Workspace;
use crate::actions::{CopyAsCurl, CopyAsCurlRaw};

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
}
