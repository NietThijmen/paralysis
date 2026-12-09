//! `paralysis run`: send one request and print it, or a batch and summarize it.

use std::io::{IsTerminal, Write};
use std::net::IpAddr;
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{Args, ValueEnum};
use paralysis_http::{Body, HttpClient, HttpRequest, HttpResponse, Timing};
use paralysis_workspace::{TreeNode, Workspace};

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

    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|err| format!("cannot start the async runtime: {err}"))?;
    let client = HttpClient::new().map_err(|err| format!("cannot set up the HTTP client: {err}"))?;
    let send = |request: &HttpRequest| runtime.block_on(client.send(request));

    if batch {
        Ok(run_batch(workspace, args, &nodes, send))
    } else {
        run_one(workspace, args, nodes[0], send)
    }
}

/// The request ready to send, or why it cannot be.
fn prepare(workspace: &Workspace, node: &TreeNode, args: &RunArgs) -> Result<HttpRequest, String> {
    let request = match node {
        TreeNode::Request(request) => request,
        TreeNode::Invalid { file, error, .. } => return Err(format!("{}: {error}", file.display())),
        TreeNode::Folder { .. } => unreachable!("only leaves are sent"),
    };
    let mut http = paralysis_resolve::to_http(request, &workspace.config.defaults)?;
    http.options.timeout = (args.timeout > 0.0).then(|| Duration::from_secs_f64(args.timeout));
    http.options.follow_redirects = !args.no_follow;
    http.options.verify_tls = !args.insecure;
    Ok(http)
}

fn method_of(node: &TreeNode) -> &str {
    match node {
        TreeNode::Request(request) => request.method.as_str(),
        _ => "?",
    }
}

/// Sends one request and waits for the whole response.
trait Sender: Fn(&HttpRequest) -> Result<HttpResponse, paralysis_http::Error> {}
impl<F: Fn(&HttpRequest) -> Result<HttpResponse, paralysis_http::Error>> Sender for F {}

fn run_one(workspace: &Workspace, args: &RunArgs, node: &TreeNode, send: impl Sender) -> Result<ExitCode, String> {
    let err = Style::stderr();
    let request = match prepare(workspace, node, args) {
        Ok(request) => request,
        Err(message) => {
            eprintln!("paralysis: {}: {message}", node.id());
            return Ok(ExitCode::from(EXIT_REQUEST_FAILED));
        }
    };
    let started = Instant::now();
    let response = match send(&request) {
        Ok(response) => response,
        Err(error) => {
            if args.verbose {
                print_request(&request, &request.url, err);
            }
            eprintln!(
                "paralysis: {}: {} {} failed after {}: {error}",
                node.id(),
                request.method,
                request.url,
                output::duration(started.elapsed())
            );
            return Ok(ExitCode::from(EXIT_REQUEST_FAILED));
        }
    };

    if args.verbose {
        let sent_url = response.redirects.first().map_or(&response.url, |hop| &hop.url);
        print_request(&request, sent_url, err);
        print_exchange(&response, err);
    }
    if !args.quiet {
        eprintln!("{}", summary(&response, err));
    }

    let mut stdout = std::io::stdout().lock();
    let written = write_response(&mut stdout, &response, args).map_err(|err| {
        output::exit_if_closed(&err);
        format!("cannot write the response: {err}")
    })?;
    if let Some(note) = written {
        eprintln!("{note}");
    }

    let failed = args.fail && response.status >= 400;
    Ok(if failed { ExitCode::from(EXIT_REQUEST_FAILED) } else { ExitCode::SUCCESS })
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

fn run_batch(workspace: &Workspace, args: &RunArgs, nodes: &[&TreeNode], send: impl Sender) -> ExitCode {
    let out = Style::stdout();
    let width = nodes.iter().map(|node| node.id().len()).max().unwrap_or(0);
    let started = Instant::now();
    let mut failures = 0;

    for node in nodes {
        let method = out.method(method_of(node));
        let id = format!("{:<width$}", node.id());
        let result = prepare(workspace, node, args).and_then(|request| send(&request).map_err(|err| err.to_string()));
        match result {
            Ok(response) => {
                let failed = args.fail && response.status >= 400;
                failures += usize::from(failed);
                let mark = if failed { out.red("✗") } else { out.green("✓") };
                out!(
                    "{mark} {} {method} {id}  {:>8}  {:>8}",
                    out.status(response.status, &response.status.to_string()),
                    output::duration(response.timing.total),
                    output::size(response.size()),
                );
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
