# Paralysis

A fast, native HTTP client and debugger written in Rust with [GPUI](https://www.gpui.rs/).

Paralysis keeps your API requests as plain YAML files inside the project they belong to,
so they are reviewed, diffed, branched and merged with git like any other source file.
No database, no cloud sync, no Electron.

## Features

- **Files are the source of truth.** Every request is a human-readable YAML file in a
  `.paralysis/` folder in your repo, and folders are real directories. Edit them in
  any editor: the app follows changes on disk as they happen.
- **Git-friendly saving.** Saving rewrites only the fields that changed, in a fixed key
  order, leaving out empty and default fields. Bodies are written as block scalars, so a
  one-field change is a one-line diff. Files are written atomically.
- **Git-aware.** The sidebar marks request files that are changed (M), new (U),
  staged (A) or in conflict (C), read with libgit2. The `git` program is never run.
  Conflicted files show their text with the conflict markers highlighted.
- **Resilient loading.** A broken or conflicted request file shows up in the sidebar with
  its error and never stops the rest of the workspace from loading.
- **Environments, variables and secrets.** `{{ variables }}` everywhere, layered from
  config to environment to folders to request, with `!secret` values kept out of git.
- **Chaining and checks.** `extract` values from a response for the next request,
  `assert` on status, headers, body and timing, or script it all in
  [rhai](https://rhai.rs).
- **Import and export.** curl commands in and out, OpenAPI 3.0/3.1 documents and
  Insomnia exports in, with re-imports that keep your edits.
- **A debugger's response view.** A timeline of DNS, connect, TLS, waiting and download
  for every redirect hop, a history of every send that can be compared, a cookie jar, and
  a body view with search and a JSON path filter.
- **Native and non-blocking.** Requests run on a tokio runtime off the UI thread and can
  be cancelled at any time. Dark and light themes, following the system by default, plus
  Catppuccin (all four flavors), Dracula, Nord, Gruvbox, Solarized, Tokyo Night and
  One Dark.

### Sidebar

- A tree that mirrors `requests/`, with method badges, collapsible folders, display
  names and an explicit order from `_folder.yaml`
- Fuzzy filter (`Cmd+F`) and jump to any request (`Cmd+P`)
- Right-click for new request, new folder, rename, duplicate, delete, import and
  re-import; drag requests and folders to move them
- Environment switcher, with a warning when the environment's secrets have no value
  (click it to set them)
- Marks for unsaved edits and for git status

### Request editor

- Method dropdown (`GET POST PUT PATCH DELETE HEAD OPTIONS`, or any custom verb) and URL
  bar. Variables are colored: known, unknown or secret. Hover one to see its value and
  where it comes from.
- **Params** and **Headers** tables, with rows you can disable without deleting them
- **Auth:** inherit (from the folder), none, bearer, basic, API key (header or query),
  digest, or OAuth 2 (client credentials or password grant; the token is cached)
- **Body:** none, JSON, text, XML, URL-encoded form, multipart (text fields and files),
  a file, or GraphQL (query and variables). JSON, XML and GraphQL are highlighted and
  can be formatted.
- **Vars**, **Extract**, **Assert**, **Scripts** (pre-request and post-response) and
  **Docs** (a description)
- Paste a curl command into the URL bar to turn it into the open request
- When the file changes on disk while you have edits: keep yours, take theirs, or see
  the diff
- Autosave, if you want it (Request menu)

### Response viewer

- Status badge, total time and size
- **Body:** pretty and raw views of JSON, XML and HTML, with colors; image preview; hex
  view for binary bodies. Search with highlighted matches (step with ↑↓ or Enter), and
  narrow JSON with a path such as `items[*].id`.
- **Headers**, and **Cookies**: what the request sent, what the response set, and a
  button to clear the saved cookies
- **Timeline:** a waterfall of DNS lookup, TCP connect, TLS handshake, waiting and
  download, for every hop of a redirect chain on one time axis, with reused connections
  marked. Also the resolved addresses, remote address and HTTP version, the request as
  sent and each redirect's status, method and location.
- **Asserts:** each assert and script test with pass or fail and the actual value, the
  script log, and script errors
- **History:** every send, newest first, with its full response and timeline. Mark two
  sends with ⇄ to diff them.

### Keyboard

| Shortcut         | Action                                 |
|------------------|----------------------------------------|
| `Cmd+Enter`      | Send the request                       |
| `Cmd+.`          | Cancel the request in flight           |
| `Cmd+S`          | Save the request                       |
| `Cmd+N`          | New request in the selected folder     |
| `Cmd+Shift+N`    | New folder                             |
| `Cmd+P`          | Jump to a request                      |
| `Cmd+Shift+P`    | Command palette: every command         |
| `Cmd+F`          | Filter the sidebar                     |
| `Cmd+E`          | Switch environment                     |
| `Cmd+Shift+C`    | Copy the request as curl               |
| `Esc`            | Close a palette or diff                |
| `Cmd+Q`          | Quit                                   |

(`Ctrl` instead of `Cmd` outside macOS.)

## Getting started

Requires a recent stable Rust toolchain.

```sh
cargo run --release              # open the workspace found from the current directory
cargo run --release -- path/to/project
```

To build from source and put `paralysis` on your `PATH`, run `cargo install --path .`
from the repository root. It builds a release binary into `~/.cargo/bin`, which rustup
already adds to your `PATH`. Run it again after pulling to update.

Paralysis finds the workspace by walking up from the start directory to the first
`.paralysis/` folder, the way git finds `.git/`. If there is none, it offers to create
one, with a `config.yaml`, empty `requests/` and `environments/` folders and a
`.gitignore` that keeps the per-developer `local/` folder out of git.

This repository ships its own demo workspace in [`.paralysis/`](.paralysis/), with
requests against [httpbingo.org](https://httpbingo.org):

- JSON and form bodies, and auth inherited from a folder
- a login → me chain using `extract` and asserts
- a request signed by a pre-request script
- an imported OpenAPI document, plus redirects, cookies, binary and HTML responses,
  error statuses and slow responses

Run `cargo run` from the repository root to try it, or `cargo run -- run . --assert`.

## Command line

The same binary runs headless, for scripts and CI. With no command it opens the GUI.

```sh
paralysis init [DIR]                 # create .paralysis/ in DIR (default: here)
paralysis list [FOLDER]              # list requests (alias: ls)
paralysis env list                   # list environments; * marks the selected one
paralysis env use staging            # select the environment for the app and `run`
paralysis vars list                  # runtime variables set by extract and scripts
paralysis vars clear [--all]
paralysis run basics/get             # send one request: body to stdout, status to stderr
paralysis run auth/ health --fail    # run a folder and more; one line per request
paralysis run . --assert             # run everything; failed checks fail the run
paralysis import curl 'curl -X POST https://api.test/users -d name=x' --into users/
paralysis import openapi api.yaml --into api      # or a URL
paralysis import insomnia export.json
paralysis export curl users/create   # resolved for the environment; --raw keeps {{ }}
```

A target is a request id (`auth/login`), a folder (`auth` or `auth/`), the path of a
request file or folder (so shell completion works), or `.` for everything. `-C DIR`
looks for the workspace from `DIR` instead of the current directory.

Options for `run`:

| Option            | Effect                                                         |
|-------------------|----------------------------------------------------------------|
| `-e, --env NAME`  | Use this environment instead of the selected one               |
| `-a, --assert`    | Count failed asserts and script tests as failures, and list every check |
| `-i, --include`   | Print the status line and response headers before the body     |
| `-v, --verbose`   | Print the request as sent, redirects, headers and timing (DNS, TCP, TLS, waiting) to stderr |
| `-q, --quiet`     | Print only the body                                            |
| `-o, --output F`  | Write the body to `F` (single request only)                    |
| `--pretty WHEN`   | Re-indent JSON: `auto` (when stdout is a terminal), `always`, `never` |
| `-f, --fail`      | Count 4xx and 5xx responses as failures                        |
| `--timeout SECS`  | Give up after `SECS` seconds (default 30, `0` waits forever)   |
| `--no-follow`     | Do not follow redirects                                        |
| `-k, --insecure`  | Accept invalid TLS certificates                                |

Requests run in order, so `extract` from one feeds the next. Binary bodies are not
dumped on a terminal; pipe them or use `--output`. Exit codes: `0` everything passed,
`1` a request failed (or, with `--fail`/`--assert`, a status or check failed), `2` a
usage or workspace error before anything was sent. Colors follow
[`NO_COLOR`](https://no-color.org).

## Workspace layout

```
my-project/
└── .paralysis/
    ├── config.yaml              # workspace settings
    ├── environments/            # one file per environment
    │   ├── local.yaml
    │   └── staging.yaml
    ├── requests/                # the request tree
    │   ├── _folder.yaml         # optional: folder name, order, auth, variables, scripts
    │   ├── health.yaml
    │   └── users/
    │       ├── _folder.yaml
    │       ├── list-users.yaml
    │       └── create-user.yaml
    ├── scripts/                 # optional: shared .rhai files
    ├── .gitignore               # ignores local/
    └── local/                   # per developer, never committed
        ├── secrets.yaml         # values of !secret variables
        ├── state.yaml           # selected environment, runtime variables, tokens, UI
        ├── cookies.yaml         # cookies set by responses, per environment
        ├── history/             # every send
        └── imports/             # what the last import of each folder wrote
```

### `config.yaml`

Every field is optional.

```yaml
name: My Project API
version: 1

defaults:
  base_url: '{{ base_url }}'      # prefix for requests with a relative url
  headers:
    Accept: application/json
  timeout: 30s
  follow_redirects: true
  max_redirects: 10
  verify_tls: true

default_environment: local

variables:
  api_version: v1

history:
  keep: 20                        # sends kept per request
  max_body: 5MB                   # bodies stored up to this size
```

### Environments

One file per environment in `environments/`; the file name (without `.yaml`) is the
environment's name.

```yaml
# environments/staging.yaml
variables:
  base_url: https://staging.example.com
  api_token: !secret              # the value lives in local/secrets.yaml
```

`!secret` declares a variable whose value must never be committed. Its value goes in
`local/secrets.yaml`, which the app writes when you click the sidebar's warning:

```yaml
# local/secrets.yaml
global:
  github_token: ghp_...
environments:
  staging:
    api_token: s3cr3t
```

A secret without a value stops the request with a clear error instead of sending an
empty string. Secret values are masked in history and in the response view.

### Variables

`{{ name }}` works in the URL, query, headers, auth, body and options. A name is
looked up in these layers, the last one winning:

1. `config.yaml` → `variables`
2. the selected environment
3. `_folder.yaml` → `variables`, from the top folder down
4. the request's own `variables`
5. `local/secrets.yaml`: `global`, then the environment's
6. runtime values from `extract` and scripts (kept per environment in `local/state.yaml`)

Built-ins: `{{ env.HOME }}` (the OS environment), `{{ $uuid }}`, `{{ $timestamp }}`,
`{{ $isoTimestamp }}`, `{{ $randomInt }}`, and `{{ response.<request-id>.body.<path> }}`
(also `.headers.<name>` and `.status`) for the last response of another request. A
variable that cannot be resolved is an error, never an empty string.

### Requests

One request per `.yaml` file under `requests/`. The path without the extension is the
request's ID (`users/create-user`), and the file name is its default display name.

```yaml
# requests/users/create-user.yaml
name: Create user               # optional; defaults to the file name
description: Creates a user and remembers its id.
method: POST
url: /users                     # relative: joined to defaults.base_url

query:
  notify: "true"

headers:
  X-Client: paralysis

auth:
  type: bearer                  # inherit (default), none, bearer, basic, api_key, digest, oauth2
  token: '{{ api_token }}'

body:
  type: json                    # none, json, text, xml, form, multipart, file, graphql
  content: |
    {
      "email": "me@example.com",
      "name": "{{ $uuid }}"
    }

variables:
  team: core

options:                        # override defaults for this request
  timeout: 5s
  follow_redirects: false

extract:                        # runtime variables from a successful response
  user_id: body.id
  etag: headers.ETag

assert:
  - status == 201
  - body.email == "me@example.com"
  - headers.Content-Type contains json
  - time < 500

scripts:
  pre: !file scripts/sign.rhai  # or inline, as below
  post: |
    test("has an id", response.json.id != ());
```

`query`, `headers` and `variables` are maps. A list of `{ name, value, enabled }` is also
accepted, so disabled entries and duplicate keys can be kept.

Other auth kinds:

```yaml
auth: { type: basic, username: me, password: '{{ password }}' }
auth: { type: api_key, name: X-Api-Key, value: '{{ key }}', in: query }   # in: header by default
auth: { type: digest, username: me, password: '{{ password }}' }
auth:
  type: oauth2
  grant: client_credentials     # or password (then username and password too)
  token_url: https://auth.example.com/token
  client_id: my-app
  client_secret: '{{ client_secret }}'
  scope: read write
```

Other bodies:

```yaml
body: { type: form, content: "name=me\nteam=core" }
body:
  type: multipart
  parts:
    - { name: title, value: Holiday }
    - { name: photo, file: fixtures/photo.jpg }     # relative to the project
body: { type: file, path: fixtures/upload.bin, content_type: application/octet-stream }
body:
  type: graphql
  query: |
    query User($id: ID!) { user(id: $id) { name } }
  variables: '{ "id": "{{ user_id }}" }'
```

### Extract and assert

Both use the same paths: `status`, `time` (ms), `size` (bytes), `body` (all of it),
`body.<path>` into JSON (`body.items[0].id`, `body.items[*].id`), `headers.<name>`
(any case) and `cookies.<name>`.

An assert is `<path> <op> <value>` with `==`, `!=`, `<`, `<=`, `>`, `>=`, `contains`
or `matches` (a regular expression), or `<path> exists` / `<path> not exists`. The
value is a quoted string, a number, `true`, `false`, `null` or a bare word, and its
`{{ variables }}` are resolved first. `extract` runs after a 2xx response.

### Scripts

Pre-request scripts run before sending and can change the request. Post-response
scripts run after and can check it. Scripts in `_folder.yaml` files run first, from
the top folder down, and all scripts of a stage share one scope.

| Name | What it is |
|------|------------|
| `request` | `method`, `url`, `headers`, `query`, `body`; writable before sending |
| `response` | `status`, `headers`, `body`, `json` (parsed, or `()`), `time`, `size`, `url` |
| `vars` | `vars.get("x")`, `vars["x"]`, `vars.set("x", v)`: runtime variables |
| `env` | the selected environment's name |
| `test(name, ok)`, `test(name, ok, detail)` | a check, shown with the asserts |
| `log(x)` | a line in the script log |
| helpers | `uuid()`, `now()`, `timestamp()`, `iso_timestamp()`, `base64_encode`/`_decode`, `hex_encode`, `url_encode`, `md5`, `sha256`, `hmac_sha256`, `hmac_sha256_base64`, `json_parse`, `json_stringify` |

Scripts run in a sandbox: no modules and no file or network access, with limits on
operations, depth, sizes and running time.

### `_folder.yaml`

```yaml
name: Authentication
order:                          # explicit order; others follow alphabetically
  - login
  - refresh-token
headers:                        # added to every request below
  X-Team: core
auth:                           # used by requests whose auth is `inherit`
  type: bearer
  token: '{{ token }}'
variables:
  realm: users
scripts:
  pre: |
    request.headers["X-Request-Id"] = uuid();
source: openapi:specs/api.yaml  # written by an import
```

## Importing

- **curl:** paste a command into the URL bar, or `paralysis import curl '<command>'`.
  The usual flags are understood (`-X -H -d --data-* --json -F -u -k -L --max-time`
  and more), including `$'...'` quoting and line continuations.
- **OpenAPI 3.0 and 3.1** (JSON or YAML, a file or a URL):
  - Each tag becomes a folder and each operation a request.
  - Path parameters become variables, and query and header parameters become rows
    (enabled when required).
  - Bodies come from the examples, or are built from the schemas.
  - The server becomes `<folder>_url` in the environments, and the security scheme
    becomes the folder's auth, with `!secret` variables for the credentials.
- **Insomnia v4 exports:** folders, requests (auth and bodies included) and
  sub-environments as environment files. `{{ _.name }}` becomes `{{ name }}`.

Import again (CLI, or "Re-import from source" on the folder) to follow changes to the
source. A field still as the last import left it takes the new value, a field you
edited is kept, new operations are added, and operations that are gone are reported
but not deleted. What the last import wrote is kept in `local/imports/`, so the merge
works on the machine that did the import. On a fresh clone, existing requests are left
as they are.

## History

History lives in `.paralysis/local/history/`, which is git-ignored, so it stays on your
machine. Each request has its own folder, and each send is a `.json` file (request,
response headers, redirects and timing) plus a `.body` file with the response body as
received. How many sends are kept and how large a stored body may be are set in
`config.yaml` (`history:`). Secret values are masked in the stored request.
