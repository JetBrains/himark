// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The reference reducer is the oracle: any run of actions gives the
//! same state through `ahp::reducers::apply_action_to_annotations`
//! and through ours, and the same verdict on whether each one applied.

use ahp::reducers::{apply_action_to_annotations, ReduceOutcome};
use ahp_types::actions::StateAction;
use proptest::prelude::*;
use serde_json::{json, Value};

use super::AnnotationsState;
use crate::WireState;

fn action(value: Value) -> StateAction {
    serde_json::from_value(value).expect("an action")
}

fn entry(id: u8, text: u8) -> Value {
    json!({"id": format!("e{id}"), "text": format!("text {text}")})
}

fn range(line: u8) -> Value {
    json!({"start": {"line": line, "character": 0}, "end": {"line": line, "character": 4}})
}

fn origin(turn: u8) -> Value {
    json!({"session": "session:s", "turnId": format!("t{turn}")})
}

fn annotation(
    id: u8,
    resource: u8,
    resolved: bool,
    line: Option<u8>,
    entries: Vec<Value>,
) -> Value {
    let mut annotation = json!({
        "id": format!("a{id}"),
        "origin": origin(0),
        "resource": format!("file:///{resource}"),
        "resolved": resolved,
        "entries": entries,
    });
    if let Some(line) = line {
        annotation["range"] = range(line);
    }
    annotation
}

/// Ids from a small space, so that actions meet the annotations and
/// entries they name, and lists name an id twice now and then.
fn an_entry() -> impl Strategy<Value = Value> {
    (0u8..4, 0u8..4).prop_map(|(id, text)| entry(id, text))
}

fn an_annotation() -> impl Strategy<Value = Value> {
    (
        0u8..4,
        0u8..3,
        any::<bool>(),
        proptest::option::of(0u8..3),
        proptest::collection::vec(an_entry(), 0..5),
    )
        .prop_map(|(id, resource, resolved, line, entries)| {
            annotation(id, resource, resolved, line, entries)
        })
}

fn an_action() -> impl Strategy<Value = Value> {
    prop_oneof![
        an_annotation().prop_map(|annotation| json!({"type": "annotations/set", "annotation": annotation})),
        (
            0u8..5,
            proptest::option::of(0u8..3),
            proptest::option::of(0u8..3),
            proptest::option::of(0u8..3),
            proptest::option::of(any::<bool>()),
        )
            .prop_map(|(id, turn, resource, line, resolved)| {
                let mut action = json!({"type": "annotations/updated", "annotationId": format!("a{id}")});
                if let Some(turn) = turn {
                    action["origin"] = origin(turn);
                }
                if let Some(resource) = resource {
                    action["resource"] = json!(format!("file:///{resource}"));
                }
                if let Some(line) = line {
                    action["range"] = range(line);
                }
                if let Some(resolved) = resolved {
                    action["resolved"] = json!(resolved);
                }
                action
            }),
        (0u8..5).prop_map(|id| json!({"type": "annotations/removed", "annotationId": format!("a{id}")})),
        (0u8..5, an_entry()).prop_map(|(id, entry)| {
            json!({"type": "annotations/entrySet", "annotationId": format!("a{id}"), "entry": entry})
        }),
        (0u8..5, 0u8..5).prop_map(|(id, entry)| {
            json!({
                "type": "annotations/entryRemoved",
                "annotationId": format!("a{id}"),
                "entryId": format!("e{entry}"),
            })
        }),
        // Another channel's action: out of scope here.
        Just(json!({"type": "session/titleChanged", "title": "x"})),
    ]
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(512))]

    #[test]
    fn any_run_of_actions_matches_the_reference(
        start in proptest::collection::vec(an_annotation(), 0..5),
        run in proptest::collection::vec(an_action(), 0..50),
    ) {
        let mut reference: ahp_types::state::AnnotationsState = serde_json::from_value(
            json!({"annotations": start}),
        ).expect("a state");
        let mut ours = AnnotationsState::of_wire(reference.clone());
        prop_assert_eq!(&ours.to_wire(), &reference);

        for value in run {
            let action = action(value.clone());
            let before = ours.clone();
            let kept = reference.clone();
            let applied = ours.apply(&action);
            let outcome = apply_action_to_annotations(&mut reference, &action);
            prop_assert_eq!(
                applied,
                outcome == ReduceOutcome::Applied,
                "the verdict on {}", value
            );
            prop_assert_eq!(&ours.to_wire(), &reference, "after {}", value);
            // The value before the action is untouched by it.
            prop_assert_eq!(&before.to_wire(), &kept, "the copy before {}", value);
            if !applied {
                prop_assert_eq!(before.to_wire(), ours.to_wire());
            }
        }
    }
}

#[test]
fn a_copy_is_not_moved_by_a_later_action() {
    let mut state = AnnotationsState::of_wire(
        serde_json::from_value(json!({
            "annotations": [annotation(1, 0, false, None, vec![entry(1, 0)])],
        }))
        .expect("a state"),
    );
    let kept = state.clone();
    assert!(state.apply(&action(json!({
        "type": "annotations/entrySet",
        "annotationId": "a1",
        "entry": entry(2, 0),
    }))));
    assert!(state.apply(&action(json!({
        "type": "annotations/set",
        "annotation": annotation(2, 0, true, None, vec![]),
    }))));
    assert_eq!(kept.annotations().count(), 1);
    assert_eq!(kept.annotation("a1").expect("a1").entries().count(), 1);
    assert_eq!(state.annotations().count(), 2);
    let first = state.annotation("a1").expect("a1");
    assert_eq!(first.entries().count(), 2);
    assert!(first.entry("e2").is_some());
}
