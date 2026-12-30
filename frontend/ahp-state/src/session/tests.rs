// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The reference reducer is the oracle: any run of actions gives the
//! same state through `ahp::reducers::apply_action_to_session` and
//! through ours, and the same verdict on whether each one applied.

use ahp::reducers::{apply_action_to_session, ReduceOutcome};
use ahp_types::actions::StateAction;
use ahp_types::state::{ChildCustomization, Customization, SessionInputRequest};
use proptest::prelude::*;
use serde_json::{json, Value};

use super::SessionState;
use crate::WireState;

fn action(value: Value) -> StateAction {
    serde_json::from_value(value).expect("an action")
}

fn chat_uri(id: u8) -> String {
    format!("chat:c{id}")
}

fn directory(id: u8) -> String {
    format!("file:///d{id}")
}

fn chat(id: u8, title: u8) -> Value {
    json!({
        "resource": chat_uri(id),
        "title": format!("chat {title}"),
        "status": 1,
        "modifiedAt": "2026-01-01T00:00:00Z",
    })
}

fn client(id: u8, name: Option<u8>) -> Value {
    let mut client = json!({"clientId": format!("k{id}"), "tools": []});
    if let Some(name) = name {
        client["displayName"] = json!(format!("client {name}"));
    }
    client
}

fn tool_call(status: &str) -> Value {
    json!({
        "status": status,
        "toolCallId": "tc",
        "toolName": "run",
        "displayName": "Run",
        "invocationMessage": "running",
        "confirmed": "not-needed",
    })
}

/// A request of every kind, one of them unknown to the protocol; the
/// last has no id at all.
fn request(kind: u8, id: u8) -> Value {
    let id = format!("r{id}");
    match kind {
        0 => json!({"kind": "chatInput", "id": id, "chat": chat_uri(0), "request": {"id": "q"}}),
        1 => json!({
            "kind": "toolConfirmation",
            "id": id,
            "chat": chat_uri(0),
            "turnId": "t",
            "toolCall": {
                "status": "pending-confirmation",
                "toolCallId": "tc",
                "toolName": "run",
                "displayName": "Run",
                "invocationMessage": "run?",
            },
        }),
        2 => json!({
            "kind": "toolClientExecution",
            "id": id,
            "chat": chat_uri(0),
            "turnId": "t",
            "clientId": "k0",
            "toolCall": tool_call("running"),
        }),
        3 => {
            let mut tool_call = tool_call("auth-required");
            tool_call["auth"] =
                json!({"reason": "required", "resource": {"resource": "https://x"}});
            json!({
                "kind": "toolAuthentication",
                "id": id,
                "chat": chat_uri(0),
                "turnId": "t",
                "toolCall": tool_call,
            })
        }
        4 => json!({"kind": "future", "id": id}),
        _ => json!({"kind": "future"}),
    }
}

fn a_request() -> impl Strategy<Value = Value> {
    (0u8..6, 0u8..4).prop_map(|(kind, id)| request(kind, id))
}

fn mcp_state(kind: u8) -> Value {
    match kind {
        0 => json!({"kind": "starting"}),
        1 => json!({"kind": "ready"}),
        2 => json!({"kind": "error", "error": {"errorType": "x", "message": "broke"}}),
        3 => json!({"kind": "stopped"}),
        _ => json!({"kind": "future"}),
    }
}

/// Top-level customizations and children draw their ids from ONE
/// small space: an id may name a container, a child, both, a child of
/// two containers, or nothing.
fn customization_id(id: u8) -> String {
    format!("x{id}")
}

fn child(kind: u8, id: u8) -> Value {
    let id = customization_id(id);
    let of = |kind: &str| json!({"type": kind, "id": id, "uri": "file:///c", "name": "child"});
    match kind {
        0 => of("agent"),
        1 => of("skill"),
        2 => of("prompt"),
        3 => of("rule"),
        4 => of("hook"),
        5 => {
            let mut server = of("mcpServer");
            server["state"] = mcp_state(1);
            server["channel"] = json!("mcp://c");
            server
        }
        _ => json!({"type": "future", "id": id}),
    }
}

fn a_child() -> impl Strategy<Value = Value> {
    let kind = prop_oneof![5 => 0u8..5, 4 => Just(5u8), 1 => Just(6u8)];
    (kind, 0u8..6).prop_map(|(kind, id)| child(kind, id))
}

fn customization(kind: u8, id: u8, children: Option<Vec<Value>>) -> Value {
    let id = customization_id(id);
    let mut customization = match kind {
        0 => json!({"type": "plugin", "id": id, "uri": "file:///p", "name": "plugin"}),
        1 => json!({
            "type": "directory",
            "id": id,
            "uri": "file:///d",
            "name": "directory",
            "enabled": true,
            "contents": "skill",
            "writable": false,
        }),
        2 => {
            return json!({
                "type": "mcpServer",
                "id": id,
                "uri": "file:///m",
                "name": "server",
                "state": mcp_state(1),
                "channel": "mcp://m",
            })
        }
        _ => return json!({"type": "future", "id": id}),
    };
    if let Some(children) = children {
        customization["children"] = json!(children);
    }
    customization
}

fn a_customization() -> impl Strategy<Value = Value> {
    (
        prop_oneof![3 => 0u8..2, 2 => Just(2u8), 1 => Just(3u8)],
        0u8..6,
        proptest::option::weighted(0.8, proptest::collection::vec(a_child(), 0..4)),
    )
        .prop_map(|(kind, id, children)| customization(kind, id, children))
}

fn an_enablement() -> impl Strategy<Value = Value> {
    (0u8..4, any::<bool>()).prop_map(|(kind, enabled)| match kind {
        0 => json!({"kind": "global", "enabled": enabled}),
        1 => json!({"kind": "workspace", "uri": "file:///w", "enabled": enabled}),
        2 => json!({"kind": "session", "enabled": enabled}),
        _ => json!({"kind": "future"}),
    })
}

fn config_values() -> impl Strategy<Value = Value> {
    proptest::collection::btree_map(0u8..4, 0u8..3, 0..4).prop_map(|values| {
        Value::Object(
            values
                .into_iter()
                .map(|(key, value)| (format!("key{key}"), json!(value)))
                .collect(),
        )
    })
}

fn an_action() -> impl Strategy<Value = Value> {
    let lifecycle_and_chats = prop_oneof![
        Just(json!({"type": "session/ready"})),
        Just(json!({
            "type": "session/creationFailed",
            "error": {"errorType": "x", "message": "broke"},
        })),
        (0u8..4, 0u8..3).prop_map(
            |(id, title)| json!({"type": "session/chatAdded", "summary": chat(id, title)})
        ),
        (0u8..5).prop_map(|id| json!({"type": "session/chatRemoved", "chat": chat_uri(id)})),
        (
            0u8..5,
            proptest::option::of(0u8..3),
            proptest::option::of(0u32..40),
            proptest::option::of(0u8..3),
            any::<bool>(),
            any::<bool>(),
            proptest::option::of(proptest::collection::vec(0u8..3, 0..3)),
        )
            .prop_map(
                |(id, title, status, activity, modified, origin, directories)| {
                    let mut changes = json!({});
                    if let Some(title) = title {
                        changes["title"] = json!(format!("chat {title}"));
                    }
                    if let Some(status) = status {
                        changes["status"] = json!(status);
                    }
                    if let Some(activity) = activity {
                        changes["activity"] = json!(format!("activity {activity}"));
                    }
                    if modified {
                        changes["modifiedAt"] = json!("2026-02-02T00:00:00Z");
                    }
                    if origin {
                        changes["origin"] =
                            json!({"kind": "fork", "chat": chat_uri(0), "turnId": "t"});
                    }
                    if let Some(directories) = directories {
                        changes["workingDirectories"] =
                            json!(directories.into_iter().map(directory).collect::<Vec<_>>());
                    }
                    json!({"type": "session/chatUpdated", "chat": chat_uri(id), "changes": changes})
                }
            ),
        proptest::option::of(0u8..5).prop_map(|id| {
            let mut action = json!({"type": "session/defaultChatChanged"});
            if let Some(id) = id {
                action["defaultChat"] = json!(chat_uri(id));
            }
            action
        }),
    ];
    let scalars = prop_oneof![
        (0u8..3).prop_map(
            |title| json!({"type": "session/titleChanged", "title": format!("title {title}")})
        ),
        any::<bool>()
            .prop_map(|is_read| json!({"type": "session/isReadChanged", "isRead": is_read})),
        any::<bool>().prop_map(
            |is_archived| json!({"type": "session/isArchivedChanged", "isArchived": is_archived})
        ),
        proptest::option::of(0u8..3).prop_map(|activity| {
            let mut action = json!({"type": "session/activityChanged"});
            if let Some(activity) = activity {
                action["activity"] = json!(format!("activity {activity}"));
            }
            action
        }),
        proptest::option::of(proptest::collection::vec(0u8..3, 0..3)).prop_map(|changesets| {
            let mut action = json!({"type": "session/changesetsChanged"});
            if let Some(changesets) = changesets {
                let changesets: Vec<Value> = changesets
                    .into_iter()
                    .map(|id| {
                        json!({
                            "label": format!("changes {id}"),
                            "uriTemplate": format!("changeset:{id}"),
                            "changeKind": "session",
                        })
                    })
                    .collect();
                action["changesets"] = json!(changesets);
            }
            action
        }),
        (config_values(), proptest::option::of(any::<bool>())).prop_map(|(config, replace)| {
            let mut action = json!({"type": "session/configChanged", "config": config});
            if let Some(replace) = replace {
                action["replace"] = json!(replace);
            }
            action
        }),
        proptest::option::of(config_values()).prop_map(|meta| {
            let mut action = json!({"type": "session/metaChanged"});
            if let Some(meta) = meta {
                action["_meta"] = meta;
            }
            action
        }),
        proptest::collection::vec(0u8..3, 0..3).prop_map(|tools| {
            let tools: Vec<Value> = tools
                .into_iter()
                .map(|id| json!({"name": format!("tool{id}")}))
                .collect();
            json!({"type": "session/serverToolsChanged", "tools": tools})
        }),
    ];
    let clients_and_directories = prop_oneof![
        (0u8..3, proptest::option::of(0u8..3)).prop_map(|(id, name)| {
            json!({"type": "session/activeClientSet", "activeClient": client(id, name)})
        }),
        (0u8..4).prop_map(|id| {
            json!({"type": "session/activeClientRemoved", "clientId": format!("k{id}")})
        }),
        (0u8..4).prop_map(|id| {
            json!({"type": "session/workingDirectorySet", "directory": directory(id)})
        }),
        (0u8..4).prop_map(|id| {
            json!({"type": "session/workingDirectoryRemoved", "directory": directory(id)})
        }),
        (0u8..4, 0u8..4).prop_map(|(id, replacement)| {
            json!({
                "type": "session/workingDirectoryReplaced",
                "directory": directory(id),
                "replacement": directory(replacement),
            })
        }),
    ];
    let input_needed = prop_oneof![
        a_request()
            .prop_map(|request| json!({"type": "session/inputNeededSet", "request": request})),
        (0u8..5)
            .prop_map(|id| json!({"type": "session/inputNeededRemoved", "id": format!("r{id}")})),
    ];
    let customizations = prop_oneof![
        proptest::collection::vec(a_customization(), 0..5).prop_map(|customizations| {
            json!({"type": "session/customizationsChanged", "customizations": customizations})
        }),
        (0u8..7, proptest::collection::vec(an_enablement(), 0..3)).prop_map(|(id, enablement)| {
            json!({
                "type": "session/customizationToggled",
                "id": customization_id(id),
                "enablement": enablement,
            })
        }),
        a_customization().prop_map(|customization| {
            json!({"type": "session/customizationUpdated", "customization": customization})
        }),
        (0u8..7).prop_map(|id| {
            json!({"type": "session/customizationRemoved", "id": customization_id(id)})
        }),
        (0u8..7, 0u8..5, any::<bool>()).prop_map(|(id, state, with_channel)| {
            let mut action = json!({
                "type": "session/mcpServerStateChanged",
                "id": customization_id(id),
                "state": mcp_state(state),
            });
            if with_channel {
                action["channel"] = json!("mcp://new");
            }
            action
        }),
        (0u8..7).prop_map(|id| {
            json!({"type": "session/mcpServerStartRequested", "id": customization_id(id)})
        }),
        (0u8..7).prop_map(|id| {
            json!({"type": "session/mcpServerStopRequested", "id": customization_id(id)})
        }),
    ];
    prop_oneof![
        6 => lifecycle_and_chats,
        8 => scalars,
        7 => clients_and_directories,
        4 => input_needed,
        12 => customizations,
        // Another channel's action: out of scope here.
        1 => Just(json!({"type": "changeset/cleared"})),
    ]
}

/// A session with every optional list there or not, and the ids of a
/// list twice now and then.
fn a_session() -> impl Strategy<Value = Value> {
    (
        (
            proptest::collection::vec((0u8..4, 0u8..3), 0..5),
            proptest::option::of(0u8..4),
            proptest::collection::vec(0u8..3, 0..4),
            proptest::option::of(proptest::collection::vec(0u8..4, 0..6)),
        ),
        (
            proptest::option::of(config_values()),
            proptest::option::weighted(0.8, proptest::collection::vec(a_customization(), 0..5)),
            proptest::option::of(proptest::collection::vec(a_request(), 0..4)),
            prop_oneof![
                Just(1u32),
                Just(8),
                Just(24),
                Just(8 | 32),
                Just(24 | 64),
                Just(2)
            ],
        ),
    )
        .prop_map(
            |(
                (chats, default_chat, clients, directories),
                (config, customizations, input_needed, status),
            )| {
                let chats: Vec<Value> = chats
                    .into_iter()
                    .map(|(id, title)| chat(id, title))
                    .collect();
                let clients: Vec<Value> = clients.into_iter().map(|id| client(id, None)).collect();
                let mut session = json!({
                    "provider": "agent",
                    "title": "session",
                    "status": status,
                    "lifecycle": "creating",
                    "activeClients": clients,
                    "chats": chats,
                });
                if let Some(id) = default_chat {
                    session["defaultChat"] = json!(chat_uri(id));
                }
                if let Some(directories) = directories {
                    session["workingDirectories"] =
                        json!(directories.into_iter().map(directory).collect::<Vec<_>>());
                }
                if let Some(values) = config {
                    session["config"] = json!({
                        "schema": {"type": "object", "properties": {}},
                        "values": values,
                    });
                }
                if let Some(customizations) = customizations {
                    session["customizations"] = json!(customizations);
                }
                if let Some(input_needed) = input_needed {
                    session["inputNeeded"] = json!(input_needed);
                }
                session
            },
        )
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(1024))]

    #[test]
    fn any_run_of_actions_matches_the_reference(
        start in a_session(),
        run in proptest::collection::vec(an_action(), 0..50),
    ) {
        let mut reference: ahp_types::state::SessionState =
            serde_json::from_value(start).expect("a state");
        let mut ours = SessionState::of_wire(reference.clone());
        prop_assert_eq!(&ours.to_wire(), &reference);

        for value in run {
            let action = action(value.clone());
            let before = ours.clone();
            let kept = reference.clone();
            let applied = ours.apply(&action);
            let outcome = apply_action_to_session(&mut reference, &action);
            prop_assert_eq!(
                applied,
                outcome == ReduceOutcome::Applied,
                "the verdict on {}", value
            );
            prop_assert_eq!(&ours.to_wire(), &reference, "after {}", value);
            // The value before the action is untouched by it.
            prop_assert_eq!(&before.to_wire(), &kept, "the copy before {}", value);
            // The reference itself makes the list of customizations
            // before it refuses one that has no id.
            let refused_late = matches!(action, StateAction::SessionCustomizationUpdated(_));
            if !applied && !refused_late {
                prop_assert_eq!(before.to_wire(), ours.to_wire());
            }
        }
    }
}

/// Every arm of the reference is met both ways: by an action that
/// applies and, where the arm can refuse, by one that does not.
#[test]
fn the_generator_reaches_every_arm() {
    use proptest::strategy::ValueTree;
    use proptest::test_runner::TestRunner;
    use std::collections::BTreeMap;

    let mut runner = TestRunner::deterministic();
    let strategy = (a_session(), proptest::collection::vec(an_action(), 0..50));
    let mut met: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    // Of those that look an id up among the children when no top-level
    // customization has it: how many applied to a child.
    let mut on_child: BTreeMap<String, usize> = BTreeMap::new();
    for _ in 0..256 {
        let (start, run) = strategy.new_tree(&mut runner).expect("a case").current();
        let mut reference: ahp_types::state::SessionState =
            serde_json::from_value(start).expect("a state");
        for value in run {
            let name = value["type"].as_str().expect("a type").to_owned();
            let top = reference
                .customizations
                .iter()
                .flatten()
                .any(|customization| {
                    let id = match customization {
                        Customization::Plugin(plugin) => Some(&plugin.id),
                        Customization::Directory(directory) => Some(&directory.id),
                        Customization::McpServer(server) => Some(&server.id),
                        Customization::Unknown(_) => None,
                    };
                    id.map(String::as_str) == value["id"].as_str()
                });
            let outcome = apply_action_to_session(&mut reference, &action(value));
            let met = met.entry(name.clone()).or_default();
            match outcome {
                ReduceOutcome::Applied => {
                    met.0 += 1;
                    if !top {
                        *on_child.entry(name).or_default() += 1;
                    }
                }
                _ => met.1 += 1,
            }
        }
    }
    let always = [
        "session/ready",
        "session/creationFailed",
        "session/chatAdded",
        "session/defaultChatChanged",
        "session/titleChanged",
        "session/isReadChanged",
        "session/isArchivedChanged",
        "session/activityChanged",
        "session/changesetsChanged",
        "session/metaChanged",
        "session/serverToolsChanged",
        "session/activeClientSet",
        "session/customizationsChanged",
    ];
    let either = [
        "session/chatRemoved",
        "session/chatUpdated",
        "session/configChanged",
        "session/activeClientRemoved",
        "session/workingDirectorySet",
        "session/workingDirectoryRemoved",
        "session/workingDirectoryReplaced",
        "session/inputNeededSet",
        "session/inputNeededRemoved",
        "session/customizationToggled",
        "session/customizationUpdated",
        "session/customizationRemoved",
        "session/mcpServerStateChanged",
        "session/mcpServerStartRequested",
        "session/mcpServerStopRequested",
    ];
    for name in always {
        let (applied, refused) = met.get(name).copied().unwrap_or_default();
        assert!(
            applied > 0 && refused == 0,
            "{name}: {applied} applied, {refused} refused"
        );
    }
    for name in either {
        let (applied, refused) = met.get(name).copied().unwrap_or_default();
        assert!(
            applied > 0 && refused > 0,
            "{name}: {applied} applied, {refused} refused"
        );
    }
    for name in [
        "session/customizationToggled",
        "session/customizationRemoved",
        "session/mcpServerStateChanged",
        "session/mcpServerStartRequested",
        "session/mcpServerStopRequested",
    ] {
        let (applied, _) = met[name];
        let on_child = on_child.get(name).copied().unwrap_or_default();
        assert!(
            on_child > 0 && on_child < applied,
            "{name}: {on_child} of {applied} on a child"
        );
    }
    assert_eq!(met.get("changeset/cleared").map(|met| met.0), Some(0));
    assert_eq!(met.len(), always.len() + either.len() + 1);
}

/// A shape that fails to parse as its variant falls to the unknown
/// one in silence, and its arm of the reducer would go untested.
#[test]
fn the_shapes_are_the_variants_they_name() {
    let request =
        |kind| serde_json::from_value::<SessionInputRequest>(request(kind, 0)).expect("a request");
    assert!(matches!(request(0), SessionInputRequest::ChatInput(_)));
    assert!(matches!(
        request(1),
        SessionInputRequest::ToolConfirmation(_)
    ));
    assert!(matches!(
        request(2),
        SessionInputRequest::ToolClientExecution(_)
    ));
    assert!(matches!(
        request(3),
        SessionInputRequest::ToolAuthentication(_)
    ));
    assert!(matches!(request(4), SessionInputRequest::Unknown(_)));

    let top = |kind| {
        serde_json::from_value::<Customization>(customization(kind, 0, Some(vec![child(0, 1)])))
            .expect("a customization")
    };
    assert!(matches!(top(0), Customization::Plugin(plugin) if plugin.children.is_some()));
    assert!(matches!(top(1), Customization::Directory(directory) if directory.children.is_some()));
    assert!(matches!(top(2), Customization::McpServer(_)));
    assert!(matches!(top(3), Customization::Unknown(_)));

    let child =
        |kind| serde_json::from_value::<ChildCustomization>(child(kind, 0)).expect("a child");
    assert!(matches!(child(0), ChildCustomization::Agent(_)));
    assert!(matches!(child(1), ChildCustomization::Skill(_)));
    assert!(matches!(child(2), ChildCustomization::Prompt(_)));
    assert!(matches!(child(3), ChildCustomization::Rule(_)));
    assert!(matches!(child(4), ChildCustomization::Hook(_)));
    assert!(matches!(child(5), ChildCustomization::McpServer(_)));
    assert!(matches!(child(6), ChildCustomization::Unknown(_)));
}

#[test]
fn a_copy_is_not_moved_by_a_later_action() {
    let mut state = SessionState::of_wire(
        serde_json::from_value(json!({
            "provider": "agent",
            "title": "before",
            "status": 1,
            "lifecycle": "creating",
            "activeClients": [],
            "chats": [chat(1, 0)],
        }))
        .expect("a state"),
    );
    let kept = state.clone();
    assert!(state.apply(&action(
        json!({"type": "session/chatAdded", "summary": chat(2, 0)})
    )));
    assert!(state.apply(&action(
        json!({"type": "session/titleChanged", "title": "after"})
    )));
    assert!(state.apply(&action(json!({
        "type": "session/workingDirectorySet",
        "directory": directory(0),
    }))));
    assert_eq!(kept.chats().count(), 1);
    assert_eq!(kept.title(), "before");
    assert!(kept.working_directories().is_none());
    assert_eq!(state.chats().count(), 2);
    assert!(state.chat(&chat_uri(2)).is_some());
    assert_eq!(state.title(), "after");
    assert_eq!(state.working_directories().expect("directories").count(), 1);
}
