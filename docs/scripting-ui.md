# Script-built UI

Design, 2026-12-14. Builds on docs/scripting-api.md. What is built so far is
listed at the end.

## Goals

- A script builds UI out of Rust views and nothing else. A view is the only
  thing a script can name: no layouts, thunks, widgets, canvas or events.
- A script can use any exposed Rust view, and can give a Rust view children
  that the script built.
- JavaScript never runs on the UI thread. Layout, resize, hit-testing, paint
  and every Rust view's `perform` happen without it.

## Model

Views are persistent values: cheap to clone, `Send + Sync`. A script works on
view values on the worker and sends them to the UI thread.

```mermaid
flowchart LR
  subgraph W["worker"]
    js["script (QuickJS)"]
    table["ValueTable: view values"]
  end
  subgraph UI["UI thread"]
    place["place: holds the shown view"]
    store["Store"]
  end
  js -- "build / transform (native calls)" --> table
  table -- "show(view): command, swap" --> place
  place -- "callback: command → effect" --> js
  js -- "operations (existing API)" --> store
```

1. **A view is a handle in JS.** The value lives in the run's `ValueTable`,
   like a snapshot. Native functions build a view or return a changed copy.
2. **A view can have child views.** `Column`, `Row`, `Text`, padding and
   alignment are exposed as views like any other; a script passes child
   views to them when it builds them.
3. **Showing is a swap.** `show(view)` posts a command to the UI thread, which
   puts the view at the script's place. From then on the UI thread displays
   it and performs its commands with no script involved.
4. **A callback is a handler id inside a view.** An event produces a command
   on the UI thread; `perform` launches an effect; the worker calls the JS
   function with the event and the view as it is shown now. The function
   returns the view to show next, or nothing.
5. **A callback has no side effects.** It may read, and it computes a view.
   Everything else goes in `effect(() => { … })`: store writes through the
   existing operations (`applyEdits`, `chat.send`, …) and changes to the
   script's own JS state. An effect runs only after the callback's result was
   accepted.

## Concurrency

The UI thread may change the shown view (typing, scroll, drag) while a
callback works on an older copy. A stale result is never applied.

- The place keeps a revision of the shown view. It grows whenever the view
  changes on the UI thread.
- A callback is called with the view and its revision; its result carries the
  revision back.
- If the revision still matches, the UI thread swaps the view in and the
  callback's effects run, in order.
- If it does not, the result and its effects are dropped and the callback is
  called again with the current view. This is safe because the callback
  changed nothing.

So a view may hold state in its own fields, including an editor that holds
its document: what the user did always precedes what the script sees.

A callback's result arrives one or more frames after the event. Anything that
must respond within the frame (pressed, hover, typing, scrolling, animation)
is state of a Rust view.

## What Rust provides

- **Construction on the worker.** A view is built in the run's effect
  handler, with the handler's own `UiCtx` and a store snapshot.
- **A registry of exposed views**, filled by plugins: a name, a constructor
  from arguments, the functions that return a changed copy, and which of the
  view's commands are callbacks with what payload. A view that knows nothing
  about scripts is exposed through an adapter, not changed.
- **Views for the stock layouts** (`Column`, `Row`, `Text`, `Pad`, `Align`,
  `SizedBox`): each is a view whose `display` returns that layout over its
  children's `display`. They are registered like the rest.
- **Places**: where a run's view is shown. First: the record inlay
  under the script, which is a fence or a whole `.himark.js` document.
  Panes and docks later.
- **Lifetime**: the place owns the run. A run that showed a view stays alive
  for its callbacks after its default export returns; the 2 s compute limit
  between awaits still applies. When the place goes away the run is cancelled
  and `View::destroy` runs for the shown view.
- **One view, one place.** Showing a view that is already shown elsewhere is
  refused.

## Built so far

```js
export default async (himark) => {
  const { ui } = himark;
  const add = (event, shown) => {
    const count = Number(shown.get("children")[0].get("text").slice(6));
    effect(() => himark.log(`now ${count + 1}`));
    return counter(count + 1);
  };
  const counter = (count) => ui.column([ui.text(`count ${count}`), ui.button("add one", add)]);
  await ui.show(counter(0));
};
```

| Part | Where |
| --- | --- |
| `ScriptView` (a `View` plus `get` / `with`), `ViewKinds` (the registry), `ScriptPlaces` (shown view and revision per run) | `hiscript/src/ui.rs` |
| Stock views: `text`, `column`, `row`, `pad`, `button`, `editor` | `hiscript/src/ui.rs` |
| `himark.ui`, `View`, `effect`, the callback loop that retries on a stale revision | `hiscript/src/prelude.js` |
| `__ui` (synchronous view functions), events delivered to a finished run | `hiscript/src/run.rs` |
| `ui.show`, `ui.commit` on the UI thread | `hiscript/src/plugin.rs` |
| The place: the record inlay under the fence, or under a `.himark.js` document | `hiscript/src/fence.rs` |
| Types | `hiscript/himark.d.ts` |

A plugin adds a view with `ScriptPlugin.kinds.register(name, constructor)`.
The constructor runs on the worker with `editor::env::BackgroundLayout`'s
store and `UiCtx`.

Not built:

- Places other than the record inlay: panes and docks.
- Cancelling the run when its fence or its document goes away. A run ends on Stop or a rerun.
- The refusal of one view in two places: with one place per run it cannot
  happen yet.
- `Align`, `SizedBox`; an editor over an open document (the `editor` view owns
  its document); an event for an edit.
- Releasing a callback the shown view no longer refers to.
