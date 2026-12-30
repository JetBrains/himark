---
name: commands-read-focus-bindings
description: Oct 20 2026 command model — HimarkCommand performs over FocusData Bindings; UI binds window/session/origin; shell extraction (step 3) pending
metadata:
  node_type: memory
  type: project
  originSessionId: 0ee0cc55-1cd2-4d81-8bd0-15d6fd5ef9ee
  modified: 2026-10-20T21:40:38.585Z
---

The command model after commit 01c0e83c (Oct 20 2026):

- `imba::focus::Bindings` rides `FocusData`: typed facts bound by views on the focused path (inner shadows outer). Wrappers that rebuild child walks (list rows, inlays, unified diff, entity view, workbench window layers) must FORWARD `data.bindings` — a new wrapper that drops them silently breaks commands under it.
- The registry trait is `HimarkCommand` (was WindowedCommand): `perform(store, ui, bound: &Bindings, fx)`. No windowed/windowless split. Chrome commands use the `bound_window` prelude (drop loudly without a window); session commands use `bound_session` / `bound::<SessionId>()` and work from every shell.
- Binding sites: `window_focus_data` binds WindowId + SessionId + SessionState; `focus::bind_mounted` binds ViewBridgeId + SessionId + SessionState; `shell::window_bindings` and the `ShellCommand::Windowed` dispatch arm resolve the same facts for window-origin mints; the mounted palette binds at mint. New session view kinds must land in `mounts::remember_session` or the dispatch fork binds no session AND `session_commands` skips the view in the palette walk — the document/diff place mounts were the Oct 20 miss (fixed via `Hosts::owner_key_of_documents`, commit a15ba029); check any new place mount.
- Walk-captured mints ride `ShellCommand::Bound(Bindings, cmd)`; landings that must act later re-ride the captured bag (`shell::bound(bound.clone(), ...)`, see NewChat).
- Plugins register via `himark::plugin::Plugin` (languages/enrichers hooks + install with PluginContext); frontend-host is FFI + host wiring + plugin list (commits 1889f146, 60228943). Every feature registers from its module's plugin (hiterminal, hichanges, hihistory, hisearch, hifiles, save, watch, hipeek, hicode, hiscript, higent Sessions/Agents, hicomments, hiahp, diff_pane, markdown, palette, peeker, demo). `effects::Poster` is the thread-safe command door (filled at attach_host) — background event sources (pty) post through it, never through host inboxes. Feature commands register at boot, no longer capability-gated (behavior-neutral while shells install all capabilities at boot).

**Shell extraction progress (through commit 626773b2 Oct 20 2026):** placement rides the seated `Shell` trait (ShellSeat decorator chain: CallbackShell → ChromeFrontend → MountFrontend → WorkbenchFrontend). The `workbench-shell` crate holds the chrome (dock toggles + toolbars, modal helpers, terminal pane; `workbench_shell::plugins()`); chrome-only places (FeedPlace) are claimed by its ChromeFrontend decorator — the pattern for new chrome places. The C surface lives in `himark::ffi` (bridges/host/engine; boot = `HimarkEngine::with_plugins(fonts, plugins, connector, callbacks)`); frontend-host is ~264 lines of registration + production dialing; PluginContext carries clients + resource_uris so plugins register their own wire routes (lsproute lives in hicode). cbindgen: parse_deps + extra_bindings=["himark"]. Remaining: hicode's stay-in-diff policy still in the command; shell-flavored boot (chrome plugins still install on mounted shells); the final knot — WindowId/window dispatch inside Himark (app.rs window roads, shell.rs window arms, workspace.rs) still couples himark to workbench.

Related: [[fix-exactly-the-fault-not-the-architecture]], [[one-clock-fans-out-frame-verdicts]], [[derive-dont-store-ui-facts]]
