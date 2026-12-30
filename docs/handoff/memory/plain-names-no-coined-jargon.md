---
name: plain-names-no-coined-jargon
description: "Nov 8 2026 user correction — stop coining metaphorical jargon (mint/road/door/seat/lane/land); one name per concept, standard CS vocabulary"
metadata:
  node_type: memory
  type: feedback
  originSessionId: 82358239-1907-4e81-8fd8-a6b608afffff
  modified: 2026-11-07T23:15:24.992Z
---

Nov 8 2026, the user (angry, and right): "what the fuck is minted row.
I'm seriously sick of your naming... you call the same thing multiple
names and vice versa." I had built a metaphor dialect — mint, road,
door, seat, lane, land, fold, face — and used it inconsistently: one
concept appearing as handle/row/id/stage within a paragraph; "mint"
meaning insert in one place, allocate in another.

**Why:** coined jargon is noise pretending to be style. It forces the
reader to maintain a translation table, and an inconsistent one cannot
even be translated. Clarity comes from one name per concept and
standard vocabulary.

**How to apply:** in code comments, doc comments, commit messages,
test names, and answers — use standard CS words: insert, remove,
entry, key, map, callback, subscription, register, install, initialize.
Reuse the actual type/function names in prose (say `stage_layout`
returns a `StageId`, not "the stage road mints a row"). Before writing,
check: does this concept already have a name in the code? Use exactly
that one. Never introduce a synonym for an existing name. Existing
code already written in the old dialect: do not rewrite it unasked,
but do not extend the dialect either. Related: [[newtyped-ids-not-raw-strings]],
[[fix-exactly-the-fault-not-the-architecture]].

Dec 13 2026, same correction again on the scripting work: "naming in
code is just terrible. your jargonisms simply lack taste. can we name
things by what they do, and NOT by vibes?" I had named identifiers
`spell`, `seat_peeks`, `Held`, `door`, `Parked`, `Landing`, `Said`,
`stop_lane`, `stamp`, `kept`. Renamed to `to_js`, `install_accessors`,
`ValueTable`, `callNative`, `PendingOperations`, `RunResult`,
`ScriptLogged`, `cancel_running`, `next_revision`, `truncate`. The
rule covers identifiers and test names, not only prose: a name says
what the thing does (verb + object for functions, role noun for
types, `MAX_*` for limits).

Dec 23 2026, third time, on the documents work: "Opened, Prepared,
Hold, and other jargon work very poorly as global names in module,
it's impossible to understand what they are". A module-level type
name must say what the thing is without its surrounding code: a bare
participle or a one-word metaphor does not. Renamed `Opened` →
`SubscribedDocument`, `Prepared` → `PendingChannel`, `Hold` →
`PendingChannelGuard`, `Route` → `StoreState`, `Base` →
`BaseRevision`, `OpenedText` → `OpenedDocumentText`, `DocumentHold` →
`ChannelGuard`. Same day the user objected to added atomics: a flag
that repeats a derivable fact, and test knobs set on a built object,
were removed (route by the extension list; values in `HostConfig`).
See [[derive-dont-store-ui-facts]].
