# Example scripts

Scripts for the `himark` object (docs/scripting-api.md, typed in
`../himark.d.ts`). A `.himark.js` document is a script: open one and
press Run in its header, or run `script.run`. The run record shows
under the document. The same source runs as a fence: paste it into a
chat answer or a markdown document as ` ```js himark:<name> ` and
press Run.

Each script acts on the window it is run in: `himark.here()` is that
window's session. Documents a script writes land next to the script.

| Script | What it does | Talks to an agent |
| --- | --- | --- |
| `cluster-status.himark.js` | Lists every host and its sessions in a report, and counts the sessions waiting for you. | no |
| `review-desk.himark.js` | Opens the changes and comments docks and the most-changed files. | no |
| `transcript.himark.js` | Writes the window's chat, whole history, as a markdown document. | no |
| `watch-asks.himark.js` | Follows the running turn, logs each permission ask, and denies the ones matching a rule. | no |
| `walkthrough.himark.js` | Has the agent narrate the uncommitted changes in a chat of its own and opens the result. | yes |
| `second-opinion.himark.js` | Has a fresh chat critique the last answer and sends the critique back to the first chat. | yes |
| `ask-everywhere.himark.js` | Asks every connected host one question in parallel, each in a new session, and collects the answers. | yes |

## Scripts that build UI

These show a view under themselves (docs/scripting-ui.md) and stay
running for its callbacks until stopped.

| Script | What it shows | What it demonstrates |
| --- | --- | --- |
| `counter.himark.js` | A count and a button. | A callback that computes the next view from the one shown; a log line in an `effect`. |
| `sessions-board.himark.js` | Every host and its sessions, and a Refresh button. | A callback that returns nothing; an `effect` that reads and shows a new view. |
| `quick-ask.himark.js` | An editor and a Send button that sends its text to the window's chat. | Reading a view's state (`shown.get`) in a callback; a store write in an `effect`. |
| `review-panel.himark.js` | Buttons that open the changes, comments and files docks. | One callback for several buttons, told apart by the event's `label`. |

## Tests

`the_example_scripts_run` in `himark-tests/tests/shell/scripts.rs`
runs each of them against a scripted host.
`a_script_shows_a_view_whose_button_calls_it_back` in
`himark-tests/tests/shell/script_fence.rs` runs the counter as a
fence in a chat and presses its button.
