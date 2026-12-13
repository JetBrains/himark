// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The pure part of the plugin. A run end to end — the launch, the
//! worker, the posted calls, the record — is pinned where the app
//! harness lives: himark-tests/tests/shell/scripts.rs.

use super::*;

fn located(path: &[&str]) -> ResourceLocation {
    ResourceLocation::new(
        editor::location::ResourceType::document(),
        editor::location::Authority::new("test"),
        path.iter().map(|s| s.to_string()).collect::<Vec<String>>(),
    )
}

#[test]
fn paths_resolve_against_the_scripts_directory() {
    let base = located(&["repo", "notes", "walk.js"]);
    assert_eq!(
        resolve(&base, "plan.md").expect("sibling").path(),
        ["repo", "notes", "plan.md"]
    );
    assert_eq!(
        resolve(&base, "./sub/x.md").expect("descend").path(),
        ["repo", "notes", "sub", "x.md"]
    );
    assert_eq!(
        resolve(&base, "../top.md").expect("climb").path(),
        ["repo", "top.md"]
    );
    assert_eq!(resolve(&base, "../../../escape.md"), None);
    assert_eq!(
        resolve(&base, "plan.md").expect("sibling").authority(),
        base.authority(),
        "a path stays on the script's host"
    );
}
