# Scripting

himark's compiled automation surface — enrichment passes, named
commands, panels — is powerful, typed, and sealed. The AI-workflow
shapes (docs/ahp/artifacts.md: plans, walkthroughs, session summaries,
documentation updates) want the opposite lifecycle: a user — or an
AGENT — writes a small program *in himark itself* and it orchestrates
documents and agent turns for THIS repo's conventions. Nobody
recompiles the editor to teach it "after every session, append the
walkthrough to docs/CHANGES.md".

The engine is a detail; the load-bearing fact is that **a script is
an effect-worker citizen**: every hard problem (sandboxing, async
agent turns, UI-thread discipline, cancellation) is one the effect
system already solved for enrichment (docs/editor/editor-enrichment.md) and
the host boundary (docs/ahp/host.md).

```js himark:walkthrough
export default async (himark) => {
  const here = await himark.here();
  const changes = await here.changes();
  const chat = await here.newChat();
  const turn = await chat.ask(
    `Narrate these changes as a walkthrough:\n${JSON.stringify(changes)}`);
  await himark.docs.write("docs/session.md", text(turn));
  await himark.docs.show("docs/session.md");
};
```

The object a script receives is specified in docs/scripting-api.md
and typed in `frontend/hiscript/himark.d.ts`. This document covers
the engine, the sandbox and how a run works.

## Requirements

1. **Every platform.** Native (macOS/winit) and the emscripten web
   shell. On web, binary size is a measured, fought-over constraint
   (docs/editor/lazy-languages.md) — the engine must be small or
   side-loadable.
2. **Full sandboxing.** A script gets NO ambient authority — no fs,
   no net, no process. Runaway scripts (loops, allocation bombs) must
   not take the app down or freeze the UI.
3. **Authored in himark.** Source lives in the workspace, edited in a
   himark pane. No external toolchain, no compile step — which rules
   out compile-to-WASM plugin schemes however good their sandboxes
   are.
4. **AI-workflow shaped.** Scripts orchestrate: read documents, call
   agent turns (minutes-long, async), transform markdown, write
   documents. And the AUTHORS are often agents — the language must be
   one models write fluently.

## The engine: quickjs-ng (JavaScript)

**QuickJS**, the maintained `quickjs-ng` fork, bound through
`rquickjs`, vendored and compiled with `cc` like hisitter and
mdparser compile their C. `frontend/hiscript` builds it natively AND
under `wasm32-unknown-emscripten` with the app's exact web recipe;
the bare engine builds with `--no-default-features`, so the
small-binary contract is pinned by its own build.

What decides it is requirement 4. Scripts here shuttle JSON — AHP
payloads, tool arguments — and await long agent turns; and they are
routinely WRITTEN by models:

- **JSON is native.** Lua needs a library and carries the
  `{}`-is-both-array-and-object ambiguity, which bites every agent
  round trip. JS just parses the protocol.
- **`async`/`await` is the turn story.** An agent ask suspends the
  script for minutes; await is the notation both humans and models
  write correctly on the first try.
- **LLM fluency.** Models produce working JS an order of magnitude
  more reliably than Rhai/Rune/Koto and meaningfully better than
  Lua. For a system whose scripts are agent-authored, this is a
  feature requirement, not a taste.
- **Types for free.** hijavascript/hitypescript grammars are
  registered, so scripts get highlighting, folding and outline;
  authoring is JS.

Sandbox knobs are built in: `JS_SetMemoryLimit` (per-runtime
allocation cap), `JS_SetMaxStackSize`, `JS_SetInterruptHandler` (the
deadline/cancellation hook). QuickJS proper has no fs/net/process —
those live in the OPTIONAL qjs-libc layer, which we simply do not
link: `std`/`os`/`require`/`process`/`fetch` are all undefined
inside a run, and the native test battery pins it (the memory cap
kills an allocation bomb; the interrupt handler kills `for(;;){}`;
promises drain through the job queue; no ambient authority exists).

### The road not taken

- **Lua 5.4** (~250 KB, mlua): the smallest engine, and coroutines
  map beautifully onto effect parking. Loses on JSON, on agent
  authorship, and its C error handling (longjmp) is the classic
  emscripten friction point. The runner-up.
- **Luau**: the best-designed sandboxed Lua (built for untrusted
  scripts, per-VM interrupts and memory caps). But it is C++ and
  BIGGER than QuickJS — it loses on both axes that would justify
  choosing Lua at all.
- **Rhai** (pure Rust): trivially portable, sandboxed by
  construction — and no coroutines. Orchestrating async turns means
  hand-rolled CPS. Disqualifying for requirement 4.
- **Rune** (pure Rust, native async): technically the elegant
  answer; ecosystem and model fluency near zero.
- **Piccolo** (pure-Rust STACKLESS Lua): suspendable at any
  instruction — an unusually good match for our cancellation lanes.
  Not production-ready.
- **Boa** (pure-Rust JS): would drop a C dep we do not need to drop;
  slower and larger than QuickJS.
- **Starlark**: hermetic by design, and deliberately not a general
  language (no while, bounded recursion). Wrong for workflows.
- **WASM plugins** (Extism/wasmi/wasmtime): the strongest sandbox
  and the wrong lifecycle — a compile step between "edit in himark"
  and "runs" breaks requirement 3, and JIT engines cannot execute
  inside the web shell.

## How a run works

**A script is data until a user runs it.** An agent writes a script
as a fenced block (` ```js himark:<name> `) in an answer or a
document, or as a `.js` file. A client runs it when its user asks:
the Run button in the fence's header, or `script.run` on a focused
`.js` document. No road from a host starts a run.

**A run is an effect on a lane.** `StartScript` starts `RunScriptEffect`
on the effect worker; a script never executes on the UI thread. One
lane per script name (`RunningScripts`): launching a name that is
running supersedes it, and `Stop` ends it. The engine's interrupt
handler polls the lane's flag and the compute deadline, so a stopped
or spinning script dies at the next instruction boundary without its
cooperation.

**The runner is a trampoline over the sync engine**
(`hiscript::run_script`). A fresh VM per run evaluates the prelude
and the module, calls `default(himark)`, and pumps the job queue.
Calls in flight are awaited together between context scopes, so a
script may wait on several things at once. The compute deadline
re-arms whenever an answer lands: the budget bounds compute between
awaits, so a script may wait on an agent for an hour while a spinning
one dies.

**A run is a value; state lives in documents.** The VM is dropped at
the end of the run and nothing survives between runs. A workflow that
needs memory writes it to a document.

**One native call, no ambient authority.** The engine gives the prelude
(`hiscript/src/prelude.js`) one native function to call the client,
`call(name, json, valueId?)`, and synchronous accessor functions
for the values a call returned. All of them are removed from the globals before the
script's module loads. The `himark` object is JavaScript built
on them, and it is all a script can reach.

**Every call is the client's own.** A call crosses to the UI thread
as one command (docs/scripting-api.md, "The API is the client"):

- A read captures the client's state there, which is O(1) because
  the store is persistent, and returns the capture by reference
  (`Reply::Reference`). The script reads it on the worker: a
  record, a list or a text is a JavaScript object over a
  `hisnapshot::Node` or `TextModel`, and reading a member is one
  synchronous accessor call. The engine keeps the Rust value until
  the script's object is garbage-collected (`FinalizationRegistry`).
  A read's command is marked quiet.
- An operation runs the client's command (`hiahp::api::perform`,
  `workbench_shell::api::perform`) and completes when the client
  has accepted it.
- `next()` waits on the worker. A batch lane counts the batches that
  changed something; after each, the waiter captures again and
  returns when the capture's revisions differ from the snapshot its
  handle last returned.

**Effects are immediate.** A send is sent, and a failed run does not
undo it.

**Writes go through `Document::edit`.** A document is read as a model
of its rope (`docs.model`). `applyEdits` turns the model's edits into
one operation on the worker and applies it as an edit on the UI thread:
undo grouping, change sinks and reparse come with it. The edit is
guarded by the revision the model was read at, so typing in between
rejects it. `docs.write` replaces a whole text the same way, diffed
first. An unopened document stores through its host. Relative paths
resolve against the script's own location.

**The run record.** `ScriptRuns` holds one record per script name:
whether it runs, the last lines it logged (arriving while it runs),
the value its default export answered, and its error. The record is
bounded whatever the script does. The fence shows the
record under itself.

A run starts from a user's command on a script they can read, and
that is the consent. The run keeps the window it was asked in:
`himark.here()` and the workbench calls default to it.

## Limits

- **Memory**: per-run allocation cap (64 MB default).
- **Deadline**: a wall-clock budget on compute between awaits (2 s
  default). A waiting script costs nothing.
- **Cancellation**: the interrupt handler polls the lane's flag.

## Layering

Everything above the engine is hiscript's `plugin` half (feature
`plugin`, default-on). hiscript sits above himark like every plugin
and registers its commands, effect handler and fence enricher through
`himark::plugin::Plugin`; himark carries no scripting code. The bare
engine (`--no-default-features`) is what a web shell would side-load.

## What deliberately does not exist

- **No script registry or discovery.** There is no `.himark/scripts`
  scan and no script-exported commands. Automatic hooks fire without
  an invocation, so the consent above does not cover them.
- **No raw AHP.** A script calls the client; it never sees a request,
  an action or a channel.
- **No error markup on the script's source.** A failed run shows in
  its record.
- **No web side-loading.** The engine builds under emscripten and the
  recipe is pinned by `tools/spike-web.sh`, but the web shell does
  not ship it as a fetched side module.
