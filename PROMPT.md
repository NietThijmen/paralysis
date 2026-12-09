# Paralysis

A fast, native HTTP client and debugger in the spirit of Insomnia/Postman, written in Rust
with [GPUI](https://www.gpui.rs/). Paralysis keeps everything as plain text files inside
the project it belongs to, so API requests are reviewed, diffed, branched and merged
with git like any other source file.

## Goals

- **Files are the source of truth.** No database and no cloud sync. Every request,
  folder and environment is a human-readable YAML file in the repo.
- **Git-friendly by design.** One request per file, stable key order, no generated IDs
  or timestamps in tracked files, so diffs stay small and merge conflicts stay rare.
- **Secrets never land in git.** Shared config is tracked; personal values and response
  history live in a gitignored folder.
- **Fast and native.** Instant startup, smooth rendering of large responses, no Electron.
- **Debugging, not just sending.** Show timing, redirects, headers, TLS info and raw
  bytes, and keep a history you can diff.

## Non-goals (for now)

- Team sync or hosted accounts (git does this).
- GraphQL, gRPC and WebSocket clients (possible later; see Roadmap).
- Importing every format in existence (start with curl and Insomnia/Postman exports).

## Tech stack

- **UI:** `gpui`
- **HTTP:** `reqwest` on `tokio`
- **Serialization:** `serde`, `serde_yaml` (or `serde_yml`)
- **File watching:** `notify`, so edits made outside the app (git checkout, an editor)
  show up live

---

## Workspace layout

A workspace is any directory with a `.paralysis/` folder in it, usually the root of the
project whose API you are testing. Paralysis finds it by walking up from the current
directory, the way git finds `.git/`.

```
my-project/
└── .paralysis/
    ├── config.yaml              # workspace settings (tracked)
    ├── environments/            # shared environments (tracked)
    │   ├── local.yaml
    │   ├── staging.yaml
    │   └── production.yaml
    ├── requests/                # the request tree (tracked)
    │   ├── _folder.yaml         # optional: settings for the root folder
    │   ├── health.yaml
    │   ├── auth/
    │   │   ├── _folder.yaml     # folder-level headers, auth and order
    │   │   ├── login.yaml
    │   │   └── refresh-token.yaml
    │   └── users/
    │       ├── list-users.yaml
    │       ├── get-user.yaml
    │       └── create-user.yaml
    ├── .gitignore               # generated; ignores local/
    └── local/                   # per-developer state (NOT tracked)
        ├── secrets.yaml         # personal variable overrides, tokens
        ├── state.yaml           # open tabs, active environment, window layout
        ├── cookies.yaml         # cookie jar
        └── history/             # saved responses per request
```

### What is tracked

| Path                  | Tracked | Why                                             |
|-----------------------|---------|-------------------------------------------------|
| `config.yaml`         | yes     | Shared defaults for the whole team              |
| `environments/*.yaml` | yes     | Shared variable sets (no secrets)               |
| `requests/**`         | yes     | The requests themselves                         |
| `local/**`            | **no**  | Secrets, UI state, cookies, response history    |

`paralysis init` creates `.paralysis/.gitignore` containing `local/`, so nothing extra is
needed in the project's own `.gitignore`.

---

## `config.yaml`

Workspace-wide settings and defaults. Every field is optional.

```yaml
name: My Project API
version: 1                       # file format version, for future migrations

defaults:
  base_url: "{{ base_url }}"     # prefix for requests with a relative url
  timeout: 30s
  follow_redirects: true
  max_redirects: 10
  verify_tls: true
  headers:
    Accept: application/json
    User-Agent: paralysis/0.1

default_environment: local

variables:                       # lowest-priority variables, shared by all environments
  api_version: v1
```

## Environments

One file per environment in `environments/`. The file name (without `.yaml`) is the
environment's name.

```yaml
# environments/staging.yaml
variables:
  base_url: https://staging.example.com/api/{{ api_version }}
  user_email: qa@example.com
  # Declared without a value: must come from local/secrets.yaml or the OS environment.
  api_token: !secret
```

`!secret` (or `api_token: ~` with `secret: true`, whichever is simpler to parse) marks a
variable whose value must never be committed. The UI shows a warning when it is unset,
and refuses to save a real value for it into a tracked file.

### `local/secrets.yaml`

```yaml
# Applies to every environment
global:
  user_email: me@example.com

# Applies only to the named environment
environments:
  staging:
    api_token: eyJhbGciOi...
  production:
    api_token: "{{ env.PROD_API_TOKEN }}"   # read from the OS environment
```

### Variable resolution

From lowest to highest priority:

1. `config.yaml` → `variables`
2. `environments/<active>.yaml` → `variables`
3. `_folder.yaml` → `variables`, from the root folder down to the request's folder
4. the request's own `variables`
5. `local/secrets.yaml` → `global`, then `environments.<active>`
6. values set at runtime by response extraction (see Chaining)

Syntax is `{{ name }}`. Built-ins:

- `{{ env.NAME }}` reads an OS environment variable
- `{{ $uuid }}`, `{{ $timestamp }}`, `{{ $isoTimestamp }}`, `{{ $randomInt }}`
- `{{ response.<request-path>.body.<json-path> }}` reads a value from the last
  response of another request (see Chaining)

Unknown variables are a visible error in the UI, never a silent empty string.

---

## Requests

One request per `.yaml` file under `requests/`. The file name is the request's ID
(`users/get-user`) and its default display name. Folders are real directories.

```yaml
# requests/users/create-user.yaml
name: Create user               # optional; defaults to the file name
method: POST
url: /users                     # relative: joined to defaults.base_url
description: |
  Creates a user. Requires an admin token.

query:
  notify: "true"

headers:
  X-Request-Id: "{{ $uuid }}"

auth:
  type: bearer
  token: "{{ api_token }}"

body:
  type: json
  content: |
    {
      "email": "{{ user_email }}",
      "name": "Test User"
    }

options:                        # overrides config.yaml defaults
  timeout: 10s

extract:                        # values saved after a successful response
  user_id: body.id

assert:                         # optional checks shown as pass/fail
  - status == 201
  - body.email == "{{ user_email }}"
```

### Fields

- **method:** `GET POST PUT PATCH DELETE HEAD OPTIONS` or any custom verb
- **url:** absolute, or relative to `base_url`. Path params use `:id` or `{{ id }}`.
- **query / headers:** maps; a list of `{ name, value, enabled }` is also accepted so
  disabled entries and duplicate keys can be kept
- **auth:** `none`, `inherit` (default), `basic`, `bearer`, `api_key` (header or query),
  later `oauth2` and `digest`
- **body.type:** `none`, `json`, `text`, `xml`, `form` (urlencoded), `multipart`,
  `file` (path relative to the workspace), `graphql` (query + variables)

### `_folder.yaml`

Holds settings that every request in the folder (and its subfolders) inherits:

```yaml
name: Authentication
headers:
  X-Client: paralysis
auth:
  type: bearer
  token: "{{ api_token }}"
variables:
  resource: auth
order:                          # optional explicit order; others follow alphabetically
  - login
  - refresh-token
```

### Rules for git friendliness

- Write keys in a fixed order (the order shown above); leave out empty and default fields.
- Use block scalars (`|`) for bodies so a one-field change is a one-line diff.
- No UUIDs, `created_at`, `modified_at` or sort indices in tracked files. Order comes
  from `order:` in `_folder.yaml`, otherwise alphabetical.
- Renaming or moving a request in the UI renames or moves the file, so `git mv`
  detection works.
- Reformatting a file the user edited by hand must not change its meaning; the app
  rewrites only the fields that changed when it can.
- Invalid or conflicted files (for example ones with `<<<<<<<` markers) are shown with
  an error badge and the raw text, and they never crash the workspace.

---

## Chaining requests

`extract` saves values from a response into runtime variables:

```yaml
extract:
  access_token: body.data.token        # JSON path
  session: headers.Set-Cookie
  location: headers.Location
```

Other requests can then use `{{ access_token }}`, or read the last response directly:
`{{ response.auth/login.body.data.token }}`. If the referenced request has no stored
response, the UI offers to send it first.

Runtime variables live in memory and in `local/state.yaml`; they are never written to
tracked files.

---

## UI

Three panes, like Insomnia:

```
┌──────────────┬───────────────────────────┬───────────────────────────┐
│ Sidebar      │ Request editor            │ Response viewer           │
│              │                           │                           │
│ [env: stag ▾]│ [POST ▾] /users    [Send] │ 201 Created · 142 ms · 2KB│
│ 🔍 filter    │                           │                           │
│ ▾ auth       │ Params Headers Auth Body  │ Body Headers Cookies      │
│   login      │ Vars Extract Assert Docs  │ Timeline Asserts History  │
│   refresh    │                           │                           │
│ ▾ users      │  { "email": "..." }       │  { "id": 42, ... }        │
│   list       │                           │                           │
│ • create     │                           │                           │
└──────────────┴───────────────────────────┴───────────────────────────┘
```

### Sidebar
- Tree that mirrors `requests/`, with method badges
- Environment switcher at the top
- Fuzzy filter; create, rename, duplicate, move (drag and drop) and delete
- Marks for requests with unsaved edits, and for files changed on disk or in git
  (modified, untracked, conflicted)

### Request editor
- Method dropdown and URL bar with variable highlighting; hovering a variable shows its
  resolved value and where it came from
- Tabs: Params, Headers, Auth, Body, Variables, Extract, Assert, Docs
- Body editor with syntax highlighting and formatting for JSON, XML and GraphQL
- Paste a `curl` command into the URL bar to import it
- "Copy as curl" (with variables resolved or left as they are)

### Response viewer
- Status, total time, size; a colored status badge
- **Body:** pretty view (JSON tree, XML, HTML source, image preview), raw view, hex
  view for binary; search; JSON path filter
- **Headers** and **Cookies**
- **Timeline:** DNS, connect, TLS, time to first byte, download; redirect chain with
  each hop's status and headers; the exact request as sent
- **Asserts:** pass/fail list
- **History:** earlier responses for this request from `local/history/`, with a diff
  between any two

### Keyboard
- `Cmd+Enter` send · `Cmd+S` save · `Cmd+P` jump to request · `Cmd+E` switch
  environment · `Cmd+N` new request · `Cmd+.` cancel the request in flight

### Saving
Edits are held in memory and the sidebar marks them; `Cmd+S` writes the file. An
autosave setting can be turned on in `local/state.yaml`. If the file changes on disk
while there are unsaved edits, the user picks: keep mine, take theirs, or show a diff.

---

## Response history

- Stored in `local/history/<request-path>/<timestamp>.json`: the request as sent
  (resolved, with secrets masked), status, headers, timing and body
- Bodies over a size limit (for example 5 MB) go to a separate file; keep the last N
  responses per request (configurable, default 20)
- Never tracked by git

---

## CLI

The same binary runs headless, which makes requests usable in scripts and CI:

```
paralysis                       # open the GUI for the workspace found from cwd
paralysis init                  # create .paralysis/ with config, gitignore and an example
paralysis run users/get-user    # send one request, print the response
paralysis run users/ --env staging --assert   # run a folder; exit 1 if an assert fails
paralysis env list | use <name>
paralysis import curl '<curl command>'
paralysis import insomnia export.json
```

---

## Architecture

```
src/
├── main.rs              # argument parsing: GUI or CLI
├── workspace/
│   ├── mod.rs           # find .paralysis/, load and watch the tree
│   ├── config.rs        # config.yaml model
│   ├── environment.rs   # environments and secrets
│   ├── request.rs       # request and _folder.yaml models, serde
│   └── writer.rs        # stable, minimal-diff YAML writing
├── vars/                # template parsing, resolution, built-ins
├── http/
│   ├── client.rs        # build a reqwest request from a resolved request
│   ├── timing.rs        # timeline capture
│   └── response.rs      # response model, extraction, asserts
├── history/             # local/history storage
├── git/                 # read-only git status for the sidebar badges
├── cli/                 # headless commands
└── ui/
    ├── app.rs
    ├── sidebar.rs
    ├── request_editor.rs
    ├── response_view.rs
    └── components/      # tabs, key-value table, code editor, dropdowns
```

- `workspace`, `vars` and `http` must not depend on `ui`, so the CLI and tests use them
  directly.
- The HTTP layer runs on a tokio runtime and sends results back to GPUI over a channel;
  the UI thread never blocks on the network.
- Note: `reqwest` does not expose per-phase timing (DNS, connect, TLS). The first
  version reports total time and time to first byte. Full timing may need a custom
  connector or a lower-level client such as `hyper` directly.

---

## Milestones

1. **Core model:** load `.paralysis/`, parse config, environments and requests; resolve
   variables; `paralysis run` from the CLI.
2. **Basic GUI:** sidebar tree, request editor (method, URL, headers, JSON body), send
   and show the response body, status and headers.
3. **Saving:** write requests back with stable formatting; create, rename, move and
   delete from the sidebar; file watcher.
4. **Environments and secrets:** switcher, `local/secrets.yaml`, unset-secret warnings.
5. **Debugging:** timeline, redirect chain, history and response diff, copy as curl,
   curl import.
6. **Chaining and asserts:** `extract`, `assert`, running a folder from the CLI.
7. **Polish:** git status badges, conflict handling, themes, keyboard palette.

## Roadmap ideas

- GraphQL schema introspection and autocomplete
- WebSocket and Server-Sent Events
- OpenAPI import and generating requests from a spec
- Pre-request and post-response scripts (for example via an embedded `rhai` engine)
- Mock server from saved responses

## Open questions

- `!secret` tag or `secret: true` field? A custom tag is shorter but less portable
  across YAML tools.
- Should requests get a `.req.yaml` extension so they are easy to tell apart from
  other YAML in editors and tooling?
- Should runtime variables from `extract` survive restarts, or reset each session?
- How much of a request should be editable as raw YAML in the app (a "source" tab)?
