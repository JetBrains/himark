// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The reference reducer is the oracle: any run of actions gives the
//! same state through `ahp::reducers::apply_action_to_chat` and
//! through ours, and the same verdict on whether each one applied.

use std::collections::{BTreeMap, BTreeSet};

use ahp::reducers::{apply_action_to_chat, ReduceOutcome};
use ahp_types::actions::StateAction;
use ahp_types::state::{ResponsePart, ToolCallState};
use proptest::prelude::*;
use proptest::strategy::ValueTree;
use proptest::test_runner::TestRunner;
use serde_json::{json, Value};

use super::ChatState;
use crate::WireState;

type Wire = ahp_types::state::ChatState;

fn action(value: Value) -> StateAction {
    serde_json::from_value(value).expect("an action")
}

fn wire(value: Value) -> Wire {
    serde_json::from_value(value).expect("a state")
}

fn message(text: &str) -> Value {
    json!({"text": text, "origin": {"kind": "user"}})
}

/// Sets the fields that are present.
fn with(mut object: Value, fields: Vec<(&str, Option<Value>)>) -> Value {
    for (name, value) in fields {
        if let Some(value) = value {
            object[name] = value;
        }
    }
    object
}

/// Ids from small spaces, so that actions meet the turns, parts, tool
/// calls, requests and messages they name, and miss them now and then.
/// Most actions name the first turn, so that a turn lives long enough
/// for a tool call to go through its states.
fn turn_id() -> impl Strategy<Value = String> {
    prop_oneof![10 => Just(0u8), 1 => Just(1), 1 => Just(2)].prop_map(|id| format!("t{id}"))
}

/// One space for markdown, reasoning and tool calls: a delta can name
/// a part of another kind.
fn part_id() -> impl Strategy<Value = String> {
    (0u8..4).prop_map(|id| format!("p{id}"))
}

fn tool_call_id() -> impl Strategy<Value = String> {
    prop_oneof![3 => Just(0u8), 3 => Just(1), 1 => Just(2)].prop_map(|id| format!("p{id}"))
}

fn request_id() -> impl Strategy<Value = String> {
    (0u8..3).prop_map(|id| format!("r{id}"))
}

fn question_id() -> impl Strategy<Value = String> {
    (0u8..2).prop_map(|id| format!("q{id}"))
}

fn message_id() -> impl Strategy<Value = String> {
    (0u8..4).prop_map(|id| format!("m{id}"))
}

fn directory() -> impl Strategy<Value = String> {
    (0u8..3).prop_map(|id| format!("file:///d{id}"))
}

/// Now and then a start that is no timestamp: the turn cannot end.
fn started_at() -> impl Strategy<Value = &'static str> {
    prop_oneof![
        12 => Just("2026-01-01T00:00:00Z"),
        3 => Just("2026-03-10T18:42:03.123456+02:00"),
        1 => Just("yesterday"),
    ]
}

/// Now and then a duration that is negative, or leaves the calendar.
fn duration() -> impl Strategy<Value = i64> {
    prop_oneof![
        4 => Just(0i64),
        4 => Just(1500),
        1 => Just(-5),
        1 => Just(i64::MAX),
    ]
}

fn meta() -> impl Strategy<Value = Option<Value>> {
    proptest::option::weighted(0.3, (0u8..3).prop_map(|n| json!({"n": n})))
}

fn contributor() -> impl Strategy<Value = Option<Value>> {
    prop_oneof![
        2 => Just(None),
        3 => Just(Some(json!({"kind": "mcp", "customizationId": "server"}))),
        1 => (0u8..2).prop_map(|id| Some(json!({"kind": "client", "clientId": format!("c{id}")}))),
    ]
}

fn options() -> Value {
    json!([
        {"id": "o0", "label": "Yes", "kind": "approve"},
        {"id": "o1", "label": "No", "kind": "deny", "group": 1},
    ])
}

fn tool_content() -> impl Strategy<Value = Value> {
    (0u8..3).prop_map(|n| json!([{"type": "text", "text": format!("out {n}")}]))
}

fn answer() -> impl Strategy<Value = Value> {
    prop_oneof![
        (0u8..3).prop_map(|n| json!({
            "state": "draft",
            "value": {"kind": "text", "value": format!("a{n}")},
        })),
        Just(json!({"state": "submitted", "value": {"kind": "boolean", "value": true}})),
        Just(json!({"state": "skipped"})),
    ]
}

fn answers() -> impl Strategy<Value = Option<Value>> {
    proptest::option::of(proptest::collection::btree_map(
        question_id(),
        answer(),
        0..3,
    ))
    .prop_map(|answers| answers.map(|answers| json!(answers)))
}

fn request() -> BoxedStrategy<Value> {
    (request_id(), any::<bool>(), answers())
        .prop_map(|(id, questions, answers)| {
            let questions = questions.then(|| {
                json!([
                    {"kind": "text", "id": "q0", "message": "Which?"},
                    {"kind": "boolean", "id": "q1", "message": "Sure?"},
                ])
            });
            with(
                json!({"id": id, "message": "Asks"}),
                vec![("questions", questions), ("answers", answers)],
            )
        })
        .boxed()
}

fn tool_call() -> BoxedStrategy<Value> {
    // Boxed: inline, a union of unions is a value too large for the
    // stack of a test thread.
    let state = prop_oneof![
        Just(json!({"status": "streaming", "partialInput": "{"})),
        Just(json!({"status": "streaming"})),
        Just(json!({
            "status": "pending-confirmation", "invocationMessage": "Runs",
            "toolInput": "in", "options": options(), "confirmationTitle": "Run?",
        })),
        Just(json!({
            "status": "running", "invocationMessage": "Runs", "confirmed": "not-needed",
            "toolInput": {"uri": "file:///input"},
        })),
        Just(json!({
            "status": "pending-result-confirmation", "invocationMessage": "Runs",
            "success": true, "pastTenseMessage": "Ran", "confirmed": "user-action",
        })),
        Just(json!({
            "status": "completed", "invocationMessage": "Runs", "success": false,
            "pastTenseMessage": "Ran", "confirmed": "setting",
        })),
        Just(json!({"status": "cancelled", "invocationMessage": "Runs", "reason": "denied"})),
    ]
    .boxed();
    prop_oneof![
        8 => (state, tool_call_id(), contributor(), meta()).prop_map(
            |(mut state, id, contributor, meta)| {
                state["toolCallId"] = json!(id);
                state["toolName"] = json!("tool");
                state["displayName"] = json!("Tool");
                with(state, vec![("contributor", contributor), ("_meta", meta)])
            }
        ),
        // A status of a later protocol: a call with no id.
        1 => Just(json!({"status": "later", "toolCallId": "p0"})),
    ]
    .boxed()
}

fn error_part() -> impl Strategy<Value = Value> {
    prop_oneof![3 => Just(Some(true)), 1 => Just(Some(false)), 1 => Just(None)].prop_map(
        |resumable| {
            with(
                json!({"error": {"errorType": "x", "message": "broke"}}),
                vec![("resumable", resumable.map(|resumable| json!(resumable)))],
            )
        },
    )
}

/// A response part of each kind but the error.
fn a_part() -> BoxedStrategy<Value> {
    prop_oneof![
        3 => (part_id(), 0u8..3)
            .prop_map(|(id, n)| json!({"kind": "markdown", "id": id, "content": format!("md{n}")})),
        2 => (part_id(), 0u8..3)
            .prop_map(|(id, n)| json!({"kind": "reasoning", "id": id, "content": format!("why{n}")})),
        1 => Just(json!({"kind": "contentRef", "uri": "file:///big", "sizeHint": 9})),
        1 => Just(json!({"kind": "systemNotification", "content": "Note"})),
        2 => (request(), proptest::option::of(Just("accept"))).prop_map(|(request, response)| {
            with(
                json!({"kind": "inputRequest", "request": request}),
                vec![("response", response.map(|response| json!(response)))],
            )
        }),
        4 => tool_call().prop_map(|tool_call| json!({"kind": "toolCall", "toolCall": tool_call})),
        // A kind of a later protocol.
        1 => Just(json!({"kind": "later", "id": "p0"})),
    ]
    .boxed()
}

/// Any response part: what a settled turn may hold, and what
/// `chat/responsePart` may bring. The error is refused there.
fn any_part() -> BoxedStrategy<Value> {
    prop_oneof![
        9 => a_part(),
        1 => error_part().prop_map(|mut part| {
            part["kind"] = json!("error");
            part
        }),
    ]
    .boxed()
}

/// A settled turn. One that ended in an error has the error last, as
/// `chat/error` leaves it, so that `chat/turnResume` meets it.
fn a_turn(id: impl Strategy<Value = String> + 'static) -> BoxedStrategy<Value> {
    (
        id,
        proptest::option::of(started_at()),
        proptest::collection::vec(any_part(), 0..4),
        proptest::option::of(error_part()),
    )
        .prop_map(|(id, started_at, mut parts, error)| {
            let state = match error {
                Some(mut error) => {
                    error["kind"] = json!("error");
                    parts.push(error);
                    "error"
                }
                None => "complete",
            };
            with(
                json!({
                    "id": id, "message": message("asked"),
                    "responseParts": parts, "state": state,
                }),
                vec![("startedAt", started_at.map(|at| json!(at)))],
            )
        })
        .boxed()
}

fn pending(id: String, n: u8) -> Value {
    json!({"id": id, "message": message(&format!("queued {n}"))})
}

/// An empty chat, or one with settled turns, an active turn, queued
/// messages and the rest.
fn a_chat() -> BoxedStrategy<Value> {
    let active = (
        turn_id(),
        started_at(),
        proptest::collection::vec(a_part(), 0..6),
    )
        .prop_map(|(id, started_at, parts)| {
            json!({
                "id": id, "startedAt": started_at,
                "message": message("asks"), "responseParts": parts,
            })
        });
    let full = (
        proptest::collection::vec(a_turn(turn_id()), 0..5),
        proptest::option::weighted(0.85, active),
        proptest::option::of(proptest::collection::vec((message_id(), 0u8..3), 0..4)),
        proptest::option::of(message_id()),
        proptest::option::of(proptest::collection::vec(directory(), 0..3)),
        prop_oneof![
            Just(1u32),
            Just(8),
            Just(8 | 32),
            Just(24 | 64),
            Just(2 | 32)
        ],
        proptest::option::of(Just("cursor")),
    )
        .prop_map(
            |(turns, active, queued, steering, directories, status, cursor)| {
                let queued = queued.map(|queued| {
                    let queued: Vec<Value> =
                        queued.into_iter().map(|(id, n)| pending(id, n)).collect();
                    json!(queued)
                });
                with(
                    json!({
                        "resource": "ahp://chat/1", "title": "Chat", "status": status,
                        "modifiedAt": "2026-01-01T00:00:00Z", "turns": turns,
                    }),
                    vec![
                        ("activeTurn", active),
                        ("queuedMessages", queued),
                        ("steeringMessage", steering.map(|id| pending(id, 0))),
                        ("workingDirectories", directories.map(|list| json!(list))),
                        ("turnsNextCursor", cursor.map(|cursor| json!(cursor))),
                    ],
                )
            },
        );
    prop_oneof![
        1 => Just(json!({
            "resource": "ahp://chat/1", "title": "Chat", "status": 1,
            "modifiedAt": "2026-01-01T00:00:00Z", "turns": [],
        })),
        5 => full,
    ]
    .boxed()
}

fn kind() -> impl Strategy<Value = &'static str> {
    prop_oneof![Just("steering"), Just("queued")]
}

fn on_tool_call(kind: &'static str) -> impl Strategy<Value = Value> {
    (turn_id(), tool_call_id(), meta()).prop_map(move |(turn, id, meta)| {
        with(
            json!({"type": kind, "turnId": turn, "toolCallId": id}),
            vec![("_meta", meta)],
        )
    })
}

fn an_action() -> BoxedStrategy<Value> {
    let turns = prop_oneof![
        6 => (turn_id(), started_at(), proptest::option::of(message_id())).prop_map(
            |(turn, started_at, queued)| {
                with(
                    json!({
                        "type": "chat/turnStarted", "turnId": turn,
                        "startedAt": started_at, "message": message("asks"),
                    }),
                    vec![("queuedMessageId", queued.map(|id| json!(id)))],
                )
            }
        ),
        1 => (turn_id(), duration())
            .prop_map(|(turn, duration)| json!({"type": "chat/turnComplete", "turnId": turn, "duration": duration})),
        1 => (turn_id(), duration())
            .prop_map(|(turn, duration)| json!({"type": "chat/turnCancelled", "turnId": turn, "duration": duration})),
        3 => (turn_id(), duration(), error_part()).prop_map(|(turn, duration, part)| {
            json!({"type": "chat/error", "turnId": turn, "duration": duration, "part": part})
        }),
        4 => turn_id().prop_map(|turn| json!({"type": "chat/turnResume", "turnId": turn})),
        1 => proptest::option::of(turn_id()).prop_map(|turn| {
            with(json!({"type": "chat/truncated"}), vec![("turnId", turn.map(|turn| json!(turn)))])
        }),
        1 => (
            proptest::collection::vec(a_turn((0u8..5).prop_map(|id| format!("t{id}"))), 0..4),
            proptest::option::of(Just("older")),
        )
            .prop_map(|(turns, cursor)| {
                with(
                    json!({"type": "chat/turnsLoaded", "turns": turns}),
                    vec![("turnsNextCursor", cursor.map(|cursor| json!(cursor)))],
                )
            }),
        1 => turn_id().prop_map(|turn| {
            json!({"type": "chat/usage", "turnId": turn, "usage": {"inputTokens": 7, "model": "m"}})
        }),
    ]
    .boxed();
    let parts = prop_oneof![
        4 => (turn_id(), part_id(), 0u8..3).prop_map(|(turn, part, n)| {
            json!({"type": "chat/delta", "turnId": turn, "partId": part, "content": format!("+{n}")})
        }),
        3 => (turn_id(), part_id(), 0u8..3).prop_map(|(turn, part, n)| {
            json!({"type": "chat/reasoning", "turnId": turn, "partId": part, "content": format!("~{n}")})
        }),
        6 => (turn_id(), any_part())
            .prop_map(|(turn, part)| json!({"type": "chat/responsePart", "turnId": turn, "part": part})),
    ]
    .boxed();
    let tool_calls = prop_oneof![
        4 => (on_tool_call("chat/toolCallStart"), contributor(), proptest::option::of(Just("Means to")))
            .prop_map(|(mut action, contributor, intention)| {
                action["toolName"] = json!("tool");
                action["displayName"] = json!("Tool");
                with(
                    action,
                    vec![
                        ("contributor", contributor),
                        ("intention", intention.map(|intention| json!(intention))),
                    ],
                )
            }),
        3 => (
            on_tool_call("chat/toolCallDelta"),
            proptest::option::of(prop_oneof![Just(""), Just("\"a\":"), Just("1}")]),
            proptest::option::of(Just("Writes")),
        )
            .prop_map(|(action, content, invocation)| {
                with(
                    action,
                    vec![
                        ("content", content.map(|content| json!(content))),
                        ("invocationMessage", invocation.map(|message| json!(message))),
                    ],
                )
            }),
        5 => (
            on_tool_call("chat/toolCallReady"),
            proptest::option::of(prop_oneof![Just("not-needed"), Just("setting")]),
            contributor(),
            proptest::option::of(prop_oneof![Just(json!("input")), Just(json!({"uri": "file:///input"}))]),
            (any::<bool>(), any::<bool>(), any::<bool>(), any::<bool>()),
        )
            .prop_map(|(mut action, confirmed, contributor, input, (title, with_options, editable, intention))| {
                action["invocationMessage"] = json!({"markdown": "Runs **it**"});
                with(
                    action,
                    vec![
                        ("confirmed", confirmed.map(|confirmed| json!(confirmed))),
                        ("contributor", contributor),
                        ("toolInput", input),
                        ("confirmationTitle", title.then(|| json!("Run it?"))),
                        ("options", with_options.then(options)),
                        ("editable", editable.then_some(json!(true))),
                        ("intention", intention.then(|| json!("Means to run"))),
                        ("riskAssessment", title.then(|| json!({"status": "loading", "kind": "judge"}))),
                    ],
                )
            }),
        4 => (
            on_tool_call("chat/toolCallConfirmed"),
            any::<bool>(),
            proptest::option::of(Just("user-action")),
            proptest::option::of(Just("skipped")),
            proptest::option::of(Just("edited")),
            proptest::option::of(prop_oneof![Just("o0"), Just("o1"), Just("o9")]),
        )
            .prop_map(|(mut action, approved, confirmed, reason, edited, option)| {
                action["approved"] = json!(approved);
                with(
                    action,
                    vec![
                        ("confirmed", confirmed.map(|confirmed| json!(confirmed))),
                        ("reason", reason.map(|reason| json!(reason))),
                        ("reasonMessage", reason.map(|_| json!("Not now"))),
                        ("userSuggestion", reason.map(|_| message("do this"))),
                        ("editedToolInput", edited.map(|edited| json!(edited))),
                        ("selectedOptionId", option.map(|option| json!(option))),
                    ],
                )
            }),
        5 => (
            on_tool_call("chat/toolCallComplete"),
            any::<bool>(),
            proptest::option::of(tool_content()),
            proptest::option::of(any::<bool>()),
        )
            .prop_map(|(mut action, success, content, confirm)| {
                action["result"] = with(
                    json!({"success": success, "pastTenseMessage": "Ran"}),
                    vec![
                        ("content", content),
                        ("error", (!success).then(|| json!({"code": 1}))),
                        ("structuredContent", success.then(|| json!({"n": 1}))),
                    ],
                );
                with(action, vec![("requiresResultConfirmation", confirm.map(|confirm| json!(confirm)))])
            }),
        3 => (on_tool_call("chat/toolCallResultConfirmed"), any::<bool>()).prop_map(
            |(mut action, approved)| {
                action["approved"] = json!(approved);
                action
            }
        ),
        3 => (on_tool_call("chat/toolCallContentChanged"), tool_content()).prop_map(
            |(mut action, content)| {
                action["content"] = content;
                action
            }
        ),
        4 => on_tool_call("chat/toolCallAuthRequired").prop_map(|mut action| {
            action["auth"] = json!({"reason": "required", "resource": {"resource": "https://mcp"}});
            action
        }),
        3 => on_tool_call("chat/toolCallAuthResolved"),
    ]
    .boxed();
    let inputs = prop_oneof![
        3 => request().prop_map(|request| json!({"type": "chat/inputRequested", "request": request})),
        3 => (request_id(), question_id(), proptest::option::of(answer())).prop_map(
            |(request, question, answer)| {
                with(
                    json!({"type": "chat/inputAnswerChanged", "requestId": request, "questionId": question}),
                    vec![("answer", answer)],
                )
            }
        ),
        2 => (
            request_id(),
            prop_oneof![Just("accept"), Just("decline"), Just("cancel")],
            answers(),
        )
            .prop_map(|(request, response, answers)| {
                with(
                    json!({"type": "chat/inputCompleted", "requestId": request, "response": response}),
                    vec![("answers", answers)],
                )
            }),
    ]
    .boxed();
    let rest = prop_oneof![
        3 => (kind(), message_id(), 0u8..3).prop_map(|(kind, id, n)| {
            json!({
                "type": "chat/pendingMessageSet", "kind": kind, "id": id,
                "message": message(&format!("next {n}")),
            })
        }),
        2 => (kind(), message_id())
            .prop_map(|(kind, id)| json!({"type": "chat/pendingMessageRemoved", "kind": kind, "id": id})),
        2 => proptest::collection::vec((0u8..6).prop_map(|id| format!("m{id}")), 0..5)
            .prop_map(|order| json!({"type": "chat/queuedMessagesReordered", "order": order})),
        1 => proptest::option::of(0u8..3).prop_map(|n| {
            with(
                json!({"type": "chat/draftChanged"}),
                vec![("draft", n.map(|n| message(&format!("draft {n}"))))],
            )
        }),
        1 => proptest::option::of(Just("Thinking")).prop_map(|activity| {
            with(
                json!({"type": "chat/activityChanged"}),
                vec![("activity", activity.map(|activity| json!(activity)))],
            )
        }),
        2 => directory()
            .prop_map(|directory| json!({"type": "chat/workingDirectorySet", "directory": directory})),
        2 => directory()
            .prop_map(|directory| json!({"type": "chat/workingDirectoryRemoved", "directory": directory})),
        // Another channel's action: out of scope here.
        1 => Just(json!({"type": "session/titleChanged", "title": "x"})),
    ]
    .boxed();
    prop_oneof![
        3 => turns,
        3 => parts,
        7 => tool_calls,
        2 => inputs,
        2 => rest,
    ]
    .boxed()
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(384))]

    #[test]
    fn any_run_of_actions_matches_the_reference(
        start in a_chat(),
        run in proptest::collection::vec(an_action(), 20..60),
    ) {
        let mut reference = wire(start);
        let mut ours = ChatState::of_wire(reference.clone());
        prop_assert_eq!(&ours.to_wire(), &reference);

        for value in run {
            let action = action(value.clone());
            let before = ours.clone();
            let reference_before = reference.clone();
            let applied = ours.apply(&action);
            let outcome = apply_action_to_chat(&mut reference, &action);
            prop_assert_eq!(
                applied,
                outcome == ReduceOutcome::Applied,
                "the verdict on {}", value
            );
            prop_assert_eq!(&ours.to_wire(), &reference, "after {}", value);
            // The value before the action is untouched by it.
            prop_assert_eq!(&before.to_wire(), &reference_before, "the copy, after {}", value);
            if !applied {
                prop_assert_eq!(&reference_before, &reference, "refused, yet moved: {}", value);
            }
            prop_assert_eq!(ours.turn_count(), reference.turns.len());
            if let Some(last) = reference.turns.len().checked_sub(1) {
                prop_assert_eq!(ours.turn(last), reference.turns.last());
                prop_assert_eq!(ours.turn(0), reference.turns.first());
            }
        }
    }
}

/// The oracle test says nothing where the generator never goes. Over
/// the runs it makes, every action is applied and, where it can be,
/// refused; every outcome of the reference and every state of a tool
/// call and of a turn is met.
#[test]
fn the_generator_reaches_every_arm() {
    let mut runner = TestRunner::deterministic();
    let strategy = (a_chat(), proptest::collection::vec(an_action(), 20..60));
    let mut verdicts: BTreeMap<String, (usize, usize)> = BTreeMap::new();
    let mut seen: BTreeSet<String> = BTreeSet::new();
    for _ in 0..384 {
        let (start, run) = strategy.new_tree(&mut runner).expect("a run").current();
        let mut reference = wire(start);
        for value in run {
            let outcome = apply_action_to_chat(&mut reference, &action(value.clone()));
            let kind = value["type"].as_str().expect("a type").to_owned();
            let verdict = verdicts.entry(kind).or_default();
            seen.insert(
                match &outcome {
                    ReduceOutcome::Applied => {
                        verdict.0 += 1;
                        "applied"
                    }
                    ReduceOutcome::NoOp => {
                        verdict.1 += 1;
                        "no-op"
                    }
                    ReduceOutcome::OutOfScope => {
                        verdict.1 += 1;
                        "out of scope"
                    }
                    ReduceOutcome::Invalid(_) => {
                        verdict.1 += 1;
                        "invalid"
                    }
                }
                .to_owned(),
            );
            for turn in &reference.turns {
                seen.insert(format!("turn {:?}", turn.state));
            }
            let Some(active) = &reference.active_turn else {
                continue;
            };
            for part in &active.response_parts {
                seen.insert(match part {
                    ResponsePart::Markdown(_) => "markdown".to_owned(),
                    ResponsePart::ContentRef(_) => "contentRef".to_owned(),
                    ResponsePart::Reasoning(_) => "reasoning".to_owned(),
                    ResponsePart::SystemNotification(_) => "systemNotification".to_owned(),
                    ResponsePart::InputRequest(input) => match input.response {
                        None => "inputRequest, open".to_owned(),
                        Some(response) => format!("inputRequest, {response:?}"),
                    },
                    ResponsePart::Error(_) => "error".to_owned(),
                    ResponsePart::Unknown(_) => "unknown part".to_owned(),
                    ResponsePart::ToolCall(part) => match &part.tool_call {
                        ToolCallState::Streaming(s) if s.partial_input.is_some() => {
                            "streaming, input"
                        }
                        ToolCallState::Streaming(_) => "streaming",
                        ToolCallState::PendingConfirmation(_) => "pending-confirmation",
                        ToolCallState::Running(s) if s.content.is_some() => "running, content",
                        ToolCallState::Running(_) => "running",
                        ToolCallState::AuthRequired(_) => "auth-required",
                        ToolCallState::PendingResultConfirmation(_) => {
                            "pending-result-confirmation"
                        }
                        ToolCallState::Completed(_) => "completed",
                        ToolCallState::Cancelled(s) => match s.reason {
                            ahp_types::state::ToolCallCancellationReason::Denied => {
                                "cancelled, denied"
                            }
                            ahp_types::state::ToolCallCancellationReason::Skipped => {
                                "cancelled, skipped"
                            }
                            ahp_types::state::ToolCallCancellationReason::ResultDenied => {
                                "cancelled, result-denied"
                            }
                        },
                        ToolCallState::Unknown(_) => "unknown tool call",
                    }
                    .to_owned(),
                });
            }
        }
    }

    // Applied whatever the state holds.
    let never_refused = [
        "chat/turnStarted",
        "chat/turnsLoaded",
        "chat/pendingMessageSet",
        "chat/draftChanged",
        "chat/activityChanged",
    ];
    let kinds = [
        "chat/turnStarted",
        "chat/delta",
        "chat/responsePart",
        "chat/toolCallStart",
        "chat/toolCallDelta",
        "chat/toolCallReady",
        "chat/toolCallConfirmed",
        "chat/toolCallComplete",
        "chat/toolCallResultConfirmed",
        "chat/toolCallContentChanged",
        "chat/toolCallAuthRequired",
        "chat/toolCallAuthResolved",
        "chat/turnComplete",
        "chat/turnCancelled",
        "chat/error",
        "chat/turnResume",
        "chat/activityChanged",
        "chat/usage",
        "chat/reasoning",
        "chat/workingDirectorySet",
        "chat/workingDirectoryRemoved",
        "chat/pendingMessageSet",
        "chat/pendingMessageRemoved",
        "chat/queuedMessagesReordered",
        "chat/draftChanged",
        "chat/inputRequested",
        "chat/inputAnswerChanged",
        "chat/inputCompleted",
        "chat/truncated",
        "chat/turnsLoaded",
    ];
    for kind in kinds {
        let (applied, refused) = verdicts.get(kind).copied().unwrap_or_default();
        assert!(applied >= 20, "{kind} applied {applied} times");
        if !never_refused.contains(&kind) {
            assert!(refused >= 20, "{kind} refused {refused} times");
        }
    }
    assert_eq!(verdicts.get("session/titleChanged").map(|v| v.0), Some(0));
    for met in [
        "applied",
        "no-op",
        "out of scope",
        "invalid",
        "turn Complete",
        "turn Cancelled",
        "turn Error",
        "markdown",
        "contentRef",
        "reasoning",
        "systemNotification",
        "unknown part",
        // In an active turn only after `chat/turnResume`.
        "error",
        "inputRequest, open",
        "inputRequest, Accept",
        "inputRequest, Decline",
        "inputRequest, Cancel",
        "streaming",
        "streaming, input",
        "pending-confirmation",
        "running",
        "running, content",
        "auth-required",
        "pending-result-confirmation",
        "completed",
        "cancelled, denied",
        "cancelled, skipped",
        "cancelled, result-denied",
        "unknown tool call",
    ] {
        assert!(seen.contains(met), "never met: {met}; met {seen:?}");
    }
}

fn empty_chat() -> ChatState {
    ChatState::of_wire(wire(json!({
        "resource": "ahp://chat/1", "title": "Chat", "status": 1,
        "modifiedAt": "2026-01-01T00:00:00Z", "turns": [],
    })))
}

fn started(state: &mut ChatState) {
    assert!(state.apply(&action(json!({
        "type": "chat/turnStarted", "turnId": "t0",
        "startedAt": "2026-01-01T00:00:00Z", "message": message("asks"),
    }))));
    assert!(state.apply(&action(json!({
        "type": "chat/responsePart", "turnId": "t0",
        "part": {"kind": "markdown", "id": "p0", "content": ""},
    }))));
}

#[test]
fn a_copy_is_not_moved_by_a_later_action() {
    let mut state = empty_chat();
    started(&mut state);
    let delta =
        action(json!({"type": "chat/delta", "turnId": "t0", "partId": "p0", "content": "one"}));
    assert!(state.apply(&delta));
    let kept = state.clone();
    assert!(state.apply(&delta));
    assert!(state.apply(&action(
        json!({"type": "chat/turnComplete", "turnId": "t0", "duration": 5})
    )));

    let kept = kept.to_wire();
    assert_eq!(kept.turns.len(), 0);
    let active = kept.active_turn.expect("the turn, still active");
    assert_eq!(
        active.response_parts,
        vec![serde_json::from_value::<ResponsePart>(
            json!({"kind": "markdown", "id": "p0", "content": "one"})
        )
        .expect("a part")]
    );
    assert!(state.active_turn().is_none());
    assert_eq!(state.turn_count(), 1);
    assert_eq!(state.modified_at(), "2026-01-01T00:00:00.005Z");
}

#[test]
fn deltas_join_in_order() {
    let mut state = empty_chat();
    started(&mut state);
    let mut text = String::new();
    for n in 0..5000 {
        let content = format!("{n} ");
        assert!(state.apply(&action(json!({
            "type": "chat/delta", "turnId": "t0", "partId": "p0", "content": content,
        }))));
        text.push_str(&content);
    }
    let active = state.to_wire().active_turn.expect("the turn");
    let [ResponsePart::Markdown(part)] = active.response_parts.as_slice() else {
        panic!("one markdown part");
    };
    assert_eq!(part.content, text);
}
