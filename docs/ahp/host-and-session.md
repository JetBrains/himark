# Host and session: who owns what

Status: agreed and built 2026-12-16, except where "Open" at the end
says otherwise.

## The rule

The host owns every fact about the machine. A session owns one
piece of agent work. A session NAMES host things (its folders, the
change sets it cares about); it does not own them.

This is the split of the protocol itself
(https://microsoft.github.io/agent-host-protocol/):

- The root channel `ahp-root://` holds agents, terminals and host
  configuration. Every `resource*` command and `createResourceWatch`
  targets the root. Access is gated by `resourceRequest`, not by a
  session. Terminals and watches are channels of their own, created
  through the root.
- `SessionState` holds the chats, the active clients and their
  tools, configuration, the input the session waits for and its
  annotations. `workingDirectories` is "the working directories the
  session's agent has tool access to": the agent's scope, not a
  namespace for files.
- `SessionState.changesets` is a catalogue of URI templates. The
  state of a change set lives at its URI.

| Host | Session |
|---|---|
| Files, watches, terminals | Chats, turns, input requests |
| Document mirrors (ahp-documents) | Working directories |
| Language servers, diagnostics (ahp-lsp) | Annotations (comments) |
| Search (ahp-locations) | The catalogue of its change sets |
| Change sets and history of a repository | Configuration, tools |

## A session is a workspace

A session is a working set: its folders, its chats, what the user
and the agent are doing together. That makes it the universal
context. A request names its context as directly as it can: a
document, a folder, a channel. Where nothing more direct exists, it
names the session.

So a language-server call about a document goes to the root, and the
document says which server; a call about a whole workspace, and a
reload, go to a session's channel, and the host reads that session's
working directories (docs/ahp/ahp-lsp.md §2.3, §5.1). The host never
guesses a workspace: such a call on the root is refused.

## A location is a host and a path

The authority of a `ResourceLocation` names the host: `local` for
the local host, `ahp:<host>` for another. It does not name a
session. Two sessions on one folder hold equal locations.

What a client does with a file goes to the host:

- `resourceRead`, `resourceWrite`, `resourceList` and the rest take
  `ahp-root://` as their channel.
- `openDocument` (docs/ahp/ahp-documents.md) takes `ahp-root://`.
  The host keeps one mirror for a file, whoever opened it. It lives
  while a client is subscribed to its channel.
- `lsp`, `lsp/capabilities` and `lsp/diagnostics`
  (docs/ahp/ahp-lsp.md) take `ahp-root://` for a call about a
  document. The host picks the
  language server by the longest working directory, of any session,
  that contains the file. There is one diagnostics channel for the
  host.
- A locations search names its folders in the ask.

A host accepts a session channel on these calls too and reads
nothing from it: a client that has a session may send it, and a
client of an older build keeps working.

What still needs the session, and gets it from where the work
started, not from a location:

- Comments: the annotations channel is the session's. The comments
  driver of a session is minted with its session.
- A language-server call about a whole workspace, and `lsp/reload`
  ("A session is a workspace" above).
- The window: which folders the tree shows, which repositories
  Changes and History show. That is the session's folder list.

## The client: one model, one reader

What the host has one of, the client has one of. These are entities
that the `Host` row mints once (`HostCollections`,
`frontend/ahp-session/src/session/state.rs`); a session holds their
ids like anyone else and owns none of them:

- `OpenDocuments`, with its document channels (docsync);
- the diagnostics and the enrichment drivers;
- `ChangeSets` and `History`, with their drivers and the canvas
  router.

A file open in two sessions is one document with an editor in each.
A channel therefore has one reader on a connection, and the wire
keeps one queue for a channel. A reader that needs its own copy of a
channel's actions is a second model, and a second model is the
fault.

Views live inside their model, always. A session or a window layout
refers to a view by the model's id and the view's id. A view cannot
have another owner than its model, cannot outlive it, and a landing
on the model updates its views in the same place.

### Which session an editor belongs to

A location does not tell, and a document is open in several
sessions. The editor tells: each session has one markup id
(`SessionState::markup`), and the editors that the session's windows
mount show it (`Workspace::session_markups`, the `shown` list of
`Document::add_editor`). No other editor does.
A mounted view (a shell without windows) is bound to its
session after it is minted (`hiahp::sessions::remember_session`), and
its editor takes the session's markup then.
`Hosts::session_of_editor_markups` reads the session back. The `@`
completion and the add-comment command use it.

Nothing asks "which session owns this document": a document belongs
to a host. Code that holds a documents id and needs a sibling reads
the host's collections (`Hosts::collections_of_documents`); code that
acts for a session reads the session off the editor.

### What a session adds to a host document

Comment cards belong to one session and show only in its windows
(ruled 2026-12-16):

- The anchors of a session's cards go into the session's markup in
  the document. It is View-scoped
  (`editor::markup::MarkupScope::View`), so only the session's
  editors show them.
- The card is a view of `Comments`, so it lives in `Comments`
  (`card_views`). The document's inlay holds a reference
  (`comments::view::CommentCard`: the collection's id and the card's
  id) that reads the card when it draws and hands it its commands.
- A new comment goes to the session of the window it was made in.

A search wash is one session's too: its markup is View-scoped and
shown on the editors that show the session's markup.

One hook serves the session halves of a host document's opening and
closing (`SessionDocumentHook`): it reads the sessions off the
catalog, so a session that comes or goes installs nothing.

## Change sets and history

See docs/ahp/vcs.md, "The model: a change set is a URL". Locations
are free of the session, so the working copy and the history of a
repository are keyed by the folder's location, and `ChangeSets` and
`History` belong to the host.

A session lists the folders it works in. The model keeps one list
for each session (`FolderListId`, `Changes::folders`); a Changes or
History view shows the folders of the list it was opened over. The
driver (`ahp_changes::changes::ChangesWire`, one for a host) keeps
only which list is which session's, and attaches a folder while some
list holds it.

## Open

- The references peek (`locations::peek`) keeps its card's view in
  the document's inlay, and its markup shows on every editor: the
  fault that the comment cards had.
- A search wash shows on the session's editors that stand when the
  wash lands (`locations::views::WashDocument`). An editor that the
  session mounts on the document later does not show it.
- A host of an older build refuses the root channel where it
  expects a session.
