# Paralysis

A fast, native HTTP client and debugger written in Rust with [GPUI](https://www.gpui.rs/).

Paralysis keeps your API requests as plain YAML files inside the project they belong to,
so they are reviewed, diffed, branched and merged with git like any other source file.
No database, no cloud sync, no Electron.

## Features

- **Files are the source of truth.** Every request is a human-readable YAML file in a
  `.paralysis/` folder in your repo, and folders are real directories.
- **Git-friendly saving.** Saving rewrites only the fields that changed, in a fixed key
  order, leaving out empty and default fields. Bodies are written as block scalars, so a
  one-field change is a one-line diff. Files are written atomically.
- **Resilient loading.** A broken or conflicted request file shows up in the sidebar with
  its error and never stops the rest of the workspace from loading.
- **Native three-pane UI.** Sidebar, request editor and response viewer.
- **Non-blocking networking.** Requests run on a tokio runtime off the UI thread, and a
  request in flight can be cancelled at any time.

### Sidebar

- Tree that mirrors `requests/`, with method badges and collapsible folders
- Folder display names and explicit ordering from `_folder.yaml`, alphabetical otherwise
- Environment switcher
- Marks for requests with unsaved edits

### Request editor

- Method dropdown (`GET POST PUT PATCH DELETE HEAD OPTIONS`, or any custom verb) and URL bar
- **Params** and **Headers** tables, with rows you can disable without deleting them
- **Auth:** inherit, none, bearer token or basic
- **Body:** none, JSON, text, XML or URL-encoded form
- Relative URLs are joined to `defaults.base_url`, and default headers from `config.yaml`
  are added unless the request sets its own

### Response viewer

- Status badge, total time and size
- **Body:** pretty-printed JSON, raw text and a hex view for binary responses; large
  bodies are prepared off the UI thread and rendered lazily
- **Headers** and **Cookies** (parsed from `Set-Cookie`)
- **Timeline:** a waterfall of DNS lookup, TCP connect, TLS handshake, waiting and
  download, for every hop of a redirect chain on one time axis; reused connections are
  marked. Also the resolved addresses, remote address and HTTP version, the request as
  sent and each redirect's status, method and location
- **History:** every send is kept with its full response and timeline, newest first,
  and a request opened without a response this session shows its latest one. Click an
  entry to view it again. Failed sends are kept too, with their error

### History

History lives in `.paralysis/local/history/`, which is git-ignored, so it stays on your
machine. Each request has its own folder, and each send is a `.json` file (request,
response headers, redirects and timing) plus a `.body` file with the response body as
received. The newest 50 sends of each request are kept, and bodies are stored up to
10 MB. History holds what the requests carried, tokens and passwords included.

### Keyboard

| Shortcut      | Action                         |
|---------------|--------------------------------|
| `Cmd+Enter`   | Send the request               |
| `Cmd+.`       | Cancel the request in flight   |
| `Cmd+S`       | Save the request               |
| `Cmd+E`       | Switch environment             |
| `Cmd+Q`       | Quit                           |

(`Ctrl` instead of `Cmd` outside macOS.)

## Getting started

Requires a recent stable Rust toolchain.

```sh
cargo run --release              # open the workspace found from the current directory
cargo run --release -- path/to/project
```

Paralysis finds the workspace by walking up from the start directory to the first
`.paralysis/` folder, the way git finds `.git/`. If there is none, it offers to create
one, with a `config.yaml`, empty `requests/` and `environments/` folders and a
`.gitignore` that keeps the per-developer `local/` folder out of git.

This repository ships its own demo workspace in [`.paralysis/`](.paralysis/), with
requests against [httpbingo.org](https://httpbingo.org) covering JSON and form bodies,
auth, redirects, cookies, binary and HTML responses, error statuses and slow responses.
Run `cargo run` from the repository root to try it.

## Command line

The same binary runs headless, for scripts and CI. With no command it opens the GUI.

```sh
paralysis init [DIR]                 # create .paralysis/ in DIR (default: here)
paralysis list [FOLDER]              # list requests (alias: ls)
paralysis env list                   # list environments; * marks the default
paralysis run basics/get             # send one request: body to stdout, status to stderr
paralysis run auth/ health --fail    # run a folder and more; one line per request
paralysis run .                      # run every request in the workspace
```

A target is a request id (`auth/login`), a folder (`auth` or `auth/`), the path of a
request file or folder (so shell completion works), or `.` for everything. `-C DIR`
looks for the workspace from `DIR` instead of the current directory.

Options for `run`:

| Option            | Effect                                                         |
|-------------------|----------------------------------------------------------------|
| `-i, --include`   | Print the status line and response headers before the body     |
| `-v, --verbose`   | Print the request as sent, redirects, headers and timing (DNS, TCP, TLS, waiting) to stderr |
| `-q, --quiet`     | Print only the body                                            |
| `-o, --output F`  | Write the body to `F` (single request only)                    |
| `--pretty WHEN`   | Re-indent JSON: `auto` (when stdout is a terminal), `always`, `never` |
| `-f, --fail`      | Count 4xx and 5xx responses as failures                        |
| `--timeout SECS`  | Give up after `SECS` seconds (default 30, `0` waits forever)   |
| `--no-follow`     | Do not follow redirects                                        |
| `-k, --insecure`  | Accept invalid TLS certificates                                |

Binary bodies are not dumped on a terminal; pipe them or use `--output`. Exit codes:
`0` all requests got a response (and, with `--fail`, none was 4xx/5xx), `1` a request
failed, `2` a usage or workspace error before anything was sent. Colors follow
[`NO_COLOR`](https://no-color.org).

## Workspace layout

```
my-project/
└── .paralysis/
    ├── config.yaml              # workspace settings
    ├── environments/            # one file per environment
    │   └── local.yaml
    ├── requests/                # the request tree
    │   ├── _folder.yaml         # optional: folder name and order
    │   ├── health.yaml
    │   └── users/
    │       ├── _folder.yaml
    │       ├── list-users.yaml
    │       └── create-user.yaml
    └── .gitignore               # ignores local/
```

### `config.yaml`

Every field is optional.

```yaml
name: My Project API
version: 1

defaults:
  base_url: https://api.example.com   # prefix for requests with a relative url
  headers:
    Accept: application/json
    User-Agent: paralysis/0.1

default_environment: local

variables:
  api_version: v1
```

### Environments

One file per environment in `environments/`; the file name (without `.yaml`) is the
environment's name.

```yaml
# environments/staging.yaml
variables:
  base_url: https://staging.example.com
```

### Requests

One request per `.yaml` file under `requests/`. The path without the extension is the
request's ID (`users/create-user`) and the file name is its default display name.

```yaml
# requests/users/create-user.yaml
name: Create user               # optional; defaults to the file name
method: POST
url: /users                     # relative: joined to defaults.base_url

query:
  notify: "true"

headers:
  X-Client: paralysis

auth:
  type: bearer                  # inherit (default), none, bearer or basic
  token: my-token

body:
  type: json                    # none, json, text, xml or form
  content: |
    {
      "email": "me@example.com",
      "name": "Test User"
    }
```

`query` and `headers` are maps; a list of `{ name, value, enabled }` is also accepted so
disabled entries and duplicate keys can be kept.

### `_folder.yaml`

```yaml
name: Authentication
order:                          # explicit order; others follow alphabetically
  - login
  - refresh-token
```
