---
name: style-weight-carries-hierarchy
description: Overlapping styled markup resolves by StyleWeight carried on the interval; never hardcode style-name lists to encode hierarchy
metadata:
  node_type: memory
  type: feedback
  originSessionId: 03a146c2-47f6-4e81-81e0-2ef69c6bafff
  modified: 2026-10-28T13:30:33.732Z
---

Oct 28 2026: my first fix for Bricolage code blocks in chat hardcoded an `is_register()` style-name list — the user rejected it: the flat interval set lost the hierarchy the producers knew (AST nesting, UI semantics), and the fix is to carry it as data, not to special-case names. Replaced with `StyleWeight(i32)` on `Decoration::Styled` and `TextDecorationInterval` (editor/src/markup.rs): overlapping styled intervals merge lightest-first, heaviest wins each attribute; ties keep document order with block layers before inline. The space is BANDED: `UNDERLAY` (-(1<<20)) = a surface's covering face (chat cell/composer, inputs, SourceCode) < document AST depths over `DEFAULT` (himarkdown emits its block stack outer→inner as depths, inline one deeper) < `OVERLAY` (1<<20) = UI state (match tints, diff inks, diagnostics, brace/occurrence, hover link). Every push API takes an explicit weight. Nested syntax layers shift `StyleWeight::LAYER` (1<<8) per descent at query time — `RecursiveQuery` yields `QueryHit`s carrying the shift, the weight mirror of range rebasing — so an embedded language outweighs its hosting code_block. `BlockStyle` stores (id, weight) pairs; `shape_inputs` re-weaves block layers among inline ones per run, block layers contributing only the inherited attributes (families/size/color/weight/width/line-height — the booleans are span-local).

**Why:** hierarchy existed in the AST and the UI but not in the data structure; a name list re-derives it ad hoc in the wrong layer and rots as styles are added.

**How to apply:** when ordering/priority among flat markers is needed, put a weight (or rank) field on the marker set by the producer who knows the hierarchy; never a `matches!(id, …)` list in the resolver. For a flat span set from one tree (hisitter captures), don't walk `Node::parent` (O(depth) re-descent each call) — `editor::markup::weigh_by_containment` assigns containment depth with one stable sort + stack sweep; tree nodes never partially overlap, so containment ≡ ancestry. Regression tests: `a_code_block_outweighs_the_underlay_its_surface_wears`, `a_nested_layer_outweighs_the_block_that_hosts_it`, `containment_weighs_a_flat_span_set_as_its_nesting` in editor/src/tests.rs. See [[fix-exactly-the-fault-not-the-architecture]], [[derive-dont-store-ui-facts]].
