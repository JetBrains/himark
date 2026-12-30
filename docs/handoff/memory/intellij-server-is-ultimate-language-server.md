---
name: intellij-server-is-ultimate-language-server
description: "intellij-server" = ~/Projects/ultimate/language-server; its workspace forking is LSP-1880/CLI-195 (user-authored), the model for fsp's copyOf
metadata:
  type: project
---

When the user says "intellij-server" they mean `~/Projects/ultimate/language-server` (the LS behind the Kotlin LSP / idecli products). Working-tree greps can miss features there — search `git log --all` too: the workspace-fork feature lives in commits tagged **LSP-1880** (git-worktree support, partly authored by the user) and **CLI-195** (idecli worktree fork), on master but not necessarily in the checked-out branch.

**Why:** Oct 2026 the user asked to add "forking like intellij-server" to fsp (`~/Projects/file-search-protocol`, the FSP search server; himark's client half is `backend/agent-host/src/fsp.rs`). The precedent: `InitializeOptions.fromWorkspace` → `lsWorkspace.kt` fork via RocksDB `Checkpoint` (`Db.checkpointTo`), version-gated (`forkSourceDatabase` checks `v<version>/CURRENT`), source opened only-to-copy (no create, no cleanup). Implemented in fsp as `SearchFolder.copyOf` + `ShardPool::seed_from_copy` (design.md §9.1).

**How to apply:** For LS-inspired fsp/himark work, read the LS source first (`language-server/api.impl.analyzer/.../rocks/`, `main/.../workspace/lsWorkspace.kt`); fsp's design.md names its LS sources per section. fsp stores no absolute paths (all rel to the folder root), so copied shards re-anchor for free — no path-mapping layer like the analyzer's urlRelativizer is needed.
