// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The reference reducer is the oracle: any run of actions gives the
//! same state through `ahp::reducers::apply_action_to_changeset` and
//! through ours, and the same verdict on whether each one applied.

use ahp::reducers::{apply_action_to_changeset, ReduceOutcome};
use ahp_types::actions::StateAction;
use proptest::prelude::*;
use serde_json::{json, Value};

use super::ChangesetState;
use crate::WireState;

fn action(value: Value) -> StateAction {
    serde_json::from_value(value).expect("an action")
}

fn file(id: u8, text: u8, reviewed: Option<bool>) -> Value {
    let mut file = json!({"id": format!("f{id}"), "edit": {"after": format!("text {text}")}});
    if let Some(reviewed) = reviewed {
        file["reviewed"] = json!(reviewed);
    }
    file
}

fn operation(id: u8) -> Value {
    json!({"id": format!("op{id}"), "label": "Run", "scopes": [], "status": "idle"})
}

fn status() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just("computing"), Just("ready"), Just("error")]
}

fn operation_status() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just("idle"), Just("running"), Just("error")]
}

/// Ids from a small space, so that actions meet the files and
/// operations they name, and lists name an id twice now and then.
fn a_file() -> impl Strategy<Value = Value> {
    (0u8..5, 0u8..4, proptest::option::of(any::<bool>()))
        .prop_map(|(id, text, reviewed)| file(id, text, reviewed))
}

fn an_action() -> impl Strategy<Value = Value> {
    prop_oneof![
        (status(), any::<bool>()).prop_map(|(status, with_error)| {
            let mut action = json!({"type": "changeset/statusChanged", "status": status});
            if with_error {
                action["error"] = json!({"errorType": "x", "message": "broke"});
            }
            action
        }),
        a_file().prop_map(|file| json!({"type": "changeset/fileSet", "file": file})),
        (0u8..5).prop_map(|id| json!({"type": "changeset/fileRemoved", "fileId": format!("f{id}")})),
        (proptest::collection::vec(0u8..5, 0..4), any::<bool>()).prop_map(|(ids, reviewed)| {
            let files: Vec<String> = ids.iter().map(|id| format!("f{id}")).collect();
            json!({"type": "changeset/filesReviewChanged", "files": files, "reviewed": reviewed})
        }),
        (
            proptest::collection::vec(a_file(), 0..5),
            proptest::option::of(proptest::collection::vec(0u8..3, 0..3))
        )
            .prop_map(|(files, operations)| {
                let mut action = json!({"type": "changeset/contentChanged", "files": files});
                if let Some(operations) = operations {
                    action["operations"] =
                        json!(operations.into_iter().map(operation).collect::<Vec<_>>());
                }
                action
            }),
        proptest::option::of(proptest::collection::vec(0u8..3, 0..3)).prop_map(|operations| {
            let mut action = json!({"type": "changeset/operationsChanged"});
            if let Some(operations) = operations {
                action["operations"] =
                    json!(operations.into_iter().map(operation).collect::<Vec<_>>());
            }
            action
        }),
        (0u8..3, operation_status(), any::<bool>()).prop_map(|(id, status, with_error)| {
            let mut action = json!({
                "type": "changeset/operationStatusChanged",
                "operationId": format!("op{id}"),
                "status": status,
            });
            if with_error {
                action["error"] = json!({"errorType": "x", "message": "broke"});
            }
            action
        }),
        Just(json!({"type": "changeset/cleared"})),
        // Another channel's action: out of scope here.
        Just(json!({"type": "session/titleChanged", "title": "x"})),
    ]
}

proptest! {
    #[test]
    fn any_run_of_actions_matches_the_reference(
        start in proptest::collection::vec(a_file(), 0..4),
        run in proptest::collection::vec(an_action(), 0..40),
    ) {
        let mut reference: ahp_types::state::ChangesetState = serde_json::from_value(
            json!({"status": "ready", "files": start}),
        ).expect("a state");
        let mut ours = ChangesetState::of_wire(reference.clone());
        prop_assert_eq!(&ours.to_wire(), &reference);

        for value in run {
            let action = action(value.clone());
            let before = ours.clone();
            let applied = ours.apply(&action);
            let outcome = apply_action_to_changeset(&mut reference, &action);
            prop_assert_eq!(
                applied,
                outcome == ReduceOutcome::Applied,
                "the verdict on {}", value
            );
            prop_assert_eq!(&ours.to_wire(), &reference, "after {}", value);
            // The value before the action is untouched by it.
            if !applied {
                prop_assert_eq!(before.to_wire(), ours.to_wire());
            }
        }
    }
}

#[test]
fn a_copy_is_not_moved_by_a_later_action() {
    let mut state = ChangesetState::of_wire(
        serde_json::from_value(json!({"status": "ready", "files": [file(1, 0, None)]}))
            .expect("a state"),
    );
    let kept = state.clone();
    assert!(state.apply(&action(json!({"type": "changeset/fileSet", "file": file(2, 0, None)}))));
    assert_eq!(kept.files().count(), 1);
    assert_eq!(state.files().count(), 2);
    assert!(state.file("f2").is_some());
}
