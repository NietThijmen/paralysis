//! `paralysis run`: send one request and print it, or a batch and summarize it.

use std::io::{IsTerminal, Write};
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime};

use clap::{Args, ValueEnum};
use paralysis_history::{Entry, History};
use paralysis_http::{Body, HttpClient, HttpRequest, HttpResponse, Timing};
use paralysis_resolve::{execute, prepare, Context, Executed, PendingAuth, StoredResponses};
use paralysis_workspace::{CookieJar, State, TreeNode, Workspace};

use crate::output::{self, out, Style};
use crate::{targets, EXIT_REQUEST_FAILED};

#[derive(Debug, Args)]
pub struct RunArgs {
    /// Request ids (`auth/login`), folders (`auth/`), file paths, or `.` for all.
    #[arg(required = true, value_name = "TARGET")]
    targets: Vec<String>,

    /// Print the status line and response headers before the body.
    #[arg(short, long)]
    include: bool,

    /// Print the request as sent, redirects, timing and response headers to stderr.
    #[arg(short, long)]
    verbose: bool,

    /// Print only the body: no status line or summary on stderr.
    #[arg(short, long, conflicts_with = "verbose")]
    quiet: bool,

    /// Write the body to FILE instead of stdout (a single request only).
    #[arg(short, long, value_name = "FILE")]
    output: Option<PathBuf>,

    /// Re-indent JSON bodies. `auto` does so when stdout is a terminal.
    #[arg(long, value_enum, default_value_t = Pretty::Auto, value_name = "WHEN")]
    pretty: Pretty,

    /// Treat HTTP 4xx and 5xx responses as failures (exit code 1).
    #[arg(short, long)]
    fail: bool,

    /// Give up after SECS seconds; 0 waits forever.
    #[arg(long, value_name = "SECS", default_value_t = 30.0)]
    timeout: f64,

    /// Do not follow redirects.
    #[arg(long)]
    no_follow: bool,

    /// Accept invalid TLS certificates.
    #[arg(short = 'k', long)]
    insecure: bool,

    /// Resolve variables with this environment instead of the selected or default one.
    #[arg(short, long, value_name = "NAME")]
    env: Option<String>,

    /// Count failed asserts and script tests as failures (exit code 1), and list
    /// every check.
    #[arg(short, long)]
    assert: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, ValueEnum)]
enum Pretty {
    Auto,
    Always,
    Never,
}

pub fn run(workspace: &Workspace, args: &RunArgs) -> Result<ExitCode, String> {
    let mut nodes = Vec::new();
    let mut batch = args.targets.len() > 1;
    for target in &args.targets {
        if targets::is_everything(target) {
            workspace.tree.iter().for_each(|node| targets::leaves(node, &mut nodes));
            batch = true;
        } else {
            let node = targets::find(workspace, target)?;
            batch |= matches!(node, TreeNode::Folder { .. });
            targets::leaves(node, &mut nodes);
        }
    }
    if nodes.is_empty() {
        return Err(format!("no requests in {}", args.targets.join(", ")));
    }
    if batch && args.output.is_some() {
        return Err("--output takes a single request, not a folder or several targets".into());
    }
    if !(0.0..=u64::MAX as f64).contains(&args.timeout) || args.timeout.is_nan() {
        return Err(format!("--timeout must be zero or more seconds, not {}", args.timeout));
    }

    let mut session = Session::new(workspace, args)?;
    let code = if batch { run_batch(&mut session, &nodes) } else { run_one(&mut session, nodes[0])? };
    session.save_state();
    Ok(code)
}

/// What one run of the CLI shares between requests: the environment, runtime values
/// and cached tokens from `local/state.yaml`, history, and the HTTP client.
pub(crate) struct Session<'a> {
    workspace: &'a Workspace,
    args: &'a RunArgs,
    environment: Option<String>,
    state: State,
    state_changed: bool,
    cookies: CookieJar,
    cookies_changed: bool,
    history: History,
    client: HttpClient,
    runtime: tokio::runtime::Runtime,
}

/// A request that was sent.
struct Sent {
    executed: Executed,
    elapsed: Duration,
}

impl<'a> Session<'a> {
    fn new(workspace: &'a Workspace, args: &'a RunArgs) -> Result<Self, String> {
        let (state, problem) = State::load(&workspace.dir);
        if let Some(problem) = problem {
            eprintln!("paralysis: warning: {problem}");
        }
        let environment = environment(workspace, &state, args.env.as_deref())?;
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .map_err(|err| format!("cannot start the async runtime: {err}"))?;
        let client = HttpClient::new().map_err(|err| format!("cannot set up the HTTP client: {err}"))?;
        let history = paralysis_resolve::history(workspace);
        let cookies = CookieJar::load(&workspace.dir).unwrap_or_else(|err| {
            eprintln!("paralysis: warning: {err}");
            CookieJar::default()
        });
        Ok(Self {
            workspace,
            args,
            environment,
            state,
            state_changed: false,
            cookies,
            cookies_changed: false,
            history,
            client,
            runtime,
        })
    }

    /// Prepare and send the request in `node`.
    fn send(&mut self, node: &TreeNode) -> Result<Sent, String> {
        let request = match node {
            TreeNode::Request(request) => request,
            TreeNode::Invalid { file, error, .. } => return Err(format!("{}: {error}", file.display())),
            TreeNode::Folder { .. } => unreachable!("only leaves are sent"),
        };
        let env = self.environment.as_deref();
        let ctx = Context {
            environment: env,
            runtime: self.state.runtime(env),
            responses: Some(Arc::new(StoredResponses(self.history.clone()))),
            cookies: Some(self.cookies.cookies(env)),
            ..Context::new(self.workspace, request)
        };
        let mut prepared = prepare(&ctx).map_err(|err| err.to_string())?;
        let args = self.args;
        prepared.http.options.timeout = (args.timeout > 0.0).then(|| Duration::from_secs_f64(args.timeout));
        if args.no_follow {
            prepared.http.options.follow_redirects = false;
        }
        if args.insecure {
            prepared.http.options.verify_tls = false;
        }

        let cached = match &prepared.auth {
            PendingAuth::OAuth2(plan) => self.state.tokens.get(&plan.cache_key()).cloned(),
            _ => None,
        };
        let sent_at = SystemTime::now();
        let started = Instant::now();
        let executed = self.runtime.block_on(execute(&self.client, &prepared, cached));
        let elapsed = started.elapsed();
        if let Some((key, token)) = &executed.new_token {
            self.state.tokens.insert(key.clone(), token.clone());
            self.state_changed = true;
        }
        for (name, value) in &executed.report.vars {
            self.state.set_runtime(env, name, value.clone());
            self.state_changed = true;
        }
        if let Ok(response) = &executed.result {
            let set = paralysis_resolve::set_cookies(response);
            if !set.is_empty() {
                paralysis_resolve::store_cookies(self.cookies.cookies_mut(env), &set);
                self.cookies_changed = true;
            }
        }
        self.record(&request.id, sent_at, &executed, elapsed);
        Ok(Sent { executed, elapsed })
    }

    /// History is a convenience: failing to write it never fails the run.
    fn record(&self, id: &str, sent_at: SystemTime, executed: &Executed, elapsed: Duration) {
        let request = executed.masked.clone();
        let entry = match &executed.result {
            Ok(response) => Entry::response(sent_at, self.environment.clone(), request, response.clone()),
            Err(message) => Entry::failed(sent_at, self.environment.clone(), request, message.clone(), elapsed),
        };
        if let Err(err) = self.history.record(id, &entry) {
            eprintln!("paralysis: warning: could not record history for {id}: {err}");
        }
    }

    fn save_state(&self) {
        if self.cookies_changed {
            if let Err(err) = self.cookies.save(&self.workspace.dir) {
                eprintln!("paralysis: warning: {err}");
            }
        }
        if self.state_changed {
            if let Err(err) = self.state.save(&self.workspace.dir) {
                eprintln!("paralysis: warning: {err}");
            }
        }
    }
}

/// `--env`, else the environment selected in the app, else the default.
pub(crate) fn environment(workspace: &Workspace, state: &State, flag: Option<&str>) -> Result<Option<String>, String> {
    if let Some(name) = flag {
        return match workspace.environment(name) {
            Some(env) => Ok(Some(env.name.clone())),
            None => {
                let known: Vec<&str> = workspace.environments.iter().map(|env| env.name.as_str()).collect();
                Err(format!("no environment `{name}`; known: {}", if known.is_empty() { "none".into() } else { known.join(", ") }))
            }
        };
    }
    let selected = state.environment.as_deref().and_then(|name| workspace.environment(name));
    Ok(selected.or_else(|| workspace.default_environment()).map(|env| env.name.clone()))
}

fn method_of(node: &TreeNode) -> &str {
    match node {
        TreeNode::Request(request) => request.method.as_str(),
        _ => "?",
    }
}

fn run_one(session: &mut Session, node: &TreeNode) -> Result<ExitCode, String> {
    let args = session.args;
    let err = Style::stderr();
    let Sent { executed, elapsed } = match session.send(node) {
        Ok(sent) => sent,
        Err(message) => {
            eprintln!("paralysis: {}: {message}", node.id());
            return Ok(ExitCode::from(EXIT_REQUEST_FAILED));
        }
    };
    let request = &executed.masked;
    let response = match &executed.result {
        Ok(response) => response,
        Err(error) => {
            if args.verbose {
                print_request(request, &request.url, err);
            }
            eprintln!(
                "paralysis: {}: {} {} failed after {}: {error}",
                node.id(),
                request.method,
                request.url,
                output::duration(elapsed)
            );
            return Ok(ExitCode::from(EXIT_REQUEST_FAILED));
        }
    };

    if args.verbose {
        let sent_url = response.redirects.first().map_or(&response.url, |hop| &hop.url);
        print_request(request, sent_url, err);
        print_exchange(response, err);
    }
    if !args.quiet {
        eprintln!("{}", summary(response, err));
        print_report(&executed, args.assert, err);
    }

    let mut stdout = std::io::stdout().lock();
    let written = write_response(&mut stdout, response, args).map_err(|err| {
        output::exit_if_closed(&err);
        format!("cannot write the response: {err}")
    })?;
    if let Some(note) = written {
        eprintln!("{note}");
    }

    let failed = (args.fail && response.status >= 400) || (args.assert && executed.failed_checks() > 0);
    Ok(if failed { ExitCode::from(EXIT_REQUEST_FAILED) } else { ExitCode::SUCCESS })
}

/// Script logs, and the asserts and script tests: all of them with `--assert`, else
/// only the failed ones.
fn print_report(executed: &Executed, all: bool, style: Style) {
    for line in &executed.report.logs {
        eprintln!("{}", style.dim(&format!("log: {line}")));
    }
    print_checks(executed, all, "", style);
}

fn print_checks(executed: &Executed, all: bool, indent: &str, style: Style) {
    for check in executed.checks().filter(|check| all || !check.passed) {
        let mark = if check.passed { style.green("✓") } else { style.red("✗") };
        let detail = check.detail.as_deref().map(|d| style.dim(&format!(" ({d})"))).unwrap_or_default();
        eprintln!("{indent}{mark} {}{detail}", check.name);
    }
    if let Some(error) = &executed.script_error {
        eprintln!("{indent}{} {error}", style.red("✗"));
    }
}

/// `200 OK · 142 ms · 2.1 KB`
fn summary(response: &HttpResponse, style: Style) -> String {
    let status = match response.reason {
        Some(reason) => format!("{} {reason}", response.status),
        None => response.status.to_string(),
    };
    let mut parts = vec![
        style.status(response.status, &status),
        output::duration(response.timing.total),
        output::size(response.size()),
    ];
    match response.redirects.len() {
        0 => {}
        1 => parts.push("1 redirect".into()),
        n => parts.push(format!("{n} redirects")),
    }
    parts.join(" · ")
}

fn print_request(request: &HttpRequest, url: &str, style: Style) {
    eprintln!("{}", style.bold(&format!("> {} {url}", request.method)));
    for (name, value) in &request.headers {
        eprintln!("{}", style.dim(&format!("> {name}: {value}")));
    }
    if let Body::Bytes { data, .. } = &request.body {
        eprintln!(">");
        if output::is_binary(data) {
            eprintln!("{}", style.dim(&format!("[{} of binary data]", output::size(data.len() as u64))));
        } else {
            eprintln!("{}", String::from_utf8_lossy(data).trim_end());
        }
    }
    eprintln!();
}

fn print_exchange(response: &HttpResponse, style: Style) {
    for hop in &response.redirects {
        let location = header(&hop.headers, "location").unwrap_or("?");
        eprintln!("{}", style.dim(&format!("< {} {} {} -> {location}", hop.status, hop.method, hop.url)));
        eprintln!("{}", style.dim(&format!("* {}", phases(&hop.timing, &hop.resolved))));
    }
    let reason = response.reason.map(|r| format!(" {r}")).unwrap_or_default();
    eprintln!("{}", style.bold(&format!("< {} {}{reason}", response.version, response.status)));
    for (name, value) in &response.headers {
        eprintln!("{}", style.dim(&format!("< {name}: {value}")));
    }
    eprintln!("{}", style.dim(&format!("* {}", phases(&response.timing, &response.resolved))));
    let mut details = vec![
        format!("headers after {}", output::duration(response.timing.headers)),
        format!("body in {}", output::duration(response.timing.download())),
    ];
    if let Some(addr) = response.remote_addr {
        details.push(format!("from {addr}"));
    }
    if !response.redirects.is_empty() {
        details.push(format!("final URL {}", response.url));
    }
    eprintln!("{}", style.dim(&format!("* {}", details.join(", "))));
    eprintln!();
}

/// `dns 12 ms (93.184.215.14), tcp 20 ms, tls 41 ms, waiting 98 ms`
fn phases(timing: &Timing, resolved: &[IpAddr]) -> String {
    let mut parts = Vec::new();
    if timing.reused_connection {
        parts.push("reused connection".to_string());
    }
    if let Some(dns) = timing.dns {
        let addrs: Vec<String> = resolved.iter().map(IpAddr::to_string).collect();
        parts.push(format!("dns {} ({})", output::duration(dns.duration()), addrs.join(", ")));
    }
    for (name, span) in [("tcp", timing.connect), ("tls", timing.tls)] {
        if let Some(span) = span {
            parts.push(format!("{name} {}", output::duration(span.duration())));
        }
    }
    parts.push(format!("waiting {}", output::duration(timing.waiting())));
    parts.join(", ")
}

fn header<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers.iter().find(|(n, _)| n.eq_ignore_ascii_case(name)).map(|(_, v)| v.as_str())
}

/// Write `-i` headers and the body. Returns a note for stderr when the body went
/// somewhere else (a file) or was held back (binary on a terminal).
fn write_response(out: &mut impl Write, response: &HttpResponse, args: &RunArgs) -> std::io::Result<Option<String>> {
    let terminal = std::io::stdout().is_terminal();
    if args.include {
        let reason = response.reason.map(|r| format!(" {r}")).unwrap_or_default();
        writeln!(out, "{} {}{reason}", response.version, response.status)?;
        for (name, value) in &response.headers {
            writeln!(out, "{name}: {value}")?;
        }
        writeln!(out)?;
    }

    if let Some(path) = &args.output {
        std::fs::write(path, &response.body)?;
        return Ok(Some(format!("Saved {} to {}", output::size(response.size()), path.display())));
    }
    if response.body.is_empty() {
        return Ok(None);
    }
    if terminal && output::is_binary(&response.body) {
        return Ok(Some(format!(
            "[{} of binary data not shown; save it with --output FILE or pipe it]",
            output::size(response.size())
        )));
    }

    let pretty = match args.pretty {
        Pretty::Always => true,
        Pretty::Never => false,
        Pretty::Auto => terminal,
    };
    let pretty_body = pretty.then(|| output::pretty_json(&response.body, response.header("content-type"))).flatten();
    match pretty_body {
        Some(text) => writeln!(out, "{text}")?,
        None => {
            out.write_all(&response.body)?;
            // Keep the shell prompt off the last line of a body without a newline.
            if terminal && !response.body.ends_with(b"\n") {
                writeln!(out)?;
            }
        }
    }
    out.flush()?;
    Ok(None)
}

fn run_batch(session: &mut Session, nodes: &[&TreeNode]) -> ExitCode {
    let args = session.args;
    let out = Style::stdout();
    let width = nodes.iter().map(|node| node.id().len()).max().unwrap_or(0);
    let started = Instant::now();
    let mut failures = 0;

    for node in nodes {
        let method = out.method(method_of(node));
        let id = format!("{:<width$}", node.id());
        let sent = session.send(node);
        let result = sent.as_ref().map_err(Clone::clone).and_then(|sent| sent.executed.result.clone());
        match result {
            Ok(response) => {
                let executed = &sent.as_ref().expect("a response means it was sent").executed;
                let failed_checks = executed.failed_checks();
                let failed = (args.fail && response.status >= 400) || (args.assert && failed_checks > 0);
                failures += usize::from(failed);
                let mark = if failed { out.red("✗") } else { out.green("✓") };
                let checks = match executed.checks().count() {
                    0 => String::new(),
                    total if failed_checks == 0 => out.dim(&format!("  {total}/{total} checks")),
                    total => out.red(&format!("  {}/{total} checks", total - failed_checks)),
                };
                out!(
                    "{mark} {} {method} {id}  {:>8}  {:>8}{checks}",
                    out.status(response.status, &response.status.to_string()),
                    output::duration(response.timing.total),
                    output::size(response.size()),
                );
                if args.assert && !args.quiet {
                    print_checks(executed, false, "    ", Style::stderr());
                }
            }
            Err(message) => {
                failures += 1;
                out!("{} {} {method} {id}  {}", out.red("✗"), out.red("ERR"), crate::first_line(&message));
            }
        }
    }

    let err = Style::stderr();
    if !args.quiet {
        let total = nodes.len();
        let noun = if total == 1 { "request" } else { "requests" };
        let failed = if failures > 0 { err.red(&format!("{failures} failed")) } else { "0 failed".into() };
        eprintln!(
            "\n{total} {noun} · {} passed · {failed} · {}",
            total - failures,
            output::duration(started.elapsed())
        );
    }
    if failures > 0 {
        ExitCode::from(EXIT_REQUEST_FAILED)
    } else {
        ExitCode::SUCCESS
    }
}
