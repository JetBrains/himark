# Example scripts

Scripts for the `himark` object (docs/scripting-api.md, typed in
`../himark.d.ts`). Open one and run `script.run`, or paste its body
into a chat answer as a ` ```js himark:<name> ` fence and press Run.

Each script acts on the window it is run in: `himark.here()` is that
window's session. Documents a script writes land next to the script.

| Script | What it does | Talks to an agent |
| --- | --- | --- |
| `cluster-status.js` | Lists every host and its sessions in a report, and counts the sessions waiting for you. | no |
| `review-desk.js` | Opens the changes and comments docks and the most-changed files. | no |
| `transcript.js` | Writes the window's chat, whole history, as a markdown document. | no |
| `watch-asks.js` | Follows the running turn, logs each permission ask, and denies the ones matching a rule. | no |
| `walkthrough.js` | Has the agent narrate the uncommitted changes in a chat of its own and opens the result. | yes |
| `second-opinion.js` | Has a fresh chat critique the last answer and sends the critique back to the first chat. | yes |
| `ask-everywhere.js` | Asks every connected host one question in parallel, each in a new session, and collects the answers. | yes |

`counter.js` builds UI (docs/scripting-ui.md): a count and a button
under its fence. It shows only when run as a fence;
`a_script_shows_a_view_whose_button_calls_it_back` in
`himark-tests/tests/shell/script_fence.rs` runs it in a chat.

`the_example_scripts_run` in `himark-tests/tests/shell/scripts.rs`
runs each of them against a scripted host.
