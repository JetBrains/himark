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