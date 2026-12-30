---
name: diff-cell-repair-storm
description: "Oct 30 2026 beach-ball root cause and fix — chat diff cells in a never-landable PairRepaired relaunch loop (~2k batches/s) refused on shaped_theme, amplified by ListView::perform deep-cloning the rope leaf per command"
metadata:
  type: project
---

Oct 30 2026 (`~/new-design-chat-scroll.trace` run 3, app pid 80822): main thread 28.4s/30s busy while idle; 2–3.5s hangs. Not scroll-caused — the batch probe (switched on live via lldb `setenv HIMARK_TRACE_BATCH` + `dup2` of fd 2) showed ~2,100 batches/s of "verb (+1 more)", i.e. two chat diff cells looping.

**Loop:** `SplitDiffCommand::PairRepaired` lands → `landable` false every time (zero `apply_repair_anchored` in 30s; `drop_in_place<RepairedLayout>` inside perform = the refused branch) → `settle_after` + `pair_lane` → `repair_pending` still set → `fx.relaunch` → `RepairDiffHandler` (Workshop::measure, repair_region) → lands → refused… Prime suspect for the refusal: `repair_landable`'s shaped_theme check — the deferred-inline diff cell paints a silent leaf band, so its halves never get the paint-born `Retheme`, while `propagate_theme_change` re-themes the Workshop; after a theme switch the names never agree. Unverified alternatives: revision/markup_generation bump per cycle.

**Amplifier (the per-command cost, ~7ms):** `imba/src/list.rs` `ListCommand::Child`/`SetHeight` arms do `cursor.element().clone()` + `delete(1)` + `insert` — the rope leaf (BRANCHING_FACTOR 32) is `Vec<ListElement<Cell>>`, and `Cell`/`CellBody`/`EditorView`/`Document` derive Clone deep (Syntax → ts_tree_copy, Intervals). 43% of main time is memmove in these clones. Plus per batch: `window_focus_data` 21%, `ChangeSets::canvas_ids` 6%, `Chats::put` ChatView clone 4%, Child-arm re-layout incl. `inline_face` cloning both documents per display.

Related: [[chat-scroll-perf-campaign]], [[canvas-landing-cards-off-thread]], [[no-linear-work-on-the-ui-thread]], [[persistent-vectors-only]].

**Fix (Oct 30 2026, uncommitted at time of writing):** `Document::repair_theme_lands` — a landing wears the standing layout's theme OR the current theme (`Themes::of(store)`), passed as `theme: &Theme` to `repair_landable`/`apply_repair(_anchored)`; the old rule compared only against the standing name. (A refusal-count cap on the pair lane was proposed and REJECTED by the user — "why would we need to park on refusal count": fix the refusal's cause, never bound the loop.) `imba::list::ListElement.view` is `Arc<T>`; Child arm deletes the element and empties `self.items` before `Arc::make_mut(..).perform`, so a uniquely held row performs in place (test `a_splice_copies_refcounts_not_rows`: 0/0/1 clones); `ListView::shared_at` for measuring reads (chat.rs row reads, `TurnView::cell_view`). `rows()`/`rows_from()`/`view_at()` still deep-clone by value — hot callers (tool_group.rs `rows_from(..).next()`) are a follow-up. Caveat: `himarkdown`/`demo` plugins could not be compiled here (ghostty-sys needs Zig, absent in this shell); their one-line call-site changes are unverified.
