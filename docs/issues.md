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
- [x] deletion markers on gutter rendered as collapsed even when they are expanded. they should cover the whole height of deletion inlay. particularly annoying in fully expanded inline diffs.
  A pure deletion with a standing before-card now paints a bar over the height of the card. A row without a
  card keeps the triangle. A modified row is unchanged: its bar already covers the card.
  Test: `the_deletion_mark_covers_the_expanded_card`.
- [x] git status or history refresh has no user visible indication
  The host now says `computing` when it starts a recompute, and keeps the files and the commits. The root row
  of the folder shows "refreshing…" in the Changes dock and in the History dock until the result lands.
  A fast refresh shows the mark for a moment only. The diff canvas shows no mark.
  Tests: `a_refresh_announces_itself_and_keeps_the_content`,
  `a_refresh_over_a_standing_list_marks_the_root_row`, `a_refresh_over_standing_commits_marks_the_graph_row`.
- [x] shift-cmd-f should take selection as search term
  The command reads the selection of the focused editor: one line, at most 200 bytes. With the keyboard
  in the dock, the typed query stays. Test: `the_search_focus_command_takes_the_selection_as_the_query`.
- [x] file search does not search in a second directory
  The path search (quick open, `@` completion) asked each folder in turn, and the first folder took the cap
  of 128 hits. The client now sends one ask for all the folders, and the fallback engine shares the limit
  between them. Test: `a_full_first_folder_leaves_room_for_the_second_folder`.
  The content search of the Search dock already sent all the folders in one ask. Not changed.
- [x] command to reveal in "finder"
  - [x] from file tree. The row menu has "Reveal in Finder" for a file of this machine.
  - [x] from editor. The command `file.reveal` of the palette.
  The desktop (gpui) shell seats the door. The Swift shells have no door yet, so they do not offer the
  command. The gpui call is not verified in the app yet.
- [x]  collapse one-child dirs in file tree. there should still be a way to call a popup menu for collapsed dirs
  A directory whose one entry is a directory shares its row: "src/main/java". A right-click on a name opens
  the menu of that directory. A right-click elsewhere on the row is for the last directory. A session folder
  keeps its own row, and the folder picker keeps plain rows. The tree learns a chain when the row opens, so a
  closed row shows one name until then.
  Test: `the_tree_shows_one_child_directories_in_one_row`.
- [x] file rename in file tree. replaces file with an input with the name in it. should also work with collapsed dirs.
  "Rename" of the row menu existed, but the input painted over the old name. The input now stands in the place
  of the name. In a compact row it replaces the one name that the menu was for. No key starts a rename yet.
  Test: `a_rename_of_a_member_moves_that_directory_and_the_chain_follows`.
- [x] after I invoked completion, document has diverged both with LSP server and DISK! saving the document has no effect. document lies about file content. CRITICAL.
  A completion pick wrote the text and skipped the change sinks, so docsync and the LSP kept the old text.
  The editor view now tells the sinks after each completion command. Not verified in the app yet.
  Test: `lsp_completion_serves_code_panes`.
- [x] session has one folder, Changes tab shows two repos. sometimes fiolder is pre-selected in chat composer, no folders in file-tree. make all three consistent by construction! we have set of roots in session!
  The change sets kept an own list of folders that only grew. They now hold exactly the folders of the session,
  on each folder change (`sync_folders`). The file tree already read the session. The folder combo of the
  composer showed a recent folder as its face for a session without a folder. It now shows "No folder".
  Comments, diagnostics and the search lists still keep a folder that left the session. Not changed.
  Tests: `the_changes_hold_exactly_the_folders_of_the_session`, `a_session_without_a_folder_shows_no_folder`.
- [x] use RMQ (sumtree) (as we did in editor to know the fragment width), to implement a horizontal scroll for lists/trees. to make this work, list must answer it's width when unconstrained by it. we compute the width from the sumtree in log n. store width in sumtree, measure items intrinsic width and store there. 
  A list keeps the intrinsic width of each row in a sumtree beside its rope. The summary is the widest row,
  and a list without a width limit answers it. `ScrollView::panning` moves the content sideways.
  The trees of the dock pan: Files, Changes, History and the result tree of Search. A wide row moves the
  counts at the right edge of the other rows off the screen, until the pan shows them. A result row of
  Search shows the context of the host and widens the tree. It shows at most 512 bytes. Comments has no scroll: no pan.
  Open: the horizontal bar takes no press, a reveal does not pan, the search pill stands at the content edge.
  Tests: `the_list_answers_its_widest_row_when_nothing_limits_the_width`,
  `a_panning_scroll_moves_sideways_by_the_extent_of_the_list`, `the_tree_pans_to_a_name_wider_than_the_dock`.
- [x] on linux chat send should be ctrl-enter, not cmd-enter
  The chat, the commit box and the folder picker asked for the command key. They now ask for the confirm
  modifier of the platform (`Modifiers::confirms`): command on Apple hosts and the web, control elsewhere.
  The hint beside the button follows. Not verified on Linux yet.
- [x] diagnostics in editor just show squiggles now. let's follow Xcode and show the error message in something I would call a "Postline". it is aligned to the right of the code line, occupying whatever space is available. clicking on it shows a popup from it, with a full error text, disappearing on click-away, similar to completion popup. They are twins of inlays, they can never impact the layout rope, another option in Markup probably, they may contain arbitrary Views.  
- [ ] push notifications design. agent questions and turns should ping user whenever they are. I have no idea how to do that yet
- [ ] browser does not reconnect to tailnet after sleep, iOS too. 
  Read so far: the desktop app redials a tailnet host every 15 s after a sleep and gets through (app log).
  iOS kicks the node on each foregrounding (`himark_tailnet_resume`). The web build has no wake signal at all,
  and its node is ephemeral: after a long sleep the tailnet drops it, the node asks for a login, and the page
  opens the login URL with `window.open` outside a user gesture, which a browser blocks.
  Needed: the browser console and the iOS log after a wake.
  One cause found and fixed: a connect asked for a host whose link had dropped (the drawer opening, a tap on
  the row, `RetryHosts` on each return of the phone from the background) marked the host failed when it did not
  get through, and nothing dials a failed host. The host now stays in the redial until the link is back.
  No host is given up on now: the lane keeps the poll of every host that is not connected, and that poll
  dials it at the pace of the wire. The header of the sessions view has "Refresh", which asks every host at once.
  Test: `a_host_whose_link_dies_reads_offline_until_it_is_back`. Not verified on a phone or in a browser.
- [x] git log is yet again stale after commit and does not seem to update
  The host was right: it sent the new commit 90 ms after the commit (app log). Each session kept its own
  history, and two sessions on one folder read one channel over one connection. The wire keeps one queue
  for a channel, so each update reached one session only; the Changes dock had the same fault.
  The change sets and the history now belong to the host: one model and one reader for a channel, whatever
  the number of sessions (docs/ahp/host-and-session.md).
  Test: `two_sessions_on_one_folder_both_follow_a_commit`.
- [x] font in terminal on linux is off
  None of the families of the theme is a system font on Linux, and the generic name "monospace" was not
  understood, so the grid got the proportional default of the platform. A generic name now resolves to the
  system's family for it, and a terminal that finds no family uses the JetBrains Mono of the binary.
  Not verified on Linux yet. Test: `the_grid_is_monospace_when_the_system_has_none_of_the_theme_families`.
- [x] push notifications design. agent questions and turns should ping user whenever they are. I have no idea how to do that yet. 
  Written: `docs/push-notifications.md`. Nothing is built.
- [ ] progress indicators for LSP servers, their status
- [ ] sending code comments is broken
- [x] tab symbol is rendered as box
- [x] iOS uses some kind of a custom built native list to present session list. It must reuse the session widget as is, and work as burger menu (please add one at the left top), and be full-screen, not a popover

- [x] enter in terminal inserts enter in chat composer WTF
  The workbench merged the keys, the commands and the input-method seat of the chat column under the focused
  pane. A terminal has no text seat, so Enter ran the newline of the composer beside it. Now only the side that
  has the keyboard answers. Not verified in the app yet.
  Test: `a_focused_panel_keeps_the_keyboard_from_the_composer_beside_it`.
- [x] timebomb for questions. when agent asks a question, it should be declined after 15 minuts, user isn't there, agent must go on
  Done in 4a5b4d8c: the host declines a question that nobody answered in fifteen minutes.
- [x] agent host connection status indication - in sessions view and small colored dot at the right top corner (iOS too!)
  Done in d9a50236: the link to an agent host shows as a dot.
- [x] iOS uses some kind of a custob built native list to present session list. It must reuse the session widget as is, and work as burger menu (please add one at the left top), and be full-screen, not a popover
  Done in 67671b93: the sessions view is the engine's, full screen behind a burger.
- [ ] file git status in file tree and header + unsaved marker
- [ ] for diff hunks and files there should be a way to revert it
- [ ] session list is not in sync for remote tailnet host, after a long sleep
- iOS
  - [ ] controls are too tiny on iOS, very hard to use
  - [ ] on iOS, transcript is not focusable, which prevents selection and copying
  - [ ] terminal, command palette and search on iOS
  - [ ] iPad layout
