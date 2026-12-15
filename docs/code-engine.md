# Code Engine: language servers from the Code Engine Host

Status: **PARTLY BUILT** (2026-12-09). §14 says what is built, what is
tested and what is left.

The agent host decides today which language server serves a file. It
has one rule: `.rs` runs `rust-analyzer`, which it searches on the
machine (`backend/agent-host/src/lsp.rs`, `discover_rust_analyzer`).
This design gives that decision to the **Code Engine Host** (CEH, the
binary `ceh`). CEH reads the configuration of a project, resolves and
installs the server versions, and answers the commands to run. The
agent host runs the commands and speaks LSP, as it does today.

The AHP wire of `docs/ahp/ahp-lsp.md` keeps its shape. The change is
inside the host, plus one new status channel (§9).

The CEH sources and specifications are in the JetBrains monorepo, at
`code-engine/ceh/`. The documents this design reads:

| Document | What it holds |
|---|---|
| `docs/protocol.md`, `docs/protocol-reference.md`, `openapi.yaml` | the control protocol |
| `docs/project.md` | the configuration, the launch set, the `initialize` of an entry |
| `docs/paths.md` | the state directory, the endpoint, the lock |
| `docs/client.md` | the Go client, the model for §4 |
| `docs/delivery.md`, "Health reports" | what a client reports |
| `docs/licensing.md` | the consents and the EULA gate |
| `idecli/docs/backends.md`, "Through the Code Engine Host" | the first client, the model for §6 to §8 |
| `idecli/docs/configuration.md` | the files `.idecli` and `.idecli.local` |

## 1. What CEH does and what it does not

Three facts of CEH shape the design.

1. **CEH starts no language server.** A language server is a
   "client-run" service. The operation `POST /v2/workspaces/open` takes
   a path and answers a **launch set**: one **launch entry** per
   enabled server, with the absolute executable, the arguments, the
   complete environment, the working directory and the `initialize`
   parameters. The client starts the process and owns its LSP session.
   CEH sends no LSP message and parses none.
2. **CEH detects nothing.** The enablement is the file `.idecli` (or
   `.idecli.local`) of the project. A path that no file governs answers
   404 `not-configured`. The rules that CEH owns are: the catalog of 17
   server kinds, the globs of each language, the versions, the
   download, the defaults of `initialize`, the handling of linked git
   worktrees, the EULA gate and the health of a build. The rule "this
   tree has a `Cargo.toml`, so enable Rust" exists nowhere in CEH. The
   command `ide init-project` of idecli writes the file. §12 asks who
   writes it for a himark user.
3. **All entries are stdio.** The IntelliJ server entry runs
   `lsp-router` over stdio. So the process and framing code of `lsp.rs`
   serves every kind unchanged.

So the agent host becomes the second client of the control protocol,
in the role of the runtime of idecli. It does not use the attach, the
channels or the tools service of CEH.

## 2. The shape

```
himark ── AHP lsp/* ──► himark-agent-host ── HTTP/2 over UDS ──► ceh
                          │  lsp::Pool                            (open, jobs, reports)
                          │
                          └── stdio LSP ──► lsp-router, rust-analyzer, tsgo, clangd, …
```

Two new files and one changed file, all in `backend/agent-host`:

| Part | File | Job |
|---|---|---|
| CEH client, wire types, launch sets | `src/ceh.rs` | find or start `ceh`, the session, the operations, the cache, the routing, the refresh |
| Position conversion | `src/lsp_positions.rs` | utf-8 of the wire to utf-16 of a server and back (§7.5) |
| Server pool | `src/lsp.rs` | keyed by root and server id, started from a launch entry |

`server.rs` keeps the AHP surface. Its `lsp_route` asks `sets` in
place of the extension table.

## 3. Two sources of servers

`lsp_route` answers from one of two sources, chosen per path:

- **CEH**, when a `ceh` is found (§4) and a configuration governs the
  path.
- **The built-in table**, `HostConfig.language_servers`, in the two
  other cases: no `ceh` on the machine, or 404 `not-configured`.

The built-in table stays for the reason the naive search stays beside
FSP (`docs/file-search.md` §2): himark is public and CEH is a JetBrains
product. A public build without `ceh` must work as it does today. A
CEH failure other than `not-configured` never falls back to the table.
It shows in the status channel (§9). `HIMARK_CEH=0` turns the CEH
source off.

## 4. The CEH client

### 4.1 Finding the host

The endpoint is a pure function of the state directory
(`docs/paths.md`), so the client computes it:

- the state directory is `CEH_STATE_DIR`, else
  `~/Library/Application Support/JetBrains/CodeEngine` on macOS, else
  `$XDG_STATE_HOME/JetBrains/CodeEngine`, else
  `~/.local/state/JetBrains/CodeEngine`;
- the endpoint is `CEH_ENDPOINT` (`unix:<path>`), else
  `<state>/ceh.sock` when that path is at most 100 bytes, else
  `<temp>/ceh-<uid>/ceh-<h>.sock`, where `<h>` is the first 16 hex
  characters of the SHA-256 of the state directory.

`GET /v1/status` needs no token. A host that answers is used, whatever
its version. When none answers, the client starts one:

1. The binary is `HIMARK_CEH_BIN`, else `<state>/bin/ceh` (the home
   that CEH updates), else `ceh` beside the daemon executable, else
   `ceh` on the `PATH`. The installer of idecli links it into
   `~/.local/bin`.
2. The client runs `ceh run`, detached, with the state directory as
   the working directory and `CEH_STATE_DIR` and `CEH_ENDPOINT` in the
   environment.
3. It polls the status for at most 60 seconds. An exit with code 81
   means that another host won the race. The poll continues.

The Go client chooses between the home and the binary beside it by
version and by pin. This design does not copy that rule. It prefers the
home. §12 asks CEH for a command that owns the choice.

Windows is out of scope. The agent host is a Unix daemon today.

### 4.2 The transport

The endpoint speaks cleartext HTTP/2 with prior knowledge. HTTP/1.1
gets a 505. The client uses `hyper` with the `client` and `http2`
features over a `tokio::net::UnixStream`. `axum` brings `hyper` into
the crate already. The feature set is new.

### 4.3 The session

```
POST /v1/sessions  {"clientName": "himark", "clientVersion": "<build>", "protocolVersions": [2]}
201  {"sessionId", "token", "protocolVersion": 2, "apiLevel", "leaseSeconds": 30}
```

- Every later request carries the token in the header `ceh-token`.
- The client needs `apiLevel` 7 or higher, the level of `roots` and
  `languageGlobs`. A lower host is reported in the status channel and
  no server starts from it.
- The client reads a field it does not know as absent and ignores an
  unknown one. It sends only the fields of this document.
- A heartbeat goes three times per lease.
- **The session is short-lived.** A CEH session keeps CEH alive, and
  the agent host is a daemon that runs for days. So the client opens
  the session for a control request and ends it 60 seconds after the
  last one. No launched server depends on the session. A health report
  goes on any live session of the same `clientName`.
- A 401 opens a new session once. A 503 `host-updating` or
  `host-shutting-down` waits for the status and starts no second host.

`clientName` is the client kind of the health evaluation. A build that
fails under himark is quarantined for himark and not for idecli.

### 4.4 The operations

| Operation | Route | Use |
|---|---|---|
| `getStatus` | `GET /v1/status` | discovery |
| `openSession`, `heartbeat`, `endSession` | `/v1/sessions…` | §4.3 |
| `openLaunch` | `POST /v2/workspaces/open` | the launch set, §5 |
| `getJob` | `GET /v1/jobs/{job}` | the progress of an install |
| `postReport` | `POST /v1/services/{service}/versions/{version}/reports` | §8 |
| `getSearchDaemon` | `GET /v1/search/daemon` | the socket of the shared search daemon, `docs/file-search.md` §5 |
| `listServices` | `GET /v1/services` | the bundle of the tools service, for its `fsp-server` |

The structs are written by hand in `ceh.rs`. Nine operations do not
justify a generator, and the `CONNECT` channel is not used.

## 5. The launch set

### 5.1 The open

```
POST /v2/workspaces/open  {"path": "<absolute path of the file>"}
```

The client sends `path` alone. It sends no `devOverlay`, so a server
with a developer value answers as `not-launchable`. The answers:

| Answer | Meaning | What the host does |
|---|---|---|
| 200 `LaunchSet` | `project`, `roots`, `servers`, `unavailable` | holds the set (§5.2) |
| 202 `LaunchJobs` | CEH installs versions; no entry is executable | polls each job, publishes the progress, opens again |
| 404 `not-configured` | no `.idecli` governs the path | the built-in table (§3) |
| 422 `invalid-configuration` | a file fails the validation | status `invalidConfiguration` with the message |
| 428 `eula-required` | the EULA of a version is not accepted | status `eulaRequired` (§10) |
| 409 `bundle-damaged`, 503 `feed-unavailable`, other | CEH cannot answer now | status `unavailable` with the code and the message |

An install can take minutes. The open runs on its own task under a
budget of 10 minutes. No request and no document feed waits for it
(§7.2).

### 5.2 The cache

`sets` holds one launch set per governing root, the `project.root` of
the answer. A set names:

- `roots`: the governing root, then the roots of its `includes`;
- `servers`: the entries, each with `root`, `serverId`, `order`,
  `languageGlobs`, `launch`, `initialize`, `exitCodes`, `provenance`
  and `revision`;
- `unavailable`: the records, each with a `reason` and a `message`.

A path that no held root contains causes an open. A
`not-configured` answer is held for the directory for 30 seconds, and
it is dropped when the host itself writes a `.idecli` or
`.idecli.local` file. Without that hold, each keystroke in an
unconfigured tree would ask CEH.

### 5.3 The refresh

The host opens a held set again in four cases:

1. A configuration file changed. Each entry names `configuration` and
   `localConfiguration` with the SHA-256 of the bytes that CEH read.
   The host compares the hashes when a watch event names such a file,
   and at most once per 30 seconds otherwise.
2. An entry is within one hour of `expiresAt`. An entry lives 24 hours.
3. A server of the set exited or failed its start (§8). CEH can then
   answer another version.
4. The user asks: `lsp/reload` (docs/ahp/ahp-lsp.md §5.1), the command
   "Restart Language Servers" of the palette. This case also stops the
   servers whose `revision` did not change.

The `revision` of an entry decides what happens to a running server.
It covers the configuration, the resolved version and the command.

| The new set, per `root` and `serverId` | Action |
|---|---|
| same `revision` | the server runs on; the host keeps the `launchId` it started with |
| another `revision` | stop, start from the new entry, replay the documents (§7.2) |
| no entry | stop |
| a new entry | start at the next routed document or request |

## 6. Routing

The rule is the rule of idecli (`backends.md`, phase 2), for a file
URI. A session's working directories stay the authority check: a path
outside all of them routes nowhere, as today.

1. Take the deepest root of the set's `roots` that contains the path.
   A root without a server counts, so a nested root shadows its parent.
2. Take the candidates of that root, its entries and its `unavailable`
   records, sorted by `order`.
3. The first candidate with a glob of `languageGlobs` that matches the
   **file name** wins. The key of that glob is the language of the
   file. `*` and `?` are the only wildcards. A glob `*.ext` ignores the
   case.
4. A file that no glob matches goes to the entry of the catalog id
   `intellij-server` of the root when its language is `json`,
   `properties`, `xml` or `yaml`.
5. A winning `unavailable` record answers `NoLanguageServer` with its
   reason and message. No later candidate stands in.
6. Otherwise no server serves the file.

A call without `textDocument.uri` routes today to the placeholder
`<first working directory>/_`. With CEH it takes the root of the first
working directory: the one entry of that root, else its
`intellij-server` entry, else `NoLanguageServer`.

The route result is `(root, serverId, language)`. The language replaces
`language_of` in `didOpen`. The two variants of idecli apply: `.tsx`
opens as `typescriptreact` and `.jsx` as `javascriptreact`.

One file has one server. So the diagnostics channel and
`lsp/capabilities` keep their shape.

## 7. Running a server

### 7.1 The launch

`Pool` is keyed by `(root, serverId)`. Several servers can serve one
root. `Server::spawn` takes the entry in place of a command string:

- the executable, the arguments and the working directory are the
  entry's. The host searches no `PATH` and expands nothing. An
  executable that is not an absolute path of a file fails the launch;
- the environment is the entry's, complete: `env_clear()`, then
  `launch.env`. `extended_path()` stays for the built-in table only;
- the child gets a process group of its own. A stop sends `shutdown`
  and `exit`, then `SIGTERM` to the group, then `SIGKILL` after three
  seconds. The shared IntelliJ server that `lsp-router` starts lives
  outside the group and survives, by design of the router;
- the standard error goes to
  `~/.himark/agent-host/logs/lsp/<serverId>/<launchId>.<execution>.log`,
  ten files per server. Today it goes to `/dev/null`.

The `initialize` request is the entry's `initialize` as it came
(`rootUri`, `rootPath`, `workspaceFolders`, `initializationOptions`)
plus what the host owns: `processId`, `clientInfo`, and the
`capabilities` of today with `experimental.workspaceReady: true`. The
host composes no option. CEH has put the workspace ids, the worktree
fork (`fromWorkspace`) and the defaults of each kind into the options.

### 7.2 Documents

The document feed runs on one thread under the ORDER LAW. It must not
wait for CEH. So the feed only looks up the held sets:

- the route names a live server: `didOpen`, `didChange`, `didSave` and
  `didClose` go to it, as today;
- the route is not known yet, or the server is not up: the feed asks
  `sets` for an open in the background and sends nothing.

When a server becomes initialized, the host **replays**: each mirrored
document that routes to it gets a `didOpen` with its current text. The
source is the snapshot that FSP replays from (`overlay_snapshot`). The
same replay serves the first start, a restart after a new `revision`
and a relaunch after a crash.

### 7.3 Requests and readiness

A server has two gates:

- **initialized**: the `initialize` answer arrived. Requests flow.
- **ready**: the readiness rule of the server holds. The rule comes
  from the `initialize` result, as in idecli:

| The `initialize` result | Ready at |
|---|---|
| an object in `capabilities.experimental.workspaceReady` | the notification `jetbrains/workspaceReady` |
| `serverInfo.name` is `IntelliJ Language Server by JetBrains`, or `experimental.readyForTest: true` | the notification `intellij/ready-for-test` |
| anything else | the `initialize` answer |

A forwarded request waits for **initialized**. It waits for **ready**
only when the readiness object has `allRequestsWait: true`, which
ReSharper sets. An interactive editor wants a partial answer from an
indexing server more than no answer.

A request for a server that installs or starts answers
`NoLanguageServer` at once, with `data.status` (§9). The client asks
again when the status channel says `ready`.

Server-initiated requests keep the answer `{"result": null}`
(`ahp-lsp.md` §7.2).

### 7.4 Stop and relaunch

- A server stops when no session working directory contains its root
  for 10 minutes. Today a server never stops.
- A server that exits is relaunched at the next routed document or
  request, as the next `execution` of its entry. After three failed
  executions in five minutes the server is `failed` until its set is
  refreshed.
- An exit with a code that `exitCodes` names as `license` causes no
  relaunch (§10).

### 7.5 Position encoding

The AHP wire carries utf-8 columns (`ahp-lsp.md` §4). The host offers
`utf-8` to every server. The IntelliJ server ignores the offer: its
`initialize` result names no `positionEncoding`, which means utf-16 by
the LSP specification. A probe of the real server on 2026-12-09 showed
this. So the host converts for such a server:

- the positions of a forwarded request, to utf-16;
- the ranges of `didChange`, to utf-16;
- every position of a result and of a published diagnostic, to utf-8;
- the relative encoding of `semanticTokens`, to utf-8.

A position belongs to the document that the nearest enclosing object
names: `uri`, `textDocument.uri`, a key of a `changes` map, or
`targetUri` for the `target*` members of a `LocationLink`. The
conversion needs the text of the line. The server object keeps the
text of each synced document as the server holds it. A document that
is not open is read from the disk, up to 8 MiB. A document that is
ASCII needs no conversion and gets none.

A server that answers `utf-8`, such as rust-analyzer, gets no
conversion.

## 8. Health reports

CEH cannot judge a build, so the client reports. The reports choose
the fallback version of the next open. They are best effort: a failed
report is logged and changes nothing.

A report names the `launchId` of the entry, the `execution` from 1,
a `revision`, an `outcome` and a `reason` of at most 1 KiB. Only an
entry with `provenance.source: host` is reported.

| When | Revision | Outcome |
|---|---|---|
| the server is ready (§7.3) | 1 | `served` |
| `initialize` answered an error or a malformed result | 1 | `failed` |
| `initialize` ran out of time | 1 | `unknown` |
| the host stopped the server after it was ready | 2 | `served` |
| the host stopped the server before it was ready | 2 | `unknown` |
| an exit with a `license` code | 2 | `declined` |
| another exit code or a signal | 2 | `failed` |

Left out of the first version: the outcome `unattributed`, for a router
that joined a shared server of another build. It needs the comparison
of `serverInfo.version` with the provenance.

## 9. The status channel

A server can now install for minutes, wait for an EULA or be
unavailable. The client needs that state to show it and to ask again.
State travels as a channel, as diagnostics do. This is the one
addition to `ahp-lsp.md`.

`lsp/servers {channel: <session>}` answers
`{channel: "ahp-lsp-servers:/<uuid>"}`, one per session, idempotent.
The snapshot:

```typescript
interface ServersState {
  /** Keyed by "<root>#<serverId>". */
  servers: { [key: string]: ServerStatus };
}

interface ServerStatus {
  root: string;            // resource URI
  serverId: string;
  kind?: string;           // the catalog id; absent for a built-in or custom server
  source: "ceh" | "builtin";
  languages: string[];
  version?: string;
  status: "installing" | "starting" | "indexing" | "ready" | "stopped"
        | "failed" | "unavailable" | "eulaRequired" | "licenseRequired"
        | "invalidConfiguration";
  /** installing: bytes done and total of the job. */
  progress?: { bytes: number; total: number };
  /** The reason of CEH or the last lines of the server log. */
  message?: string;
}
```

One action, `lspServers/changed {key, server?}`, replaces the entry or
removes it. `indexing` is the state between initialized and ready.
`lsp/servers/reload {channel}` drops the held sets of the session's
directories and opens them again.

The rendering of the channel in the client is not part of this design.

## 10. Consents and licensing

- **Data sharing.** The agent host never sets the level. An absent
  level is `none`. A level that the user set through idecli applies,
  because CEH holds one store for every client.
- **The EULA.** A 428 carries the service, the version, the hash and
  the text. The first version shows `eulaRequired` with the instruction
  to run `ide login` in the project. An acceptance there is recorded in
  CEH, and the next open passes. A later version can show the text in
  himark and record the hash with `PUT /v1/consents/eula`.
- **The license.** CEH enforces none. A server of the IntelliJ family
  exits with a code that the entry names as `license` (7 and 11). The
  status is `licenseRequired`, with the same instruction.

## 11. Tests

- **A stub CEH** in `testing.rs`: an HTTP/2 server on a Unix socket
  that answers canned launch sets. Its entries run the Python LSP stub
  that the tests of today use. It covers the routing, two servers in
  one root, the 202 path, a new `revision`, the replay, the fallback on
  `not-configured` and the reports that the stub receives.
- **Unit tests** of the glob match and of the routing over a literal
  launch set, with the cases of `backends.md`.
- **One opt-in test** with a real `ceh`, behind `HIMARK_CEH_BIN`, on a
  root with `{"lsp-servers": {"rust-analyzer": {}}}`.

## 12. Open questions

1. **Who writes `.idecli`?** CEH detects nothing (§1). Three options:
   the user runs `ide init-project`; himark offers a command that
   writes `.idecli.local`, as Draft does; CEH grows a detection
   operation. Without one of them, a himark user without idecli gets
   the built-in table only. This decides how much the integration
   gives on day one.
2. **Position encoding.** Resolved: the IntelliJ server counts utf-16
   units, and the host converts (§7.5). `ahp-lsp.md` §4 still says
   that the host applies no conversion; that sentence needs an update.
   ReSharper is not verified.
3. **Distribution.** himark does not ship `ceh`. The first version uses
   the `ceh` of an idecli installation. The alternative is to bundle
   `ceh` beside `himark-agent-host`, as `fsp-server` can be.
4. **A start command of CEH.** The choice between the home binary and
   the binary beside the client is a rule of the Go client. A command
   such as `ceh ensure` would give that rule to every client.
5. **The clangd index of a worktree.** The entry names `fromWorkspace`,
   and idecli copies the index of the main tree. This design leaves the
   copy out.
6. **The orphan child.** idecli runs a guardian per child, so a killed
   runtime leaves no server. This design relies on the end of the
   child's standard input. A server that ignores it stays.

## 13. The remote test machine

The battle test is a fresh Linux machine in AWS with the monorepo, the
agent host on it and himark as the editor. The machine has no Claude
Code session hook, so nothing installs CEH there by itself.

1. Install idecli, which places `ide` and `ceh` in `~/.jetbrains/idecli`
   and links them into `~/.local/bin`:
   `curl -fsSL 'https://packages.jetbrains.team/files/p/ij/intellix-install-80b459a2-cc2c-488e-9c5b-042130bee33d/install.sh' | bash`.
   Set `IDECLI_AGENT=none` to skip the agent integrations.
2. Accept the EULA and choose the data sharing level: `ide login` in a
   terminal. `ide login` has a headless form with `--accept-eula`
   (`idecli/docs/login.md`). `CEH_DATA_SHARING` and
   `CEH_LICENSE_SERVER` fill the level and the license server of a
   host that holds none.
3. Clone the monorepo. Its `.idecli` enables the IntelliJ server.
4. Start `himark-agent-host`. It finds `ceh` in `~/.jetbrains/idecli`,
   in `~/.local/bin` or on the `PATH`, and starts it at the first
   routed file.
5. Connect himark over the web face or the tailnet
   (`docs/ahp/remote.md`).

The first open of a Java or Kotlin file downloads the IntelliJ server.
Then the server imports and indexes the monorepo, which takes long on
a cold machine. The host log (`[ceh]` and `[lsp]` lines) shows the
install progress, a refusal and the end of a server. Until §9 is built,
that log is the only place that shows them.

Not verified here: the Linux build of the host, the license of the
IntelliJ server on a machine without a JetBrains Account login, and
the time of the first import.

## 14. What is built

Built and tested on 2026-12-09:

| Part | Test |
|---|---|
| The CEH client: discovery, start, session, open, job wait, report (§4, §5.1) | `tests/ceh.rs` against a stub host; against the real host on macOS |
| The cache, the negative hold, the routing (§5.2, §6) | unit tests in `src/ceh.rs` |
| The pool by root and server id, the launch from an entry, the log file (§7.1) | `tests/ceh.rs` |
| The replay of open documents onto a server that starts late (§7.2) | `tests/ceh.rs` |
| The position conversion (§7.5) | unit tests in `src/lsp_positions.rs`; `tests/ceh.rs` |
| The fallback to the built-in table (§3) | `tests/ceh.rs` |
| `lsp/reload` and the palette command "Restart Language Servers" (§5.3) | `tests/ceh.rs`; `the_restart_command_starts_a_new_language_server` in `himark-plugins` |
| The report of the readiness gate (§8) | `tests/ceh.rs`; the real host recorded `served` for `himark` |
| The search server from CEH: the dial of the shared daemon, the binary of the tools bundle (`docs/file-search.md` §5) | `the_search_engine_dials_the_daemon_that_ceh_names` in `tests/ceh.rs`; unit tests in `src/ceh.rs` and `src/fsp.rs` |

`the_intellij_server_of_a_configured_root_answers` in `tests/ceh.rs`
runs against a real host when `HIMARK_CEH_E2E_ROOT`, `_FILE` and
`_SYMBOL` are set. On the monorepo it got a hover, 255 references and
the semantic tokens of a Java file from the IntelliJ server.

Built and not covered by a test:

- the refresh of a set after a configuration change, and the restart
  of a server whose `revision` changed (§5.3);
- the report at the end of a server and the relaunch limit (§7.4, §8);
- the `didChange` conversion against a real server.

Not built:

- the status channel (§9). The host log is the only status;
- the stop of a server that no session uses (§7.4);
- the outcome `unknown` for an `initialize` that ran out of time;
- an EULA dialog in himark (§10);
- everything in §12 that is still open.

## 15. The order of the remaining work

1. The status channel (§9), so the editor shows an install and a
   refusal.
2. Tests of the refresh by `revision` and of the end of a server.
3. The stop of an unused server.
4. The decisions of §12.
