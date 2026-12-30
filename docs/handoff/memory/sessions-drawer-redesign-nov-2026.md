---
name: sessions-drawer-redesign-nov-2026
description: "Nov 12 2026 sessions drawer rebuilt to the mock — hosts as headings, live-vs-older fold, add-host menu (tailnet/URL), host identity via initialize _meta, composer folder combo only for newborn sessions"
metadata:
  node_type: memory
  type: project
  originSessionId: 924ef19c-8700-4d4d-a171-c656228fa2d1
  modified: 2026-11-12T01:25:31.951Z
---

Nov 12 2026: the Sessions drawer (`ahp_session::session::drawer`) was rebuilt to the typographic mock (Sessions.dc.html in the redesign artifact). User-decided semantics, not derivable from code:

- **"Live" rows are not time-based.** A session stands above the "Older · N" fold when a turn is running/blocked right now OR it is open in this client (window's own, or entered in this app: `host.states` has it). Everything else is older; past `fold_preview` (5) rows a fold line toggles show all / show less. Older rows are GROUPED by their folder set (a quiet folders heading, rows indented two steps under it; "no folder" for none), groups ordered by their newest row.
- **Host heading = machine name + OS**, answered by the agent host's `initialize` `_meta` (`hostName`, `os`) → `RootInfo.machine/os` → `Host.machine/os`; the registered label is only the fallback. Offline hosts show "offline" + Reconnect; activating a heading = new session (connected) or connect nudge.
- **Placeholders hidden**: title "New Session" (`summary::is_placeholder`) means never prompted; hidden unless it is the window's open session.
- **Add host** is a header word opening a two-way menu: Connect to tailnet (`ahp_session::tailnet::TailnetFlows::connect`) or Enter URL (inline field). The tailnet vocabulary (`TailnetState/FaceState/Flows`) now lives in `ahp_session::tailnet`; `hitailnet` re-exports and writes it.
- **Tailnet**: Share Host on Tailnet enrolls the host node ONLY — the user reversed "share also connects the client" because the client node is a second device with a second browser login ("two browsers is nonsense"); joining as a client is the drawer's Add host → Connect to tailnet alone. A user-requested login opens the browser via `himark::host::OpenUrl` (seated from host callbacks in himark-ffi). **Host identity is issued once** (user rule, Nov 12): the agent host mints a random id into its data dir `host-id` and answers it as `_meta.hostId`; the catalog retires a row whose identity another row holds (`Hosts::retire_duplicate`, local stays), and hitailnet marks the saved row `retired`. Never key on hostname — this Mac's hostname drifts with the network ("andreys-macbook-pro" vs "andreys-mbp-fritz-box"). URLs already seated dedupe via `HostUrls`.
- **Composer folder combo** shows only while the session is a placeholder (`Catalog::folder_picks` → `FolderPicks { fresh, recent }`); options are the host's recent folders (`folders::host_recent_folders`); a pick SETS one folder (Set then Removed for the rest). Later folders are added via `session.add-folder`.
- **Switching to an entered session is one store change** (user rule, Nov 12): the window keeps a workbench per session; `open_session_with` switches immediately when `Agents::channel` has the session, no host round trip (the subscribe road is for sessions not yet entered). One poll chain per session (`HostFeeds.polls` guard).
- **Pane title is derived at display** from the session summary (`Catalog::session_title`); the chat's own title is its birth title ("New Session") and never retitles — never store/show it as the pane name.

**Why:** the user's answers when asked (older fold, naming, share semantics, composer) — see the agents.md drawer section.
**How to apply:** keep these rules when touching the drawer, the tailnet flows, or the composer strip; don't reintroduce recency groups or a per-row "+ New Session…" affordance. Related: [[typographic-redesign-oct-2026]], [[agent-host-one-live-turn]].
