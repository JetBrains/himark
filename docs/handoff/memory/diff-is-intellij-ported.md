---
name: diff-is-intellij-ported
description: "Oct 24 2026 — the text diff (frontend/myersdiff) is IntelliJ's ByLineRt/ByWordRt/ChunkOptimizer ported over similar's Myers; words match whole, never chars; the full IJ checkout is ~/Projects/ultimate/community"
metadata:
  node_type: memory
  type: project
  originSessionId: 924b49a5-3f72-44b6-9780-676defe6121f
  modified: 2026-10-24T17:59:31.038Z
---

On Oct 24 2026 the user found the diff "crazy — changes up to the letters in words": `myersdiff::refine` ran `similar`'s char-level Myers inside each replaced block with a 3-char retain-noise rule. It was replaced by a port of IntelliJ's comparison algorithms (platform/util/diff/src/com/intellij/diff/comparison — `ByLineRt`, `ByWordRt`, `ChunkOptimizer`, `TrimUtil`'s DefaultCorrector; Apache 2.0): `ranges.rs` (two-step LCS over important elements + gap fill, the boundary-sliding optimizer), `lines.rs` (lines with >3 non-space chars match first, hunk edges slide to empty lines), `words.rs` (word chunks + newlines, words first then newlines, whitespace-free "sentence" boundaries, punctuation matched between matched words, equal edge whitespace given back). `tests.rs` holds IntelliJ's `WordComparisonUtilTest` DEFAULT-policy cases in its notation (`_` = newline, `-` marks); `lines_inner` blocks go through `diff_str`, `words` blocks through `refine` alone. Two IJ expectations are Myers tie-breaks we don't match ("A B_C D" — ours matches all four words, kept as ours).

**Why:** letters never match across words in IJ; the operation stays exact (only which bytes are retained changed), so compose/rebase/structdiff are untouched.

**How to apply:** the FULL IntelliJ community checkout is `~/Projects/ultimate/community` (the one under `~/Projects/intellij-quarkus/intellij-community` is a 276K stub — never use it). Whitespace policies (TRIM/IGNORE) are deliberately not ported — presentation-stage only per docs/editor/diff.md. See [[typographic-redesign-oct-2026]].
