---
name: headless-tests-tick-the-clock
description: Headless frontend-host tests must tick engine.animation_tick per draw — drawers/slides park off-screen otherwise and paint-side Boots never run; also the worktree/git-sync-deps config hazard.
metadata:
  node_type: memory
  type: project
  originSessionId: 0e443ca1-3e9c-4e81-8bd8-58b6278f5efe
  modified: 2026-10-25T22:53:04.783Z
---

Oct 25 2026, fixing the long-red frontend-host flow tests (red since
d187fffc "One sessions browser, and it is the engine's"): the shells
tick `himark_animation_tick` once per display frame, but the headless
test harness's `engine.draw` does not. Anything that slides in
(workbench `Drawer` places content at `offset.value()`) stays parked
off-screen, Paint clips it out, and paint-side asks (the drawer's
`AgentsCommand::Boot` row rebuild) never fire — the symptom is a
panel that exists with zero rows. The idiom: every pump loop pairs
`clock.set(clock.get() + 8.33); engine.animation_tick(clock.get())`
with the draw (see the chat-flow tests). Also: a fresh drawer has NO
cursor, so `pick_drawer_row` presses Home first; a CONNECTED host has
no depth-0 row — its name rides the repo column of "+ New Session…".

**Hazard learned the hard way:** a `git worktree` shares the main
`.git`; if skia's `git-sync-deps` runs where an external's own `.git`
is missing, its `git remote set-url origin` walks up and REWRITES THE
MAIN REPO's origin (it became chromium zlib). After worktree builds,
check `git remote -v`; the right origin is
git@github.com:JetBrains/himark.git. Related: [[fix-exactly-the-fault-not-the-architecture]].
