// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The wire state of a chat channel. Mirrors
//! `ahp::reducers::apply_action_to_chat`.

use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use ahp_types::actions::{
    ChatInputAnswerChangedAction, ChatInputCompletedAction, ChatToolCallAuthRequiredAction,
    ChatToolCallAuthResolvedAction, ChatToolCallCompleteAction, ChatToolCallConfirmedAction,
    ChatToolCallContentChangedAction, ChatToolCallDeltaAction, ChatToolCallReadyAction,
    ChatToolCallResultConfirmedAction, ChatTurnStartedAction, StateAction,
};
use ahp_types::common::JsonObject;
use ahp_types::state::{
    ChatInputRequest, ChatInteractivity, ChatOrigin, ErrorResponsePart, InputRequestResponsePart,
    MarkdownResponsePart, Message, PendingMessage, PendingMessageKind, ReasoningResponsePart,
    ResponsePart, SessionStatus, ToolCallAuthRequiredState, ToolCallCancellationReason,
    ToolCallCancelledState, ToolCallCompletedState, ToolCallConfirmationReason,
    ToolCallContributor, ToolCallPendingConfirmationState, ToolCallPendingResultConfirmationState,
    ToolCallResponsePart, ToolCallRunningState, ToolCallState, ToolCallStatus,
    ToolCallStreamingState, ToolInput, Turn, TurnState, UsageInfo,
};
use ahp_types::Uri;
use operation::operation::Operation;
use rpds::{HashTrieMapSync, VectorSync};
use text::text::Text;

use crate::sequence::Sequence;
use crate::WireState;

/// The activity bits of a status; the flags above them are kept.
const STATUS_ACTIVITY_MASK: u32 = (1 << 5) - 1;

#[derive(Clone, Debug)]
pub struct ChatState {
    head: Arc<Head>,
    status: u32,
    activity: Option<Arc<str>>,
    modified_at: Arc<str>,

    /// The settled turns, oldest first: a turn that ends goes last,
    /// and loaded history goes before the first.
    turns: Sequence<Arc<Turn>>,

    turns_next_cursor: Option<Arc<str>>,
    active_turn: Option<ActiveTurn>,
    steering_message: Option<Arc<PendingMessage>>,
    queued_messages: Option<VectorSync<Arc<PendingMessage>>>,
    draft: Option<Arc<Message>>,
}

/// What rarely changes, copied whole when it does.
#[derive(Clone, Debug)]
struct Head {
    resource: Uri,
    title: String,
    origin: Option<ChatOrigin>,
    interactivity: Option<ChatInteractivity>,
    working_directories: Option<Vec<Uri>>,
    meta: Option<JsonObject>,
}

#[derive(Clone, Debug)]
pub struct ActiveTurn {
    id: Arc<str>,
    started_at: Arc<str>,
    message: Arc<Message>,
    usage: Option<Arc<UsageInfo>>,
    parts: VectorSync<Part>,

    /// The first part of each id that `chat/delta` and
    /// `chat/reasoning` can name: a markdown, a reasoning or a tool
    /// call. A part never leaves a turn or changes its id.
    part_ids: HashTrieMapSync<String, usize>,

    /// The first tool call of each id.
    tool_call_ids: HashTrieMapSync<String, usize>,

    /// The input requests without a response, in stream order. They
    /// are few: an id is looked for among them.
    open_inputs: VectorSync<usize>,

    /// How many tool calls wait for the user. With `open_inputs` it
    /// is what the status is derived from, so no action reads all the
    /// parts for it.
    blocking_tool_calls: usize,
}

/// A response part of the active turn.
#[derive(Clone, Debug)]
pub enum Part {
    Markdown {
        id: Arc<str>,
        content: Text,
    },
    Reasoning {
        id: Arc<str>,
        content: Text,
    },
    /// The `partial_input` of a streaming call is held here and not in
    /// the call, where each delta would copy what came before.
    ToolCall {
        tool_call: Arc<ToolCallState>,
        partial_input: Option<Text>,
    },
    /// A part that is set whole: a content reference, a notification,
    /// an input request, an unknown one.
    Other(Arc<ResponsePart>),
}

/// `text` with `delta` after it.
fn appended(text: &Text, delta: &str) -> Text {
    let len = text.byte_count() as u32;
    text.edit(&Operation::insert_in(len, len, delta))
}

impl Part {
    fn of_wire(part: ResponsePart) -> Self {
        match part {
            ResponsePart::Markdown(part) => Part::Markdown {
                id: part.id.into(),
                content: Text::from_string_exact(&part.content),
            },
            ResponsePart::Reasoning(part) => Part::Reasoning {
                id: part.id.into(),
                content: Text::from_string_exact(&part.content),
            },
            ResponsePart::ToolCall(part) => {
                let mut tool_call = part.tool_call;
                let partial_input = match &mut tool_call {
                    ToolCallState::Streaming(streaming) => {
                        streaming.partial_input.take().map(Text::from_string_exact)
                    }
                    _ => None,
                };
                Part::ToolCall {
                    tool_call: Arc::new(tool_call),
                    partial_input,
                }
            }
            other => Part::Other(Arc::new(other)),
        }
    }

    pub fn to_wire(&self) -> ResponsePart {
        match self {
            Part::Markdown { id, content } => ResponsePart::Markdown(MarkdownResponsePart {
                id: id.to_string(),
                content: content.to_string(),
            }),
            Part::Reasoning { id, content } => ResponsePart::Reasoning(ReasoningResponsePart {
                id: id.to_string(),
                content: content.to_string(),
            }),
            Part::ToolCall {
                tool_call,
                partial_input,
            } => {
                let mut tool_call = (**tool_call).clone();
                if let ToolCallState::Streaming(streaming) = &mut tool_call {
                    streaming.partial_input = partial_input.as_ref().map(Text::to_string);
                }
                ResponsePart::ToolCall(Box::new(ToolCallResponsePart { tool_call }))
            }
            Part::Other(part) => (**part).clone(),
        }
    }

    /// The part as a turn that ended keeps it: a tool call that did
    /// not finish is cancelled as skipped.
    fn settled(&self) -> ResponsePart {
        let Part::ToolCall { tool_call, .. } = self else {
            return self.to_wire();
        };
        let invocation_message = match &**tool_call {
            ToolCallState::Completed(_) | ToolCallState::Cancelled(_) => return self.to_wire(),
            ToolCallState::Streaming(s) => s.invocation_message.clone().unwrap_or_default(),
            ToolCallState::PendingConfirmation(s) => s.invocation_message.clone(),
            ToolCallState::Running(s) => s.invocation_message.clone(),
            ToolCallState::AuthRequired(s) => s.invocation_message.clone(),
            ToolCallState::PendingResultConfirmation(s) => s.invocation_message.clone(),
            ToolCallState::Unknown(_) => Default::default(),
        };
        let base = tool_call_base(tool_call);
        ResponsePart::ToolCall(Box::new(ToolCallResponsePart {
            tool_call: ToolCallState::Cancelled(ToolCallCancelledState {
                tool_call_id: base.tool_call_id,
                tool_name: base.tool_name,
                display_name: base.display_name,
                intention: base.intention,
                tool_input: base.tool_input,
                contributor: base.contributor,
                meta: base.meta,
                invocation_message,
                reason: ToolCallCancellationReason::Skipped,
                reason_message: None,
                user_suggestion: None,
                selected_option: None,
            }),
        }))
    }
}

impl ActiveTurn {
    fn new(
        id: Arc<str>,
        started_at: Arc<str>,
        message: Arc<Message>,
        usage: Option<Arc<UsageInfo>>,
    ) -> Self {
        Self {
            id,
            started_at,
            message,
            usage,
            parts: VectorSync::new_sync(),
            part_ids: HashTrieMapSync::new_sync(),
            tool_call_ids: HashTrieMapSync::new_sync(),
            open_inputs: VectorSync::new_sync(),
            blocking_tool_calls: 0,
        }
    }

    fn of_wire(wire: ahp_types::state::ActiveTurn) -> Self {
        let mut turn = Self::new(
            wire.id.into(),
            wire.started_at.into(),
            Arc::new(wire.message),
            wire.usage.map(Arc::new),
        );
        for part in wire.response_parts {
            turn.push(Part::of_wire(part));
        }
        turn
    }

    fn to_wire(&self) -> ahp_types::state::ActiveTurn {
        ahp_types::state::ActiveTurn {
            id: self.id.to_string(),
            started_at: self.started_at.to_string(),
            message: (*self.message).clone(),
            response_parts: self.parts.iter().map(Part::to_wire).collect(),
            usage: self.usage.as_deref().cloned(),
        }
    }

    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn started_at(&self) -> &str {
        &self.started_at
    }

    pub fn message(&self) -> &Message {
        &self.message
    }

    pub fn usage(&self) -> Option<&UsageInfo> {
        self.usage.as_deref()
    }

    pub fn parts(&self) -> impl Iterator<Item = &Part> + '_ {
        self.parts.iter()
    }

    pub fn part(&self, index: usize) -> Option<&Part> {
        self.parts.get(index)
    }

    pub fn part_count(&self) -> usize {
        self.parts.len()
    }

    /// The input requests that wait for a response, in stream order.
    pub fn input_requests(&self) -> impl Iterator<Item = &ChatInputRequest> + '_ {
        self.open_inputs
            .iter()
            .filter_map(|at| match self.parts.get(*at)? {
                Part::Other(part) => match &**part {
                    ResponsePart::InputRequest(input) => Some(&input.request),
                    _ => None,
                },
                _ => None,
            })
    }

    fn push(&mut self, part: Part) {
        let at = self.parts.len();
        match &part {
            Part::Markdown { id, .. } | Part::Reasoning { id, .. } => {
                if !self.part_ids.contains_key(&**id) {
                    self.part_ids.insert_mut(id.to_string(), at);
                }
            }
            Part::ToolCall { tool_call, .. } => {
                let id = tool_call_id(tool_call);
                if !self.part_ids.contains_key(id) {
                    self.part_ids.insert_mut(id.to_owned(), at);
                }
                if !self.tool_call_ids.contains_key(id) {
                    self.tool_call_ids.insert_mut(id.to_owned(), at);
                }
                if blocks(tool_call) {
                    self.blocking_tool_calls += 1;
                }
            }
            Part::Other(other) => {
                if let ResponsePart::InputRequest(input) = &**other {
                    if input.response.is_none() {
                        self.open_inputs.push_back_mut(at);
                    }
                }
            }
        }
        self.parts.push_back_mut(part);
    }

    /// The first input request of this id that has no response.
    fn open_input(&mut self, id: &str) -> Option<(usize, &mut InputRequestResponsePart)> {
        let at = self.open_inputs.iter().copied().find(|at| {
            matches!(
                self.parts.get(*at),
                Some(Part::Other(part)) if matches!(
                    &**part,
                    ResponsePart::InputRequest(input) if input.request.id == id
                )
            )
        })?;
        let Part::Other(part) = self.parts.get_mut(at)? else {
            return None;
        };
        match Arc::make_mut(part) {
            ResponsePart::InputRequest(input) => Some((at, input)),
            _ => None,
        }
    }

    /// The request at `at` got its response.
    fn close_input(&mut self, at: usize) {
        self.open_inputs = self
            .open_inputs
            .iter()
            .copied()
            .filter(|open| *open != at)
            .collect();
    }
}

struct ToolCallBase {
    tool_call_id: String,
    tool_name: String,
    display_name: String,
    intention: Option<String>,
    tool_input: Option<ToolInput>,
    contributor: Option<ToolCallContributor>,
    meta: Option<JsonObject>,
}

fn tool_call_base(tool_call: &ToolCallState) -> ToolCallBase {
    macro_rules! base {
        ($s:expr, $tool_input:expr) => {
            ToolCallBase {
                tool_call_id: $s.tool_call_id.clone(),
                tool_name: $s.tool_name.clone(),
                display_name: $s.display_name.clone(),
                intention: $s.intention.clone(),
                tool_input: $tool_input,
                contributor: $s.contributor.clone(),
                meta: $s.meta.clone(),
            }
        };
    }
    match tool_call {
        ToolCallState::Streaming(s) => base!(s, None),
        ToolCallState::PendingConfirmation(s) => base!(s, s.tool_input.clone()),
        ToolCallState::Running(s) => base!(s, s.tool_input.clone()),
        ToolCallState::AuthRequired(s) => base!(s, s.tool_input.clone()),
        ToolCallState::PendingResultConfirmation(s) => base!(s, s.tool_input.clone()),
        ToolCallState::Completed(s) => base!(s, s.tool_input.clone()),
        ToolCallState::Cancelled(s) => base!(s, s.tool_input.clone()),
        ToolCallState::Unknown(_) => ToolCallBase {
            tool_call_id: String::new(),
            tool_name: String::new(),
            display_name: String::new(),
            intention: None,
            tool_input: None,
            contributor: None,
            meta: None,
        },
    }
}

/// An unknown call has no id to read; the reference names it by the
/// empty string.
fn tool_call_id(tool_call: &ToolCallState) -> &str {
    match tool_call {
        ToolCallState::Streaming(s) => &s.tool_call_id,
        ToolCallState::PendingConfirmation(s) => &s.tool_call_id,
        ToolCallState::Running(s) => &s.tool_call_id,
        ToolCallState::AuthRequired(s) => &s.tool_call_id,
        ToolCallState::PendingResultConfirmation(s) => &s.tool_call_id,
        ToolCallState::Completed(s) => &s.tool_call_id,
        ToolCallState::Cancelled(s) => &s.tool_call_id,
        ToolCallState::Unknown(_) => "",
    }
}

/// Whether the call waits for the user.
fn blocks(tool_call: &ToolCallState) -> bool {
    matches!(
        tool_call,
        ToolCallState::PendingConfirmation(_)
            | ToolCallState::PendingResultConfirmation(_)
            | ToolCallState::AuthRequired(_)
    )
}

/// What stands in a call's place while its next state is made of it.
fn no_tool_call() -> ToolCallState {
    ToolCallState::Cancelled(ToolCallCancelledState {
        tool_call_id: String::new(),
        tool_name: String::new(),
        display_name: String::new(),
        intention: None,
        tool_input: None,
        contributor: None,
        meta: None,
        invocation_message: Default::default(),
        reason: ToolCallCancellationReason::Skipped,
        reason_message: None,
        user_suggestion: None,
        selected_option: None,
    })
}

/// A client contributor is replaced only by the same client; any
/// other is replaced by anything but a client.
fn refine_contributor(
    current: Option<ToolCallContributor>,
    next: Option<ToolCallContributor>,
) -> Option<ToolCallContributor> {
    let Some(next) = next else {
        return current;
    };
    if let Some(ToolCallContributor::Client(current_client)) = current.as_ref() {
        if let ToolCallContributor::Client(next_client) = &next {
            if next_client.client_id == current_client.client_id {
                return Some(next);
            }
        }
        return current;
    }
    if matches!(next, ToolCallContributor::Client(_)) {
        return current;
    }
    Some(next)
}

fn ready(tc: ToolCallState, a: &ChatToolCallReadyAction) -> ToolCallState {
    let mut base = tool_call_base(&tc);
    base.intention = a.intention.clone().or(base.intention);
    base.tool_input = a.tool_input.clone().or(base.tool_input);
    base.contributor = refine_contributor(base.contributor, a.contributor.clone());
    let meta = a.meta.clone().or(base.meta);
    let pending = match tc {
        ToolCallState::PendingConfirmation(pending) => Some(pending),
        ToolCallState::Streaming(_) | ToolCallState::Running(_) => None,
        other => return other,
    };
    let Some(confirmed) = a.confirmed.clone() else {
        // What a second `ready` leaves out stays as the first had it.
        let pending = pending.as_ref();
        return ToolCallState::PendingConfirmation(ToolCallPendingConfirmationState {
            tool_call_id: base.tool_call_id,
            tool_name: base.tool_name,
            display_name: base.display_name,
            intention: base.intention,
            tool_input: base.tool_input,
            contributor: base.contributor,
            meta,
            invocation_message: a.invocation_message.clone(),
            confirmation_title: a
                .confirmation_title
                .clone()
                .or_else(|| pending.and_then(|p| p.confirmation_title.clone())),
            risk_assessment: a
                .risk_assessment
                .clone()
                .or_else(|| pending.and_then(|p| p.risk_assessment.clone())),
            edits: a
                .edits
                .clone()
                .or_else(|| pending.and_then(|p| p.edits.clone())),
            editable: a.editable.or_else(|| pending.and_then(|p| p.editable)),
            options: a
                .options
                .clone()
                .or_else(|| pending.and_then(|p| p.options.clone())),
        });
    };
    ToolCallState::Running(ToolCallRunningState {
        tool_call_id: base.tool_call_id,
        tool_name: base.tool_name,
        display_name: base.display_name,
        intention: base.intention,
        tool_input: base.tool_input,
        contributor: base.contributor,
        meta,
        invocation_message: a.invocation_message.clone(),
        confirmed,
        selected_option: None,
        content: None,
    })
}

fn confirmed(tc: ToolCallState, a: &ChatToolCallConfirmedAction) -> ToolCallState {
    let ToolCallState::PendingConfirmation(s) = tc else {
        return tc;
    };
    let selected_option = match (&s.options, &a.selected_option_id) {
        (Some(options), Some(id)) => options.iter().find(|option| option.id == *id).cloned(),
        _ => None,
    };
    let meta = a.meta.clone().or(s.meta);
    if !a.approved {
        return ToolCallState::Cancelled(ToolCallCancelledState {
            tool_call_id: s.tool_call_id,
            tool_name: s.tool_name,
            display_name: s.display_name,
            intention: s.intention,
            tool_input: s.tool_input,
            contributor: s.contributor,
            meta,
            invocation_message: s.invocation_message,
            reason: a.reason.unwrap_or(ToolCallCancellationReason::Denied),
            reason_message: a.reason_message.clone(),
            user_suggestion: a.user_suggestion.clone(),
            selected_option,
        });
    }
    // An edited input replaces an inline one only.
    let tool_input = match (a.edited_tool_input.clone(), s.tool_input) {
        (Some(edited), Some(ToolInput::Inline(_))) => Some(ToolInput::Inline(edited)),
        (_, tool_input) => tool_input,
    };
    ToolCallState::Running(ToolCallRunningState {
        tool_call_id: s.tool_call_id,
        tool_name: s.tool_name,
        display_name: s.display_name,
        intention: s.intention,
        tool_input,
        contributor: s.contributor,
        meta,
        invocation_message: s.invocation_message,
        confirmed: a
            .confirmed
            .clone()
            .unwrap_or(ToolCallConfirmationReason::NotNeeded),
        selected_option,
        content: None,
    })
}

fn complete(tc: ToolCallState, a: &ChatToolCallCompleteAction) -> ToolCallState {
    let base = tool_call_base(&tc);
    let meta = a.meta.clone().or(base.meta);
    let (invocation_message, tool_input, confirmed, selected_option, content, from_auth_required) =
        match tc {
            ToolCallState::Running(s) => (
                s.invocation_message,
                s.tool_input,
                s.confirmed,
                s.selected_option,
                None,
                false,
            ),
            ToolCallState::PendingConfirmation(s) => (
                s.invocation_message,
                s.tool_input,
                ToolCallConfirmationReason::NotNeeded,
                None,
                None,
                false,
            ),
            // A call that waits for auth can only fail: a failed
            // completion cancels it, a successful one is ignored. It
            // keeps the content it had unless the result brings its
            // own, and never waits for a result confirmation.
            ToolCallState::AuthRequired(s) => {
                if a.result.success {
                    return ToolCallState::AuthRequired(s);
                }
                (
                    s.invocation_message,
                    s.tool_input,
                    s.confirmed,
                    s.selected_option,
                    s.content,
                    true,
                )
            }
            other => return other,
        };
    let content = a.result.content.clone().or(content);
    if a.requires_result_confirmation.unwrap_or(false) && !from_auth_required {
        ToolCallState::PendingResultConfirmation(ToolCallPendingResultConfirmationState {
            tool_call_id: base.tool_call_id,
            tool_name: base.tool_name,
            display_name: base.display_name,
            intention: base.intention,
            tool_input,
            contributor: base.contributor,
            meta,
            invocation_message,
            success: a.result.success,
            past_tense_message: a.result.past_tense_message.clone(),
            content,
            structured_content: a.result.structured_content.clone(),
            error: a.result.error.clone(),
            confirmed,
            selected_option,
        })
    } else {
        ToolCallState::Completed(ToolCallCompletedState {
            tool_call_id: base.tool_call_id,
            tool_name: base.tool_name,
            display_name: base.display_name,
            intention: base.intention,
            tool_input,
            contributor: base.contributor,
            meta,
            invocation_message,
            success: a.result.success,
            past_tense_message: a.result.past_tense_message.clone(),
            content,
            structured_content: a.result.structured_content.clone(),
            error: a.result.error.clone(),
            confirmed,
            selected_option,
        })
    }
}

fn result_confirmed(tc: ToolCallState, a: &ChatToolCallResultConfirmedAction) -> ToolCallState {
    let ToolCallState::PendingResultConfirmation(s) = tc else {
        return tc;
    };
    let meta = a.meta.clone().or(s.meta);
    if a.approved {
        ToolCallState::Completed(ToolCallCompletedState {
            tool_call_id: s.tool_call_id,
            tool_name: s.tool_name,
            display_name: s.display_name,
            intention: s.intention,
            tool_input: s.tool_input,
            contributor: s.contributor,
            meta,
            invocation_message: s.invocation_message,
            success: s.success,
            past_tense_message: s.past_tense_message,
            content: s.content,
            structured_content: s.structured_content,
            error: s.error,
            confirmed: s.confirmed,
            selected_option: s.selected_option,
        })
    } else {
        ToolCallState::Cancelled(ToolCallCancelledState {
            tool_call_id: s.tool_call_id,
            tool_name: s.tool_name,
            display_name: s.display_name,
            intention: s.intention,
            tool_input: s.tool_input,
            contributor: s.contributor,
            meta,
            invocation_message: s.invocation_message,
            reason: ToolCallCancellationReason::ResultDenied,
            reason_message: None,
            user_suggestion: None,
            selected_option: s.selected_option,
        })
    }
}

fn content_changed(tc: ToolCallState, a: &ChatToolCallContentChangedAction) -> ToolCallState {
    match tc {
        ToolCallState::Running(mut s) => {
            if let Some(meta) = &a.meta {
                s.meta = Some(meta.clone());
            }
            s.content = Some(a.content.clone());
            ToolCallState::Running(s)
        }
        other => other,
    }
}

/// Only a call of an MCP server can wait for auth.
fn auth_required(tc: ToolCallState, a: &ChatToolCallAuthRequiredAction) -> ToolCallState {
    match tc {
        ToolCallState::Running(s) if matches!(s.contributor, Some(ToolCallContributor::Mcp(_))) => {
            ToolCallState::AuthRequired(Box::new(ToolCallAuthRequiredState {
                tool_call_id: s.tool_call_id,
                tool_name: s.tool_name,
                display_name: s.display_name,
                intention: s.intention,
                tool_input: s.tool_input,
                contributor: s.contributor,
                meta: a.meta.clone().or(s.meta),
                invocation_message: s.invocation_message,
                confirmed: s.confirmed,
                selected_option: s.selected_option,
                status: ToolCallStatus::AuthRequired,
                auth: a.auth.clone(),
                content: s.content,
            }))
        }
        other => other,
    }
}

fn auth_resolved(tc: ToolCallState, a: &ChatToolCallAuthResolvedAction) -> ToolCallState {
    match tc {
        ToolCallState::AuthRequired(s) => ToolCallState::Running(ToolCallRunningState {
            tool_call_id: s.tool_call_id,
            tool_name: s.tool_name,
            display_name: s.display_name,
            intention: s.intention,
            tool_input: s.tool_input,
            contributor: s.contributor,
            meta: a.meta.clone().or(s.meta),
            invocation_message: s.invocation_message,
            confirmed: s.confirmed,
            selected_option: s.selected_option,
            content: s.content,
        }),
        other => other,
    }
}

/// The timestamp `duration` milliseconds after `timestamp`, or none
/// when it is no RFC 3339 timestamp or the sum is out of range.
fn add_milliseconds(timestamp: &str, duration: i64) -> Option<String> {
    let start: jiff::Timestamp = timestamp.parse().ok()?;
    let end = start
        .checked_add(jiff::SignedDuration::from_millis(duration))
        .ok()?;
    Some(format!("{end:.3}"))
}

impl ChatState {
    pub fn resource(&self) -> &Uri {
        &self.head.resource
    }

    pub fn title(&self) -> &str {
        &self.head.title
    }

    /// The bits of `SessionStatus`.
    pub fn status(&self) -> u32 {
        self.status
    }

    pub fn activity(&self) -> Option<&str> {
        self.activity.as_deref()
    }

    pub fn modified_at(&self) -> &str {
        &self.modified_at
    }

    pub fn origin(&self) -> Option<&ChatOrigin> {
        self.head.origin.as_ref()
    }

    pub fn interactivity(&self) -> Option<&ChatInteractivity> {
        self.head.interactivity.as_ref()
    }

    pub fn working_directories(&self) -> Option<&[Uri]> {
        self.head.working_directories.as_deref()
    }

    pub fn meta(&self) -> Option<&JsonObject> {
        self.head.meta.as_ref()
    }

    /// The settled turns, oldest first.
    pub fn turns(&self) -> impl Iterator<Item = &Turn> + '_ {
        self.turns.iter().map(|turn| &**turn)
    }

    pub fn turn(&self, index: usize) -> Option<&Turn> {
        self.turns.get(index).map(|turn| &**turn)
    }

    pub fn turn_count(&self) -> usize {
        self.turns.len()
    }

    pub fn turns_next_cursor(&self) -> Option<&str> {
        self.turns_next_cursor.as_deref()
    }

    pub fn active_turn(&self) -> Option<&ActiveTurn> {
        self.active_turn.as_ref()
    }

    pub fn steering_message(&self) -> Option<&PendingMessage> {
        self.steering_message.as_deref()
    }

    pub fn queued_messages(&self) -> impl Iterator<Item = &PendingMessage> + '_ {
        self.queued_messages
            .iter()
            .flat_map(|list| list.iter().map(|message| &**message))
    }

    pub fn draft(&self) -> Option<&Message> {
        self.draft.as_deref()
    }

    /// The input requests of the active turn that wait for a
    /// response, in stream order.
    pub fn input_requests(&self) -> impl Iterator<Item = &ChatInputRequest> + '_ {
        self.active_turn.iter().flat_map(ActiveTurn::input_requests)
    }

    fn head_mut(&mut self) -> &mut Head {
        Arc::make_mut(&mut self.head)
    }

    fn active_mut(&mut self, turn_id: &str) -> Option<&mut ActiveTurn> {
        self.active_turn
            .as_mut()
            .filter(|active| *active.id == *turn_id)
    }

    /// The status with the activity the state has now, or `terminal`
    /// where a turn ended in it. The flags are kept.
    fn summary_status(&self, terminal: Option<SessionStatus>) -> u32 {
        let activity = match (terminal, &self.active_turn) {
            (Some(terminal), _) => terminal,
            (None, Some(active))
                if !active.open_inputs.is_empty() || active.blocking_tool_calls > 0 =>
            {
                SessionStatus::InputNeeded
            }
            (None, Some(_)) => SessionStatus::InProgress,
            (None, None) => SessionStatus::Idle,
        };
        (self.status & !STATUS_ACTIVITY_MASK) | activity.bits()
    }

    fn turn_started(&mut self, a: &ChatTurnStartedAction) -> bool {
        // A turn that was active is dropped, not settled.
        self.active_turn = Some(ActiveTurn::new(
            a.turn_id.as_str().into(),
            a.started_at.as_str().into(),
            Arc::new(a.message.clone()),
            None,
        ));
        self.status = self.summary_status(None) & !SessionStatus::IsRead.bits();
        self.modified_at = a.started_at.as_str().into();
        if let Some(id) = &a.queued_message_id {
            if self.steering_message.as_ref().map(|m| &m.id) == Some(id) {
                self.steering_message = None;
            }
            if let Some(list) = &self.queued_messages {
                self.queued_messages = retain_queued(list, id);
            }
        }
        true
    }

    fn end_turn(
        &mut self,
        turn_id: &str,
        duration: i64,
        state: TurnState,
        terminal: Option<SessionStatus>,
        error: Option<&ErrorResponsePart>,
    ) -> bool {
        let Some(active) = self.active_mut(turn_id) else {
            return false;
        };
        let duration = duration.max(0);
        // A start that is no timestamp makes the action invalid; the
        // turn stays active.
        let Some(modified_at) = add_milliseconds(&active.started_at, duration) else {
            return false;
        };
        let Some(active) = self.active_turn.take() else {
            return false;
        };
        let mut response_parts: Vec<ResponsePart> =
            active.parts.iter().map(Part::settled).collect();
        if let Some(error) = error {
            response_parts.push(ResponsePart::Error(error.clone()));
        }
        self.turns.push(Arc::new(Turn {
            id: active.id.to_string(),
            started_at: Some(active.started_at.to_string()),
            duration: Some(duration),
            message: Arc::unwrap_or_clone(active.message),
            response_parts,
            usage: active.usage.map(Arc::unwrap_or_clone),
            state,
        }));
        self.modified_at = modified_at.into();
        self.status = self.summary_status(terminal);
        true
    }

    /// The last turn becomes active again, if it stopped at an error
    /// that can be resumed.
    fn turn_resume(&mut self, turn_id: &str) -> bool {
        if self.active_turn.is_some() {
            return false;
        }
        let Some(turn) = self.turns.last() else {
            return false;
        };
        if turn.id != turn_id || turn.state != TurnState::Error {
            return false;
        }
        let Some(ResponsePart::Error(error)) = turn.response_parts.last() else {
            return false;
        };
        if error.resumable != Some(true) {
            return false;
        }
        let turn = (**turn).clone();
        self.turns.truncate(self.turns.len() - 1);
        self.active_turn = Some(ActiveTurn::of_wire(ahp_types::state::ActiveTurn {
            id: turn.id,
            started_at: turn
                .started_at
                .unwrap_or_else(|| self.modified_at.to_string()),
            message: turn.message,
            response_parts: turn.response_parts,
            usage: turn.usage,
        }));
        self.status = self.summary_status(None) & !SessionStatus::IsRead.bits();
        true
    }

    fn truncated(&mut self, turn_id: Option<&str>) -> bool {
        match turn_id {
            None => {
                self.turns = Sequence::new();
                self.turns_next_cursor = None;
            }
            Some(id) => {
                let Some(at) = self.turns.position(|turn| turn.id == id) else {
                    return false;
                };
                self.turns.truncate(at + 1);
            }
        }
        self.active_turn = None;
        self.status = self.summary_status(None);
        true
    }

    /// Older turns go before the ones held; a turn whose id is held
    /// already is left out.
    fn turns_loaded(&mut self, turns: &[Turn], turns_next_cursor: Option<&str>) {
        let held: HashSet<&str> = self.turns.iter().map(|turn| turn.id.as_str()).collect();
        let older: Vec<Arc<Turn>> = turns
            .iter()
            .filter(|turn| !held.contains(turn.id.as_str()))
            .cloned()
            .map(Arc::new)
            .collect();
        self.turns.prepend(older);
        self.turns_next_cursor = turns_next_cursor.map(Arc::from);
    }

    fn response_part(&mut self, turn_id: &str, part: &ResponsePart) -> bool {
        let Some(active) = self.active_mut(turn_id) else {
            return false;
        };
        // An error ends a turn (`chat/error`); it is no part to add.
        if matches!(part, ResponsePart::Error(_)) {
            return false;
        }
        // The status is not derived anew here, as in the reference:
        // a part that waits for the user shows in it with the next
        // action that derives it.
        active.push(Part::of_wire(part.clone()));
        true
    }

    /// Append to the markdown or the reasoning the id names. The
    /// reference answers applied for any part the id names, also one
    /// of another kind, which it leaves as it is.
    fn delta(&mut self, turn_id: &str, part_id: &str, content: &str, reasoning: bool) -> bool {
        let Some(active) = self.active_mut(turn_id) else {
            return false;
        };
        let Some(at) = active.part_ids.get(part_id).copied() else {
            return false;
        };
        match active.parts.get(at) {
            Some(Part::Markdown { .. }) if !reasoning => {}
            Some(Part::Reasoning { .. }) if reasoning => {}
            Some(_) => return true,
            None => return false,
        }
        if let Some(Part::Markdown { content: text, .. } | Part::Reasoning { content: text, .. }) =
            active.parts.get_mut(at)
        {
            *text = appended(text, content);
        }
        true
    }

    fn tool_call_delta(&mut self, a: &ChatToolCallDeltaAction) -> bool {
        let Some(active) = self.active_mut(&a.turn_id) else {
            return false;
        };
        let Some(at) = active.tool_call_ids.get(&a.tool_call_id).copied() else {
            return false;
        };
        match active.parts.get(at) {
            Some(Part::ToolCall { tool_call, .. })
                if matches!(**tool_call, ToolCallState::Streaming(_)) => {}
            Some(_) => return true,
            None => return false,
        }
        let Some(Part::ToolCall {
            tool_call,
            partial_input,
        }) = active.parts.get_mut(at)
        else {
            return false;
        };
        if let Some(content) = &a.content {
            *partial_input = Some(appended(
                partial_input.as_ref().unwrap_or(&Text::default()),
                content,
            ));
        }
        if a.meta.is_some() || a.invocation_message.is_some() {
            if let ToolCallState::Streaming(streaming) = Arc::make_mut(tool_call) {
                if let Some(meta) = &a.meta {
                    streaming.meta = Some(meta.clone());
                }
                if let Some(invocation_message) = &a.invocation_message {
                    streaming.invocation_message = Some(invocation_message.clone());
                }
            }
        }
        true
    }

    /// Give the first tool call of this id its next state. The
    /// reference answers applied for any call the id names, also one
    /// that `next` leaves as it is, and derives the status anew for
    /// the actions that can make a call wait or stop waiting.
    fn update_tool_call(
        &mut self,
        turn_id: &str,
        tool_call_id: &str,
        next: impl FnOnce(ToolCallState) -> ToolCallState,
    ) -> bool {
        let Some(active) = self.active_mut(turn_id) else {
            return false;
        };
        let Some(at) = active.tool_call_ids.get(tool_call_id).copied() else {
            return false;
        };
        let Some(Part::ToolCall {
            tool_call,
            partial_input,
        }) = active.parts.get_mut(at)
        else {
            return false;
        };
        let blocked = blocks(tool_call);
        let tool_call = Arc::make_mut(tool_call);
        *tool_call = next(std::mem::replace(tool_call, no_tool_call()));
        if !matches!(tool_call, ToolCallState::Streaming(_)) {
            *partial_input = None;
        }
        match (blocked, blocks(tool_call)) {
            (false, true) => active.blocking_tool_calls += 1,
            (true, false) => active.blocking_tool_calls -= 1,
            _ => {}
        }
        true
    }

    fn refresh_status(&mut self) {
        self.status = self.summary_status(None);
    }

    /// A request of an id that waits already replaces it and keeps
    /// its answers unless it brings its own; any other is a new part.
    fn input_requested(&mut self, request: &ChatInputRequest) -> bool {
        let Some(active) = self.active_turn.as_mut() else {
            return false;
        };
        match active.open_input(&request.id) {
            Some((_, existing)) => {
                let answers = request
                    .answers
                    .clone()
                    .or_else(|| existing.request.answers.take());
                existing.request = request.clone();
                existing.request.answers = answers;
            }
            None => active.push(Part::Other(Arc::new(ResponsePart::InputRequest(
                InputRequestResponsePart {
                    request: request.clone(),
                    response: None,
                },
            )))),
        }
        self.status = self.summary_status(None) & !SessionStatus::IsRead.bits();
        true
    }

    fn input_answer_changed(&mut self, a: &ChatInputAnswerChangedAction) -> bool {
        let Some(active) = self.active_turn.as_mut() else {
            return false;
        };
        let Some((_, input)) = active.open_input(&a.request_id) else {
            return false;
        };
        let answers = input.request.answers.get_or_insert_with(HashMap::new);
        match &a.answer {
            None => {
                answers.remove(&a.question_id);
            }
            Some(answer) => {
                answers.insert(a.question_id.clone(), answer.clone());
            }
        }
        if answers.is_empty() {
            input.request.answers = None;
        }
        true
    }

    fn input_completed(&mut self, a: &ChatInputCompletedAction) -> bool {
        let Some(active) = self.active_turn.as_mut() else {
            return false;
        };
        let Some((at, input)) = active.open_input(&a.request_id) else {
            return false;
        };
        let mut answers = input.request.answers.take().unwrap_or_default();
        if let Some(submitted) = &a.answers {
            for (question, answer) in submitted {
                answers.insert(question.clone(), answer.clone());
            }
        }
        input.request.answers = (!answers.is_empty()).then_some(answers);
        input.response = Some(a.response);
        active.close_input(at);
        self.refresh_status();
        true
    }

    fn pending_message_set(&mut self, kind: &PendingMessageKind, entry: PendingMessage) {
        let entry = Arc::new(entry);
        match kind {
            PendingMessageKind::Steering => self.steering_message = Some(entry),
            PendingMessageKind::Queued => {
                let list = self
                    .queued_messages
                    .get_or_insert_with(VectorSync::new_sync);
                match list.iter().position(|message| message.id == entry.id) {
                    Some(at) => {
                        list.set_mut(at, entry);
                    }
                    None => list.push_back_mut(entry),
                }
            }
        }
    }

    fn pending_message_removed(&mut self, kind: &PendingMessageKind, id: &str) -> bool {
        match kind {
            PendingMessageKind::Steering => {
                if !self.steering_message.as_ref().is_some_and(|m| m.id == id) {
                    return false;
                }
                self.steering_message = None;
                true
            }
            PendingMessageKind::Queued => {
                let Some(list) = &self.queued_messages else {
                    return false;
                };
                if !list.iter().any(|message| message.id == id) {
                    return false;
                }
                self.queued_messages = retain_queued(list, id);
                true
            }
        }
    }

    /// The messages the order names, in that order, then the rest by
    /// id. Of two messages of one id the later is kept.
    fn queued_messages_reordered(&mut self, order: &[String]) -> bool {
        let Some(list) = &self.queued_messages else {
            return false;
        };
        let mut by_id: HashMap<&str, &Arc<PendingMessage>> = list
            .iter()
            .map(|message| (message.id.as_str(), message))
            .collect();
        let mut reordered: Vec<&Arc<PendingMessage>> = Vec::with_capacity(by_id.len());
        let mut seen: HashSet<&str> = HashSet::new();
        for id in order {
            if let Some(message) = by_id.remove(id.as_str()) {
                if seen.insert(id) {
                    reordered.push(message);
                }
            }
        }
        let mut rest: Vec<&Arc<PendingMessage>> = by_id.into_values().collect();
        rest.sort_by(|a, b| a.id.cmp(&b.id));
        reordered.extend(rest);
        self.queued_messages = Some(reordered.into_iter().cloned().collect());
        true
    }
}

/// The queue without the messages of this id; no queue when none is
/// left.
fn retain_queued(
    list: &VectorSync<Arc<PendingMessage>>,
    id: &str,
) -> Option<VectorSync<Arc<PendingMessage>>> {
    let kept: VectorSync<Arc<PendingMessage>> = list
        .iter()
        .filter(|message| message.id != id)
        .cloned()
        .collect();
    (!kept.is_empty()).then_some(kept)
}

impl WireState for ChatState {
    type Wire = ahp_types::state::ChatState;

    fn of_wire(wire: Self::Wire) -> Self {
        Self {
            head: Arc::new(Head {
                resource: wire.resource,
                title: wire.title,
                origin: wire.origin,
                interactivity: wire.interactivity,
                working_directories: wire.working_directories,
                meta: wire.meta,
            }),
            status: wire.status,
            activity: wire.activity.map(Arc::from),
            modified_at: wire.modified_at.into(),
            turns: wire.turns.into_iter().map(Arc::new).collect(),
            turns_next_cursor: wire.turns_next_cursor.map(Arc::from),
            active_turn: wire.active_turn.map(ActiveTurn::of_wire),
            steering_message: wire.steering_message.map(Arc::new),
            queued_messages: wire
                .queued_messages
                .map(|list| list.into_iter().map(Arc::new).collect()),
            draft: wire.draft.map(Arc::new),
        }
    }

    fn to_wire(&self) -> Self::Wire {
        ahp_types::state::ChatState {
            resource: self.head.resource.clone(),
            title: self.head.title.clone(),
            status: self.status,
            activity: self.activity.as_deref().map(str::to_owned),
            modified_at: self.modified_at.to_string(),
            origin: self.head.origin.clone(),
            interactivity: self.head.interactivity,
            working_directories: self.head.working_directories.clone(),
            turns: self.turns().cloned().collect(),
            turns_next_cursor: self.turns_next_cursor.as_deref().map(str::to_owned),
            active_turn: self.active_turn.as_ref().map(ActiveTurn::to_wire),
            steering_message: self.steering_message.as_deref().cloned(),
            queued_messages: self
                .queued_messages
                .as_ref()
                .map(|list| list.iter().map(|message| (**message).clone()).collect()),
            draft: self.draft.as_deref().cloned(),
            meta: self.head.meta.clone(),
        }
    }

    fn apply(&mut self, action: &StateAction) -> bool {
        match action {
            StateAction::ChatTurnStarted(a) => self.turn_started(a),
            StateAction::ChatDelta(a) => self.delta(&a.turn_id, &a.part_id, &a.content, false),
            StateAction::ChatReasoning(a) => self.delta(&a.turn_id, &a.part_id, &a.content, true),
            StateAction::ChatResponsePart(a) => self.response_part(&a.turn_id, &a.part),
            StateAction::ChatTurnComplete(a) => {
                self.end_turn(&a.turn_id, a.duration, TurnState::Complete, None, None)
            }
            StateAction::ChatTurnCancelled(a) => {
                self.end_turn(&a.turn_id, a.duration, TurnState::Cancelled, None, None)
            }
            StateAction::ChatError(a) => self.end_turn(
                &a.turn_id,
                a.duration,
                TurnState::Error,
                Some(SessionStatus::Error),
                Some(&a.part),
            ),
            StateAction::ChatTurnResume(a) => self.turn_resume(&a.turn_id),
            StateAction::ChatActivityChanged(a) => {
                self.activity = a.activity.as_deref().map(Arc::from);
                true
            }
            StateAction::ChatWorkingDirectorySet(a) => {
                let held = self.head.working_directories.as_ref();
                if held.is_some_and(|list| list.contains(&a.directory)) {
                    return false;
                }
                self.head_mut()
                    .working_directories
                    .get_or_insert_with(Vec::new)
                    .push(a.directory.clone());
                true
            }
            StateAction::ChatWorkingDirectoryRemoved(a) => {
                let held = self.head.working_directories.as_ref();
                let Some(at) = held.and_then(|list| list.iter().position(|d| *d == a.directory))
                else {
                    return false;
                };
                if let Some(list) = self.head_mut().working_directories.as_mut() {
                    list.remove(at);
                }
                true
            }
            StateAction::ChatToolCallStart(a) => {
                let Some(active) = self.active_mut(&a.turn_id) else {
                    return false;
                };
                active.push(Part::ToolCall {
                    tool_call: Arc::new(ToolCallState::Streaming(ToolCallStreamingState {
                        tool_call_id: a.tool_call_id.clone(),
                        tool_name: a.tool_name.clone(),
                        display_name: a.display_name.clone(),
                        intention: a.intention.clone(),
                        contributor: a.contributor.clone(),
                        meta: a.meta.clone(),
                        partial_input: None,
                        invocation_message: None,
                    })),
                    partial_input: None,
                });
                true
            }
            StateAction::ChatToolCallDelta(a) => self.tool_call_delta(a),
            StateAction::ChatToolCallReady(a) => {
                let applied = self.update_tool_call(&a.turn_id, &a.tool_call_id, |tc| ready(tc, a));
                if applied {
                    self.refresh_status();
                }
                applied
            }
            StateAction::ChatToolCallConfirmed(a) => {
                let applied =
                    self.update_tool_call(&a.turn_id, &a.tool_call_id, |tc| confirmed(tc, a));
                if applied {
                    self.refresh_status();
                }
                applied
            }
            StateAction::ChatToolCallComplete(a) => {
                let applied =
                    self.update_tool_call(&a.turn_id, &a.tool_call_id, |tc| complete(tc, a));
                if applied {
                    self.refresh_status();
                }
                applied
            }
            StateAction::ChatToolCallResultConfirmed(a) => {
                let applied = self
                    .update_tool_call(&a.turn_id, &a.tool_call_id, |tc| result_confirmed(tc, a));
                if applied {
                    self.refresh_status();
                }
                applied
            }
            StateAction::ChatToolCallContentChanged(a) => {
                self.update_tool_call(&a.turn_id, &a.tool_call_id, |tc| content_changed(tc, a))
            }
            StateAction::ChatToolCallAuthRequired(a) => {
                let applied =
                    self.update_tool_call(&a.turn_id, &a.tool_call_id, |tc| auth_required(tc, a));
                if applied {
                    self.refresh_status();
                }
                applied
            }
            StateAction::ChatToolCallAuthResolved(a) => {
                let applied =
                    self.update_tool_call(&a.turn_id, &a.tool_call_id, |tc| auth_resolved(tc, a));
                if applied {
                    self.refresh_status();
                }
                applied
            }
            StateAction::ChatUsage(a) => {
                let Some(active) = self.active_mut(&a.turn_id) else {
                    return false;
                };
                active.usage = Some(Arc::new(a.usage.clone()));
                true
            }
            StateAction::ChatTruncated(a) => self.truncated(a.turn_id.as_deref()),
            StateAction::ChatTurnsLoaded(a) => {
                self.turns_loaded(&a.turns, a.turns_next_cursor.as_deref());
                true
            }
            StateAction::ChatInputRequested(a) => self.input_requested(&a.request),
            StateAction::ChatInputAnswerChanged(a) => self.input_answer_changed(a),
            StateAction::ChatInputCompleted(a) => self.input_completed(a),
            StateAction::ChatPendingMessageSet(a) => {
                self.pending_message_set(
                    &a.kind,
                    PendingMessage {
                        id: a.id.clone(),
                        message: a.message.clone(),
                    },
                );
                true
            }
            StateAction::ChatPendingMessageRemoved(a) => {
                self.pending_message_removed(&a.kind, &a.id)
            }
            StateAction::ChatQueuedMessagesReordered(a) => self.queued_messages_reordered(&a.order),
            StateAction::ChatDraftChanged(a) => {
                self.draft = a.draft.clone().map(Arc::new);
                true
            }
            _ => false,
        }
    }
}

#[cfg(test)]
mod tests;
