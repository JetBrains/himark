- Claude
  - [x] when downgrades to opus, it's not visible in chat and the model is not controllable afterwards.
    The host reads the `model_refusal_fallback` event of the CLI. The chat shows a notice, the session
    model becomes the fallback model, and the MODEL combo follows it. Tests:
    `a_model_fallback_shows_in_the_chat_and_becomes_the_session_model`,
    `the_model_combo_follows_a_model_change_from_the_host`.

- [x] when mouse leaves the window, popup in git history stays.
  The gpui shell now sends `Event::window_left` on a mouse exit. Not verified in the app yet.
- [x] commit messages rendered in canvas should display meta information: commit hash, date-time, author, stuff.
  The commit block has a row with the short hash, the local date-time, the email and the refs.
- [x] sometimes when HEAD changes, history stuck on the old commit.
  An older `git log` could publish after a newer one. A history channel now runs one computation
  at a time. Test: `a_slow_history_computation_does_not_overwrite_a_newer_one`.
- [x] switch to jetbrains filewatcher. Done before, in a3d2b115 (`backend/agent-host/src/watch.rs`).
- [ ] deletion markers on gutter rendered as collapsed even when they are expanded. they should cover the whole height of deletion inlay. particularly annoying in fully expanded inline diffs.
- [ ] git status or history refresh has no user visible indication
- [ ] shift-cmd-f should take selection as search term
- [ ] file search does not search in a second directory
- [ ] command to reveal in "finder"
  - [ ] from file tree
  - [ ] from editor
- [ ]  collapse one-child dirs in file tree. there should still be a way to call a popup menu for collapsed dirs
- [ ] file rename in file tree. replaces file with an input with the name in it. should also work with collapsed dirs.
- [x] after I invoked completion, document has diverged both with LSP server and DISK! saving the document has no effect. document lies about file content. CRITICAL.
  A completion pick wrote the text and skipped the change sinks, so docsync and the LSP kept the old text.
  The editor view now tells the sinks after each completion command. Not verified in the app yet.
  Test: `lsp_completion_serves_code_panes`.
- [ ] session has one folder, Changes tab shows two repos. sometimes fiolder is pre-selected in chat composer, no folders in file-tree. make all three consistent by construction! we have set of roots in session!