// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! The panel over the model: the send road, the mounts, the pages, and
//! the furniture beside the conversation. The fold itself is pinned in
//! `model_tests`; what is tested here is that a MOUNT shows what the
//! model holds, and that the roads a user takes move the model.

use ahp_types::actions::{
    ChatDeltaAction, ChatErrorAction, ChatPendingMessageRemovedAction, ChatPendingMessageSetAction,
    ChatResponsePartAction, ChatToolCallCompleteAction, ChatToolCallConfirmedAction,
    ChatToolCallReadyAction, ChatToolCallStartAction, ChatTurnCancelledAction,
    ChatTurnCompleteAction, ChatTurnStartedAction,
};
use ahp_types::common::StringOrMarkdown;
use ahp_types::state::{
    ErrorInfo, ErrorResponsePart, MarkdownResponsePart, Message, MessageKind,
    MessageOrigin, PendingMessageKind, ResponsePart, ToolCallResult, Turn as WireTurn, TurnState,
};

use super::*;

// ----------------------------------------------------------------------
// The harness.

fn ui() -> &'static UiCtx {
    ::editor::test_document::test_ui()
}

fn panel(store: &mut Store, chat: &str) -> ChatPanel {
    let mut host = ahp_wire::client::HostId::LOCAL;
    store.update::<ahp_wire::client::Servers>(|servers| {
        host = servers.mint(ahp_wire::client::inert());
    });
    // The collection the panel files into — minted here, the way the
    // session ceremony does it; the panel never asks who owns it.
    let chats = imba::store::Id::<crate::chats::Chats>::mint();
    store.put_entity(
        chats,
        crate::chats::Chats::wired(imba::store::Id::mint(), crate::chats::Catalog::noop()),
    );
    let mut panel = ChatPanel::new(
        store,
        ui(),
        host,
        "s",
        chats,
        chat,
        crate::chats::Catalog::noop(),
    );
    panel.state = Link::Ready;
    // The record of the chat channel, standing on an empty chat: what
    // the host does is played with `feed`, `land` and `land_older`.
    channels::subscribed_on::<ChatState>(
        store,
        host,
        &panel.chat.as_channel(),
        ChatState::of_wire(snapshot(chat, Vec::new(), None)),
    );
    panel
}

/// An offer reaches the panel, the way its offer function delivers it.
fn offered(panel: &mut ChatPanel, store: &mut Store, offer: Offer<ChatState>) {
    let mut batch = imba::effect::Batch::new();
    panel.offer(store, ui(), &offer, &mut batch.effects());
}

/// A reconcile reaches the panel, the way its offer function delivers it.
fn reconciled(panel: &mut ChatPanel, store: &mut Store, reconcile: Reconcile<ChatState>) {
    let mut batch = imba::effect::Batch::new();
    panel.reconcile(store, ui(), &reconcile, &mut batch.effects());
}

fn mount(panel: &mut ChatPanel, store: &mut Store) -> ChatViewId {
    let id = ChatViewId::mint();
    let mut batch = imba::effect::Batch::new();
    panel.ensure_view(store, ui(), id, &mut batch.effects());
    id
}

/// The host confirms what was sent and applies `actions`.
fn feed(panel: &mut ChatPanel, store: &mut Store, actions: Vec<StateAction>) {
    let offer = channels::host_applies::<ChatState>(
        store,
        panel.server,
        &panel.chat.as_channel(),
        actions,
    )
    .expect("the record of the chat");
    offered(panel, store, offer);
}

fn send(panel: &mut ChatPanel, store: &mut Store, text: &str) -> bool {
    let mut batch = imba::effect::Batch::new();
    panel.send_text(
        store,
        ui(),
        text.to_owned(),
        None,
        None,
        &mut batch.effects(),
    )
}

fn submit(panel: &mut ChatPanel, store: &mut Store, view: ChatViewId, text: &str) {
    let mut batch = imba::effect::Batch::new();
    panel.submit(
        store,
        ui(),
        view,
        text.to_owned(),
        None,
        None,
        &mut batch.effects(),
    );
}

/// The host answers a reconnect with its state: a reconcile.
fn land(panel: &mut ChatPanel, store: &mut Store, state: ahp_types::state::ChatState) {
    let reconcile = channels::host_replaces_state::<ChatState>(
        store,
        panel.server,
        &panel.chat.as_channel(),
        ChatState::of_wire(state),
    )
    .expect("the record of the chat");
    reconciled(panel, store, reconcile);
}

/// The page behind the cursor arrives, as the action it is.
fn land_older(panel: &mut ChatPanel, store: &mut Store, page: ahp_wire::client::TurnsPage) {
    feed(
        panel,
        store,
        vec![StateAction::ChatTurnsLoaded(
            ahp_types::actions::ChatTurnsLoadedAction {
                turns: page.turns,
                turns_next_cursor: page.next_cursor,
            },
        )],
    );
}

/// Is the loader at the top of a mount armed: does it take an
/// activation?
fn loader_armed(panel: &ChatPanel, view: ChatViewId) -> bool {
    let laid = panel.views.get(&view).expect("the view record");
    let armed = matches!(
        laid.rows.content().rows().next(),
        Some(ChatRow::Loader { armed: true })
    );
    armed
}

// ----------------------------------------------------------------------
// Oracles: the MODEL, and what a MOUNT shows.

fn model_ids(panel: &ChatPanel) -> Vec<String> {
    panel
        .conversation
        .turns()
        .map(|turn| turn.id.as_str().to_owned())
        .collect()
}

fn rows(panel: &ChatPanel, view: ChatViewId) -> Vec<(String, Vec<(String, String)>)> {
    ChatPanel::rows_oracle(panel.views.get(&view).expect("the view record"))
}

/// The TURN rows a mount holds, in order — the loader is chrome, and
/// `loader_armed` is what asks about it.
fn keys(panel: &ChatPanel, view: ChatViewId) -> Vec<String> {
    rows(panel, view)
        .into_iter()
        .map(|(key, _)| key)
        .filter(|key| key != "…")
        .collect()
}

fn loader_shown(panel: &ChatPanel, view: ChatViewId) -> bool {
    rows(panel, view).first().is_some_and(|(key, _)| key == "…")
}

/// Every text a mount shows, in order.
fn shown(panel: &ChatPanel, view: ChatViewId) -> String {
    rows(panel, view)
        .into_iter()
        .flat_map(|(_, cells)| cells.into_iter().map(|(_, text)| text))
        .collect::<Vec<_>>()
        .join("|")
}

// ----------------------------------------------------------------------
// Wire builders.

fn user(text: &str) -> Message {
    Message {
        text: text.to_owned(),
        origin: MessageOrigin {
            kind: MessageKind::User,
        },
        attachments: None,
        model: None,
        agent: None,
        meta: None,
    }
}

/// A turn starts at a timestamp: the wire state settles a turn only
/// from a start that is one.
fn started(turn: &str, text: &str) -> StateAction {
    StateAction::ChatTurnStarted(ChatTurnStartedAction {
        turn_id: turn.to_owned(),
        started_at: "2026-01-01T00:00:00.000Z".to_owned(),
        message: user(text),
        queued_message_id: None,
        meta: None,
    })
}

fn markdown(turn: &str, part: &str, content: &str) -> StateAction {
    StateAction::ChatResponsePart(ChatResponsePartAction {
        turn_id: turn.to_owned(),
        part: ResponsePart::Markdown(MarkdownResponsePart {
            id: part.to_owned(),
            content: content.to_owned(),
        }),
        meta: None,
    })
}

fn delta(turn: &str, part: &str, content: &str) -> StateAction {
    StateAction::ChatDelta(ChatDeltaAction {
        turn_id: turn.to_owned(),
        part_id: part.to_owned(),
        content: content.to_owned(),
        meta: None,
    })
}

fn tool_start(turn: &str, tool: &str, display: &str) -> StateAction {
    StateAction::ChatToolCallStart(ChatToolCallStartAction {
        turn_id: turn.to_owned(),
        tool_call_id: tool.to_owned(),
        tool_name: display.to_lowercase(),
        display_name: display.to_owned(),
        intention: None,
        contributor: None,
        meta: None,
    })
}

fn tool_ready(turn: &str, tool: &str, invocation: &str, auto: bool) -> StateAction {
    StateAction::ChatToolCallReady(ChatToolCallReadyAction {
        turn_id: turn.to_owned(),
        tool_call_id: tool.to_owned(),
        meta: None,
        contributor: None,
        intention: None,
        invocation_message: StringOrMarkdown::Plain(invocation.to_owned()),
        tool_input: None,
        confirmation_title: None,
        risk_assessment: None,
        edits: None,
        editable: None,
        confirmed: auto.then_some(ahp_types::state::ToolCallConfirmationReason::Setting),
        options: None,
    })
}

fn tool_confirmed(turn: &str, tool: &str, approved: bool) -> StateAction {
    StateAction::ChatToolCallConfirmed(ChatToolCallConfirmedAction {
        turn_id: turn.to_owned(),
        tool_call_id: tool.to_owned(),
        meta: None,
        approved,
        confirmed: None,
        reason: None,
        edited_tool_input: None,
        user_suggestion: None,
        reason_message: None,
        selected_option_id: None,
    })
}

fn tool_done(turn: &str, tool: &str, said: &str) -> StateAction {
    StateAction::ChatToolCallComplete(ChatToolCallCompleteAction {
        turn_id: turn.to_owned(),
        tool_call_id: tool.to_owned(),
        result: ToolCallResult {
            success: true,
            past_tense_message: StringOrMarkdown::Plain(said.to_owned()),
            content: None,
            structured_content: None,
            error: None,
        },
        requires_result_confirmation: None,
        meta: None,
    })
}

fn complete(turn: &str) -> StateAction {
    StateAction::ChatTurnComplete(ChatTurnCompleteAction {
        turn_id: turn.to_owned(),
        duration: 1,
        meta: None,
    })
}

fn cancelled(turn: &str) -> StateAction {
    StateAction::ChatTurnCancelled(ChatTurnCancelledAction {
        turn_id: turn.to_owned(),
        duration: 1,
        meta: None,
    })
}

fn failed(turn: &str) -> StateAction {
    StateAction::ChatError(ChatErrorAction {
        turn_id: turn.to_owned(),
        duration: 1,
        part: ErrorResponsePart {
            error: ErrorInfo {
                error_type: "boom".to_owned(),
                message: "it broke".to_owned(),
                stack: None,
                meta: None,
            },
            resumable: None,
        },
        meta: None,
    })
}

fn queue_set(id: &str, text: &str) -> StateAction {
    StateAction::ChatPendingMessageSet(ChatPendingMessageSetAction {
        kind: PendingMessageKind::Queued,
        id: id.to_owned(),
        message: user(text),
    })
}

fn queue_removed(id: &str) -> StateAction {
    StateAction::ChatPendingMessageRemoved(ChatPendingMessageRemovedAction {
        kind: PendingMessageKind::Queued,
        id: id.to_owned(),
    })
}

fn streamed(turn: &str, prompt: &str, reply: &str) -> Vec<StateAction> {
    vec![
        started(turn, prompt),
        markdown(turn, "p1", ""),
        delta(turn, "p1", reply),
    ]
}

fn said_turn(id: &str, prompt: &str, reply: &str) -> WireTurn {
    WireTurn {
        id: id.to_owned(),
        started_at: None,
        duration: None,
        message: user(prompt),
        response_parts: vec![ResponsePart::Markdown(MarkdownResponsePart {
            id: format!("{id}-p1"),
            content: reply.to_owned(),
        })],
        usage: None,
        state: TurnState::Complete,
    }
}

fn snapshot(
    chat: &str,
    turns: Vec<WireTurn>,
    cursor: Option<&str>,
) -> ahp_types::state::ChatState {
    ahp_types::state::ChatState {
        resource: chat.to_owned(),
        title: "a chat".to_owned(),
        status: 0,
        activity: None,
        modified_at: String::new(),
        origin: None,
        interactivity: None,
        working_directories: None,
        turns,
        turns_next_cursor: cursor.map(str::to_owned),
        active_turn: None,
        steering_message: None,
        queued_messages: None,
        draft: None,
        meta: None,
    }
}

// ======================================================================
// A. The send road: applied to the speculative state, then sent.

#[test]
fn a_sent_message_is_on_screen_at_once() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a1");
    let view = mount(&mut panel, &mut store);

    assert!(send(&mut panel, &mut store, "my own message"));

    assert_eq!(model_ids(&panel).len(), 1, "the turn is ours already");
    assert!(
        shown(&panel, view).contains("my own message"),
        "and the mount shows it: {:?}",
        rows(&panel, view)
    );
}

#[test]
fn a_sent_message_is_the_turn_in_flight() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a2");
    send(&mut panel, &mut store, "mine");

    assert!(panel.conversation.is_running());
    assert!(panel.cancel_target().is_some(), "STOP has a turn to name");
}

#[test]
fn the_hosts_echo_of_our_send_shows_one_row() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a3");
    let view = mount(&mut panel, &mut store);
    send(&mut panel, &mut store, "mine");
    let turn = panel.conversation.live().expect("live").clone();

    // The host echoes the action we dispatched, verbatim.
    feed(&mut panel, &mut store, vec![started(turn.as_str(), "mine")]);

    assert_eq!(keys(&panel, view).len(), 1, "one row, not two");
    assert_eq!(shown(&panel, view), "mine");
}

#[test]
fn the_reply_to_a_sent_message_lands_under_it() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a4");
    let view = mount(&mut panel, &mut store);
    send(&mut panel, &mut store, "mine");
    let turn = panel.conversation.live().expect("live").as_str().to_owned();

    feed(
        &mut panel,
        &mut store,
        vec![markdown(&turn, "p1", "the "), delta(&turn, "p1", "answer")],
    );

    assert_eq!(shown(&panel, view), "mine|the answer");
}

#[test]
fn an_empty_message_is_not_sent() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a5");
    assert!(!send(&mut panel, &mut store, ""));
    assert!(panel.conversation.is_empty());
}

#[test]
fn a_message_before_the_link_is_ready_is_not_sent() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a6");
    panel.state = Link::Idle;
    assert!(!send(&mut panel, &mut store, "mine"));
    assert!(panel.conversation.is_empty());
}

#[test]
fn a_sent_message_is_on_screen_before_anything_is_answered() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a7");
    let view = mount(&mut panel, &mut store);
    let channel = panel.chat.as_channel();

    // The effects of the send are never run: nothing leaves, and no
    // host answers.
    let mut batch = imba::effect::Batch::new();
    assert!(panel.send_text(
        &mut store,
        ui(),
        "mine".to_owned(),
        None,
        None,
        &mut batch.effects(),
    ));

    assert_eq!(shown(&panel, view), "mine");
    let turn = panel.sent().expect("the minted turn").clone();
    let state =
        channels::state::<ChatState>(&store, panel.server, &channel).expect("the record");
    assert_eq!(
        state.active_turn().map(|active| active.id()),
        Some(turn.as_str()),
        "the speculative state holds the turn"
    );
}

#[test]
fn a_message_on_a_channel_with_no_state_is_not_consumed() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a7b");
    // Another chat: no record stands for it.
    panel.chat = ahp_wire::client::ChatUri::new("chat:nobody");

    assert!(!send(&mut panel, &mut store, "mine"));
    assert!(panel.conversation.is_empty());
    assert!(panel.sent().is_none());
}

/// A rejection: no action received, and the speculation is gone.
#[test]
fn an_offer_that_undoes_a_sent_message_removes_its_row() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a8");
    let view = mount(&mut panel, &mut store);
    let channel = panel.chat.as_channel();
    feed(&mut panel, &mut store, streamed("t1", "one", "reply"));
    feed(&mut panel, &mut store, vec![complete("t1")]);
    let before =
        channels::state::<ChatState>(&store, panel.server, &channel).expect("the record");
    send(&mut panel, &mut store, "mine");
    let turn = panel.conversation.live().expect("live").clone();
    let after = channels::state::<ChatState>(&store, panel.server, &channel).expect("the record");
    assert_eq!(keys(&panel, view), vec!["t1", turn.as_str()]);

    offered(
        &mut panel,
        &mut store,
        Offer::<ChatState> {
            count: 1,
            wire: before.clone(),
            old_state: after,
            new_state: before,
            old_speculations: [ahp_state::Action::new(started(turn.as_str(), "mine"))]
                .into_iter()
                .collect(),
            new_speculations: rpds::VectorSync::new_sync(),
            received: rpds::VectorSync::new_sync(),
        },
    );

    assert_eq!(keys(&panel, view), vec!["t1"], "the row is gone");
    assert_eq!(shown(&panel, view), "one|reply");
    assert!(!panel.conversation.is_running(), "no turn is in flight");
}

/// A reconnect answered with the host's state, which does not hold
/// the turn: the host never received it, and it is sent again.
#[test]
fn a_reconcile_sends_again_the_message_that_the_hosts_state_lacks() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a8b");
    let view = mount(&mut panel, &mut store);
    send(&mut panel, &mut store, "mine");
    let turn = panel.conversation.live().expect("live").clone();

    land(&mut panel, &mut store, snapshot("chat:a8b", Vec::new(), None));

    assert_eq!(keys(&panel, view), vec![turn.as_str()], "under the id it had");
    assert_eq!(shown(&panel, view), "mine");
    assert_eq!(panel.sent(), Some(&turn));
    let channel = panel.chat.as_channel();
    let state = channels::state::<ChatState>(&store, panel.server, &channel).expect("the record");
    assert_eq!(
        state.active_turn().map(|active| active.id()),
        Some(turn.as_str()),
        "applied to the channel again, so sent"
    );
}

/// The host's state holds the turn: it was received, and nothing is
/// sent a second time.
#[test]
fn a_reconcile_does_not_send_again_a_message_that_the_host_has() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a8c");
    let view = mount(&mut panel, &mut store);
    send(&mut panel, &mut store, "mine");
    let turn = panel.conversation.live().expect("live").clone();

    let received = snapshot(
        "chat:a8c",
        vec![said_turn(turn.as_str(), "mine", "the reply")],
        None,
    );
    let reconcile = channels::host_replaces_state::<ChatState>(
        &mut store,
        panel.server,
        &panel.chat.as_channel(),
        ChatState::of_wire(received),
    )
    .expect("the record of the chat");
    let mut batch = imba::effect::Batch::new();
    panel.reconcile(&mut store, ui(), &reconcile, &mut batch.effects());

    assert_eq!(keys(&panel, view), vec![turn.as_str()]);
    assert_eq!(shown(&panel, view), "mine|the reply");
    assert!(!panel.conversation.is_running());
    let channel = panel.chat.as_channel();
    let state = channels::state::<ChatState>(&store, panel.server, &channel).expect("the record");
    assert!(state.active_turn().is_none(), "nothing is applied again");
}

/// A reconcile is how a turn ends when no action told of it: what
/// waited on the turn does not wait for ever.
#[test]
fn a_reconcile_past_the_end_of_a_turn_fires_the_steer_and_clears_the_ask() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a8c");
    feed(
        &mut panel,
        &mut store,
        vec![
            started("t1", "hi"),
            tool_start("t1", "c1", "Bash"),
            tool_ready("t1", "c1", "ls", false),
        ],
    );
    send(&mut panel, &mut store, "instead");
    assert!(panel.steers());
    assert!(panel.stack.ask_turn().is_some());

    land(
        &mut panel,
        &mut store,
        snapshot("chat:a8c", vec![said_turn("t1", "hi", "done")], None),
    );

    assert!(!panel.steers());
    assert!(panel.stack.ask_turn().is_none());
    assert_eq!(model_ids(&panel).len(), 2, "the steer became a turn");
    assert_eq!(panel.sent(), panel.conversation.live());
}

#[test]
fn every_send_mints_its_own_turn() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:a9");
    send(&mut panel, &mut store, "one");
    let first = panel.conversation.live().expect("live").clone();
    feed(&mut panel, &mut store, vec![complete(first.as_str())]);
    send(&mut panel, &mut store, "two");
    let second = panel.conversation.live().expect("live").clone();

    assert_ne!(first, second, "two sends are two turns");
    assert_eq!(model_ids(&panel).len(), 2);
}

// ======================================================================
// B. The composer road: a view-scoped command that moves the model.

#[test]
fn a_submitted_message_is_on_screen_at_once() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:b1");
    let view = mount(&mut panel, &mut store);

    submit(&mut panel, &mut store, view, "typed");

    assert!(
        shown(&panel, view).contains("typed"),
        "the view that sent it shows it: {:?}",
        rows(&panel, view)
    );
}

#[test]
fn a_submitted_message_reaches_every_mount() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:b2");
    let sender = mount(&mut panel, &mut store);
    let watcher = mount(&mut panel, &mut store);

    submit(&mut panel, &mut store, sender, "typed");

    assert_eq!(shown(&panel, watcher), shown(&panel, sender));
    assert!(shown(&panel, watcher).contains("typed"));
}

#[test]
fn a_submitted_message_survives_the_reply() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:b3");
    let view = mount(&mut panel, &mut store);
    submit(&mut panel, &mut store, view, "typed");
    let turn = panel.conversation.live().expect("live").as_str().to_owned();

    feed(
        &mut panel,
        &mut store,
        vec![markdown(&turn, "p1", "answered")],
    );

    assert_eq!(shown(&panel, view), "typed|answered");
    assert_eq!(keys(&panel, view).len(), 1);
}

#[test]
fn the_stop_button_reaches_the_model() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:b4");
    let view = mount(&mut panel, &mut store);
    feed(&mut panel, &mut store, streamed("t1", "one", "reply"));
    panel.steering = Some("a standing steer".to_owned());

    let mut batch = imba::effect::Batch::new();
    panel.perform_model(
        &mut store,
        ui(),
        ChatPanelCommand::InView(
            view,
            Box::new(ChatPanelCommand::Composer(ComposerCommand::Stop)),
        ),
        &mut batch.effects(),
    );

    assert!(
        panel.steering.is_none(),
        "the click reached stop(), not the composer's empty arm"
    );
}

// ======================================================================
// C. Steering: a prompt typed at a running agent.

#[test]
fn a_prompt_at_a_running_turn_steers() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:c1");
    feed(&mut panel, &mut store, streamed("t1", "one", "reply"));

    assert!(send(&mut panel, &mut store, "instead, this"));
    assert_eq!(panel.steering.as_deref(), Some("instead, this"));
    assert_eq!(model_ids(&panel), vec!["t1"], "no second turn yet");
}

#[test]
fn a_steer_fires_when_the_turn_is_cancelled() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:c2");
    feed(&mut panel, &mut store, streamed("t1", "one", "reply"));
    send(&mut panel, &mut store, "instead, this");

    feed(&mut panel, &mut store, vec![cancelled("t1")]);

    assert!(panel.steering.is_none());
    assert_eq!(model_ids(&panel).len(), 2, "the steer became a turn");
    assert!(panel.conversation.is_running());
}

#[test]
fn a_steer_fires_when_the_turn_completes() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:c3");
    feed(&mut panel, &mut store, streamed("t1", "one", "reply"));
    send(&mut panel, &mut store, "next please");

    feed(&mut panel, &mut store, vec![complete("t1")]);

    assert!(panel.steering.is_none());
    assert_eq!(model_ids(&panel).len(), 2);
}

#[test]
fn a_steer_fires_when_the_turn_fails() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:c4");
    feed(&mut panel, &mut store, streamed("t1", "one", "reply"));
    send(&mut panel, &mut store, "try again");

    feed(&mut panel, &mut store, vec![failed("t1")]);

    assert_eq!(model_ids(&panel).len(), 2);
}

#[test]
fn a_steer_drops_the_standing_queue() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:c5");
    feed(&mut panel, &mut store, streamed("t1", "one", "reply"));
    feed(&mut panel, &mut store, vec![queue_set("q1", "queued")]);
    assert_eq!(panel.queue_oracle().len(), 1);

    send(&mut panel, &mut store, "steer");

    assert!(panel.queue_oracle().is_empty());
}

// ======================================================================
// D. Mounts: one conversation, many views.

#[test]
fn a_fresh_mount_rebuilds_the_conversation() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:d1");
    feed(&mut panel, &mut store, streamed("t1", "hi", "the reply"));

    let view = mount(&mut panel, &mut store);

    assert_eq!(keys(&panel, view), vec!["t1"]);
    assert_eq!(shown(&panel, view), "hi|the reply");
}

#[test]
fn a_reply_streamed_with_no_mount_open_is_not_lost() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:d2");
    feed(&mut panel, &mut store, streamed("t1", "hi", "the reply"));
    feed(&mut panel, &mut store, vec![complete("t1")]);

    let view = mount(&mut panel, &mut store);
    assert_eq!(shown(&panel, view), "hi|the reply");
}

#[test]
fn a_mutation_reaches_every_mount_identically() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:d3");
    let a = mount(&mut panel, &mut store);
    let b = mount(&mut panel, &mut store);

    feed(&mut panel, &mut store, streamed("t1", "hi", "the reply"));

    assert_eq!(rows(&panel, a), rows(&panel, b));
    assert_eq!(shown(&panel, a), "hi|the reply");
}

#[test]
fn a_mount_minted_mid_stream_catches_up() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:d4");
    feed(
        &mut panel,
        &mut store,
        vec![started("t1", "hi"), markdown("t1", "p1", "half")],
    );

    let late = mount(&mut panel, &mut store);
    feed(&mut panel, &mut store, vec![delta("t1", "p1", " and half")]);

    assert_eq!(shown(&panel, late), "hi|half and half");
}

#[test]
fn a_dropped_mount_leaves_the_conversation_whole() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:d5");
    let view = mount(&mut panel, &mut store);
    feed(&mut panel, &mut store, streamed("t1", "hi", "the reply"));
    panel.views.remove_mut(&view);

    let reopened = mount(&mut panel, &mut store);
    assert_eq!(shown(&panel, reopened), "hi|the reply");
}

#[test]
fn every_mount_holds_the_same_transcript() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:d6");
    mount(&mut panel, &mut store);
    mount(&mut panel, &mut store);
    feed(&mut panel, &mut store, streamed("t1", "hi", "reply"));
    feed(&mut panel, &mut store, vec![tool_start("t1", "c1", "Bash")]);

    let all = panel.view_transcripts();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0], all[1]);
}

#[test]
fn a_delta_grows_the_cell_it_belongs_to() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:d7");
    let view = mount(&mut panel, &mut store);
    feed(
        &mut panel,
        &mut store,
        vec![
            started("t1", "hi"),
            markdown("t1", "p1", "one"),
            markdown("t1", "p2", "two"),
        ],
    );

    feed(&mut panel, &mut store, vec![delta("t1", "p1", "!")]);

    assert_eq!(
        shown(&panel, view),
        "hi|one!|two",
        "the delta grew ITS cell, not its neighbour"
    );
}

#[test]
fn a_tool_face_settles_in_the_mount() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:d8");
    let view = mount(&mut panel, &mut store);
    feed(
        &mut panel,
        &mut store,
        vec![started("t1", "hi"), tool_start("t1", "c1", "Bash")],
    );
    assert!(shown(&panel, view).contains("preparing"));

    feed(
        &mut panel,
        &mut store,
        vec![tool_done("t1", "c1", "ran it")],
    );

    assert!(
        shown(&panel, view).contains("ran it"),
        "the settled face reached the view: {:?}",
        rows(&panel, view)
    );
}

#[test]
fn opening_a_long_chat_builds_only_the_tail() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:d9");
    let page: Vec<WireTurn> = (0..40)
        .map(|at| said_turn(&format!("t{at}"), &format!("prompt {at}"), "reply"))
        .collect();
    land(&mut panel, &mut store, snapshot("chat:d9", page, None));

    let view = mount(&mut panel, &mut store);
    let laid = panel.views.get(&view).expect("the view");
    let sleeping = laid
        .rows
        .content()
        .rows()
        .filter(|row| matches!(row, ChatRow::Sleeping(_)))
        .count();
    assert_eq!(sleeping, 40 - EAGER_TAIL, "only the tail built its editors");
}

// ======================================================================
// E. Pages through the panel.

#[test]
fn a_snapshot_lands_its_page_in_the_mount() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:e1");
    let view = mount(&mut panel, &mut store);

    land(
        &mut panel,
        &mut store,
        snapshot(
            "chat:e1",
            vec![
                said_turn("t1", "one", "reply one"),
                said_turn("t2", "two", "reply two"),
            ],
            None,
        ),
    );

    assert_eq!(keys(&panel, view), vec!["t1", "t2"]);
    assert_eq!(shown(&panel, view), "one|reply one|two|reply two");
}

/// A reconcile builds the conversation from the host's state alone:
/// a turn that the state does not name is not kept.
#[test]
fn a_reconcile_shows_the_state_and_nothing_else() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:e2");
    let view = mount(&mut panel, &mut store);
    feed(&mut panel, &mut store, streamed("t1", "one", "reply one"));
    feed(&mut panel, &mut store, vec![complete("t1")]);

    land(
        &mut panel,
        &mut store,
        snapshot(
            "chat:e2",
            vec![said_turn("t2", "two", "reply two")],
            Some("c1"),
        ),
    );

    assert_eq!(keys(&panel, view), vec!["t2"]);
    assert_eq!(model_ids(&panel), vec!["t2"]);
}

/// The wire state of a chat mid-turn: two settled turns, a cursor
/// behind them, and a turn in flight with half a reply.
fn mid_turn(chat: &str) -> ChatState {
    let mut state = ChatState::of_wire(snapshot(
        chat,
        vec![
            said_turn("t1", "one", "reply one"),
            said_turn("t2", "two", "reply two"),
        ],
        Some("c1"),
    ));
    for action in streamed("t3", "three", "half a reply")
        .into_iter()
        .chain([queue_set("q1", "later")])
    {
        assert!(state.apply(&action), "the action applies: {action:?}");
    }
    state
}

#[test]
fn a_snapshot_reconnect_mid_turn_equals_a_fresh_subscription() {
    // A panel with a history of its own: a turn the host's state does
    // not name, a page of older turns, a message sent and not taken.
    let mut store = Store::new();
    let mut held = panel(&mut store, "chat:e10");
    let held_view = mount(&mut held, &mut store);
    land(
        &mut held,
        &mut store,
        snapshot("chat:e10", vec![said_turn("t0", "zero", "reply zero")], Some("c0")),
    );
    land_older(
        &mut held,
        &mut store,
        ahp_wire::client::TurnsPage {
            turns: vec![said_turn("old", "older", "reply older")],
            next_cursor: None,
        },
    );
    let channel = held.chat.as_channel();
    let reconcile = channels::host_replaces_state::<ChatState>(
        &mut store,
        held.server,
        &channel,
        mid_turn("chat:e10"),
    )
    .expect("the record of the chat");
    reconciled(&mut held, &mut store, reconcile);

    // The same state, as the first reconcile of a chat just subscribed.
    let mut fresh_store = Store::new();
    let mut fresh = panel(&mut fresh_store, "chat:e10");
    let fresh_view = mount(&mut fresh, &mut fresh_store);
    let state = mid_turn("chat:e10");
    channels::subscribed_on::<ChatState>(&mut fresh_store, fresh.server, &channel, state.clone());
    reconciled(
        &mut fresh,
        &mut fresh_store,
        channels::testing::first_reconcile(state),
    );

    assert_eq!(chat_json(&held), chat_json(&fresh));
    assert_eq!(rows(&held, held_view), rows(&fresh, fresh_view));
    assert_eq!(keys(&held, held_view), vec!["t1", "t2", "t3"]);
    assert_eq!(held.conversation.live(), fresh.conversation.live());
    assert_eq!(held.queue_oracle(), fresh.queue_oracle());
    assert_eq!(loader_shown(&held, held_view), loader_shown(&fresh, fresh_view));
    // And the stream goes on in both alike.
    for (panel, store) in [(&mut held, &mut store), (&mut fresh, &mut fresh_store)] {
        feed(panel, store, vec![delta("t3", "p1", ", and the rest")]);
    }
    assert_eq!(rows(&held, held_view), rows(&fresh, fresh_view));
    assert!(shown(&held, held_view).ends_with("half a reply, and the rest"));
}

#[test]
fn the_first_reconcile_sends_the_initial_prompt_and_a_later_reconcile_does_not() {
    let mut store = Store::new();
    let mut first = panel(&mut store, "chat:e11").with_initial_prompt("hello".to_owned());
    let state = ChatState::of_wire(snapshot("chat:e11", Vec::new(), None));
    reconciled(&mut first, &mut store, channels::testing::first_reconcile(state));
    assert_eq!(model_ids(&first).len(), 1, "the prompt became a turn");
    assert_eq!(first.sent(), first.conversation.live());

    let mut later = panel(&mut store, "chat:e12").with_initial_prompt("hello".to_owned());
    land(&mut later, &mut store, snapshot("chat:e12", Vec::new(), None));
    assert!(later.conversation.is_empty(), "a reconnect sends nothing");
}

/// A standing cursor means older turns exist: the mount arms the
/// loader at the top, and that is what `fetchTurns` hangs off.
#[test]
fn a_standing_cursor_arms_the_loader() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:e8");
    let view = mount(&mut panel, &mut store);
    land(
        &mut panel,
        &mut store,
        snapshot("chat:e8", vec![said_turn("t2", "two", "reply")], Some("c1")),
    );
    assert!(loader_shown(&panel, view), "the loader stands at the top");
}

#[test]
fn a_page_with_no_cursor_shows_no_loader() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:e9");
    let view = mount(&mut panel, &mut store);
    land(
        &mut panel,
        &mut store,
        snapshot("chat:e9", vec![said_turn("t1", "one", "reply")], None),
    );
    assert!(!loader_shown(&panel, view), "nothing older to fetch");
}

#[test]
fn a_snapshot_turns_the_link_ready() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:e3");
    panel.state = Link::Idle;
    land(
        &mut panel,
        &mut store,
        snapshot("chat:e3", Vec::new(), None),
    );
    assert!(panel.ready());
}

#[test]
fn a_snapshot_takes_the_title() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:e4");
    land(
        &mut panel,
        &mut store,
        snapshot("chat:e4", Vec::new(), None),
    );
    assert_eq!(panel.title, "a chat");
}

#[test]
fn an_older_page_lands_above_what_the_mount_holds() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:e5");
    let view = mount(&mut panel, &mut store);
    land(
        &mut panel,
        &mut store,
        snapshot(
            "chat:e5",
            vec![said_turn("t2", "two", "reply two")],
            Some("c1"),
        ),
    );

    land_older(
        &mut panel,
        &mut store,
        ahp_wire::client::TurnsPage {
            turns: vec![said_turn("t1", "one", "reply one")],
            next_cursor: None,
        },
    );

    assert_eq!(keys(&panel, view), vec!["t1", "t2"]);
}

/// THE MIDDLE-OF-THE-CHAT BUG at the mount: an overlapping page must
/// not put a second row under the same turn id.
#[test]
fn an_overlapping_older_page_shows_each_turn_once() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:e6");
    let view = mount(&mut panel, &mut store);
    land(
        &mut panel,
        &mut store,
        snapshot(
            "chat:e6",
            vec![
                said_turn("t1", "one", "reply one"),
                said_turn("t2", "two", "reply two"),
            ],
            Some("c1"),
        ),
    );

    land_older(
        &mut panel,
        &mut store,
        ahp_wire::client::TurnsPage {
            turns: vec![
                said_turn("t0", "zero", "reply zero"),
                said_turn("t1", "one", "reply one"),
            ],
            next_cursor: None,
        },
    );

    assert_eq!(keys(&panel, view), vec!["t0", "t1", "t2"]);
    assert_eq!(
        shown(&panel, view),
        "zero|reply zero|one|reply one|two|reply two"
    );
}

#[test]
fn a_delta_after_an_older_page_still_finds_its_turn() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:e7");
    let view = mount(&mut panel, &mut store);
    feed(&mut panel, &mut store, streamed("t2", "two", "half"));

    land_older(
        &mut panel,
        &mut store,
        ahp_wire::client::TurnsPage {
            turns: vec![said_turn("t0", "zero", "reply zero")],
            next_cursor: None,
        },
    );
    feed(&mut panel, &mut store, vec![delta("t2", "p1", " and half")]);

    assert_eq!(shown(&panel, view), "zero|reply zero|two|half and half");
}

// ======================================================================
// F. The furniture beside the conversation.

#[test]
fn a_ready_tool_raises_the_ask() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:f1");
    feed(
        &mut panel,
        &mut store,
        vec![started("t1", "hi"), tool_start("t1", "c1", "Bash")],
    );
    feed(
        &mut panel,
        &mut store,
        vec![tool_ready("t1", "c1", "rm -rf /", false)],
    );

    assert_eq!(
        panel.stack.ask_turn().map(|turn| turn.as_str().to_owned()),
        Some("t1".to_owned())
    );
}

#[test]
fn an_auto_confirmed_tool_raises_no_ask() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:f2");
    feed(
        &mut panel,
        &mut store,
        vec![started("t1", "hi"), tool_start("t1", "c1", "Bash")],
    );
    feed(
        &mut panel,
        &mut store,
        vec![tool_ready("t1", "c1", "ls", true)],
    );

    assert!(panel.stack.ask_turn().is_none());
}

#[test]
fn an_answered_ask_clears() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:f3");
    feed(
        &mut panel,
        &mut store,
        vec![started("t1", "hi"), tool_start("t1", "c1", "Bash")],
    );
    feed(
        &mut panel,
        &mut store,
        vec![tool_ready("t1", "c1", "ls", false)],
    );
    feed(
        &mut panel,
        &mut store,
        vec![tool_confirmed("t1", "c1", true)],
    );

    assert!(panel.stack.ask_turn().is_none());
}

#[test]
fn the_ask_clears_when_the_turn_ends() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:f4");
    feed(
        &mut panel,
        &mut store,
        vec![started("t1", "hi"), tool_start("t1", "c1", "Bash")],
    );
    feed(
        &mut panel,
        &mut store,
        vec![tool_ready("t1", "c1", "ls", false)],
    );
    assert!(panel.stack.ask_turn().is_some());

    feed(&mut panel, &mut store, vec![cancelled("t1")]);

    assert!(panel.stack.ask_turn().is_none());
    assert!(panel.cancel_target().is_none(), "nothing left to stop");
}

#[test]
fn a_queued_message_joins_and_leaves_the_queue() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:f5");
    feed(&mut panel, &mut store, vec![queue_set("q1", "later")]);
    assert_eq!(panel.queue_oracle().len(), 1);

    feed(&mut panel, &mut store, vec![queue_removed("q1")]);
    assert!(panel.queue_oracle().is_empty());
}

#[test]
fn a_queued_message_is_no_turn() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:f6");
    feed(&mut panel, &mut store, vec![queue_set("q1", "later")]);
    assert!(panel.conversation.is_empty());
}

#[test]
fn a_replayed_batch_leaves_one_row_and_one_copy() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:f7");
    let view = mount(&mut panel, &mut store);
    let batch = streamed("t1", "hi", "the reply");
    feed(&mut panel, &mut store, batch.clone());
    feed(&mut panel, &mut store, batch);

    assert_eq!(keys(&panel, view), vec!["t1"]);
    assert_eq!(shown(&panel, view), "hi|the reply");
}

// ======================================================================
// G. Tool runs: consecutive calls collapse into ONE cell
// (docs/ahp/agents.md, "Tool runs collapse").

/// A completion carrying a file edit — the same uri before and after
/// keeps the helper short.
fn tool_done_with_edit(turn: &str, tool: &str, path: &str, uri: &str) -> StateAction {
    let content = vec![ahp_types::state::ToolResultContent::FileEdit(
        crate::file_edit::FileEditRefs {
            before: Some(crate::file_edit::snapshot(path, uri)),
            after: Some(crate::file_edit::snapshot(path, uri)),
            counts: crate::file_edit::DiffCounts::default(),
        }
        .to_content(),
    )];
    StateAction::ChatToolCallComplete(ChatToolCallCompleteAction {
        turn_id: turn.to_owned(),
        tool_call_id: tool.to_owned(),
        result: ToolCallResult {
            success: true,
            past_tense_message: StringOrMarkdown::Plain("edited".to_owned()),
            content: Some(content),
            structured_content: None,
            error: None,
        },
        requires_result_confirmation: None,
        meta: None,
    })
}

#[test]
fn consecutive_tool_calls_collapse_into_one_run() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:g1");
    let view = mount(&mut panel, &mut store);
    feed(
        &mut panel,
        &mut store,
        vec![
            started("t1", "hi"),
            tool_start("t1", "c1", "Bash"),
            tool_start("t1", "c2", "Bash"),
        ],
    );

    let (_, cells) = rows(&panel, view).into_iter().next().expect("the turn");
    assert_eq!(cells.len(), 2, "a prompt and ONE run: {cells:?}");
    assert!(
        cells[1].1.contains("2 × Bash"),
        "the run counts its calls: {}",
        cells[1].1
    );
}

#[test]
fn a_reply_between_calls_closes_the_run() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:g2");
    let view = mount(&mut panel, &mut store);
    feed(
        &mut panel,
        &mut store,
        vec![
            started("t1", "hi"),
            tool_start("t1", "c1", "Bash"),
            markdown("t1", "p1", "between"),
            tool_start("t1", "c2", "Bash"),
        ],
    );

    let (_, cells) = rows(&panel, view).into_iter().next().expect("the turn");
    let kinds: Vec<&str> = cells.iter().map(|(kind, _)| kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["User", "Tool", "Agent", "Tool"],
        "two runs, the reply between: {cells:?}"
    );
}

#[test]
fn a_late_call_joins_the_standing_run_cell() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:g3");
    let view = mount(&mut panel, &mut store);
    feed(
        &mut panel,
        &mut store,
        vec![started("t1", "hi"), tool_start("t1", "c1", "Bash")],
    );
    feed(
        &mut panel,
        &mut store,
        vec![tool_done("t1", "c1", "ran it")],
    );
    feed(&mut panel, &mut store, vec![tool_start("t1", "c2", "Grep")]);

    let (_, cells) = rows(&panel, view).into_iter().next().expect("the turn");
    assert_eq!(cells.len(), 2, "the second call joined the run: {cells:?}");
    assert!(
        cells[1].1.contains("1 × Bash, 1 × Grep"),
        "the group row counts both: {}",
        cells[1].1
    );

    // A mount built AFTER the stream dresses from the model alone —
    // it must agree with the mount the ops grew.
    mount(&mut panel, &mut store);
    let all = panel.view_transcripts();
    assert_eq!(all.len(), 2);
    assert_eq!(all[0], all[1], "the grown mount and the fresh one agree");
}

#[test]
fn an_edit_between_calls_closes_the_run() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:g4");
    let view = mount(&mut panel, &mut store);
    feed(
        &mut panel,
        &mut store,
        vec![
            started("t1", "hi"),
            tool_start("t1", "c1", "Edit"),
            tool_done_with_edit("t1", "c1", "src/a.rs", "ahp-content:/a1"),
            tool_start("t1", "c2", "Bash"),
        ],
    );

    let (_, cells) = rows(&panel, view).into_iter().next().expect("the turn");
    let kinds: Vec<&str> = cells.iter().map(|(kind, _)| kind.as_str()).collect();
    assert_eq!(
        kinds,
        vec!["User", "Tool", "Tool", "Tool"],
        "run, diff, run: {cells:?}"
    );
    assert!(
        cells[2].1.contains("diff a.rs"),
        "the edit stands between the runs: {cells:?}"
    );

    // The diff's header carries the WORKING COPY's uri — what OPEN
    // navigates to.
    let turn = panel
        .conversation
        .turn(&ahp_wire::client::TurnId::new("t1"))
        .expect("the turn");
    let header_uri = crate::turn::dress(turn)
        .iter()
        .find_map(|(_, spec)| match spec {
            CellSpec::Diff(spec) => Some(spec.header.uri.clone()),
            _ => None,
        })
        .expect("a diff cell");
    assert_eq!(header_uri.as_deref(), Some("src/a.rs"));
}

#[test]
fn the_diff_headers_open_reaches_the_app() {
    let mut store = Store::new();
    let opened: std::sync::Arc<std::sync::Mutex<Option<String>>> = Default::default();
    {
        let noted = opened.clone();
        crate::chat::OpenEditedRoad::install(
            &mut store,
            crate::chat::OpenEditedRoad(std::sync::Arc::new(
                move |_store, _server, _session, uri| {
                    *noted.lock().unwrap() = Some(uri);
                },
            )),
        );
    }
    let mut panel = panel(&mut store, "chat:g5");
    let view = mount(&mut panel, &mut store);
    feed(
        &mut panel,
        &mut store,
        vec![
            started("t1", "hi"),
            tool_start("t1", "c1", "Edit"),
            tool_done_with_edit("t1", "c1", "src/a.rs", "ahp-content:/a1"),
        ],
    );

    // The header's OPEN click, as the rows road delivers it: the diff
    // is the turn's third cell (prompt, run, diff).
    let mut batch = imba::effect::Batch::new();
    panel.perform_in_view(
        &mut store,
        ui(),
        view,
        ChatPanelCommand::Rows(ScrollCommand::Content(ListCommand::Child(
            0,
            RowCommand::Turn(ListCommand::Child(
                2,
                CellCommand::OpenFile("src/a.rs".to_owned()),
            )),
        ))),
        &mut batch.effects(),
    );

    assert_eq!(
        opened.lock().unwrap().as_deref(),
        Some("src/a.rs"),
        "the open ask reached the installed shell road"
    );
}

// ----------------------------------------------------------------------
// The script doors (docs/scripting-api.md): the model commands a
// script runs, and the JSON it reads.

/// Run a model command chat-scoped — no view address, the way a
/// script's operation arrives. Answers how many effects it pushed.
fn perform(panel: &mut ChatPanel, store: &mut Store, command: ChatPanelCommand) -> usize {
    let mut batch = imba::effect::Batch::new();
    panel.perform_model(store, ui(), command, &mut batch.effects());
    batch.len()
}

/// A turn read whole, the way a script that asks for everything
/// reads it.
fn turn_json(panel: &ChatPanel, id: &str) -> serde_json::Value {
    let node = panel
        .turn_node(&ahp_wire::client::TurnId::new(id))
        .expect("the turn");
    hisnapshot::materialize(&hisnapshot::Value::node(node))
}

/// The chat read whole.
fn chat_json(panel: &ChatPanel) -> serde_json::Value {
    hisnapshot::materialize(&hisnapshot::Value::node(panel.node()))
}

/// A turn's JSON without its id — what two sends of one text share.
fn tail_json(panel: &ChatPanel) -> serde_json::Value {
    let tail = panel.conversation.tail().expect("a turn").id.clone();
    let mut turn = turn_json(panel, tail.as_str());
    turn.as_object_mut().expect("an object").remove("id");
    turn
}

#[test]
fn a_given_text_sends_the_way_the_composer_does() {
    // The composer's send.
    let mut composed_store = Store::new();
    let mut composed = panel(&mut composed_store, "chat:api1");
    let composed_view = mount(&mut composed, &mut composed_store);
    let model = composed.model_selection(&composed_store, ui());
    let mut batch = imba::effect::Batch::new();
    composed.submit(
        &mut composed_store,
        ui(),
        composed_view,
        "hello".to_owned(),
        None,
        model,
        &mut batch.effects(),
    );
    let composed_effects = batch.len();

    // The same text, sent by command.
    let mut store = Store::new();
    let mut given = panel(&mut store, "chat:api1");
    let view = mount(&mut given, &mut store);
    let effects = perform(
        &mut given,
        &mut store,
        ChatPanelCommand::SendText("hello".to_owned()),
    );

    assert_eq!(tail_json(&given), tail_json(&composed), "the same fold");
    assert_eq!(model_ids(&given).len(), model_ids(&composed).len());
    assert_eq!(
        given.conversation.live(),
        given.sent(),
        "the minted turn is live, and it is what the send answers with"
    );
    assert_eq!(given.sent(), given.conversation.tail().map(|turn| &turn.id));
    let cells = |panel: &ChatPanel, view| -> Vec<Vec<(String, String)>> {
        rows(panel, view)
            .into_iter()
            .map(|(_, cells)| cells)
            .collect()
    };
    assert_eq!(
        cells(&given, view),
        cells(&composed, composed_view),
        "every mount shows the same row"
    );
    assert_eq!(effects, composed_effects, "one dispatch, as the composer's");
}

#[test]
fn a_given_text_at_a_running_turn_steers() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:api2");
    feed(&mut panel, &mut store, streamed("t1", "hi", "working"));
    let before = panel.sent().cloned();

    perform(
        &mut panel,
        &mut store,
        ChatPanelCommand::SendText("instead".to_owned()),
    );
    assert!(panel.steers(), "the text waits for the running turn");
    assert_eq!(panel.sent().cloned(), before, "nothing was minted yet");

    feed(&mut panel, &mut store, vec![cancelled("t1")]);
    assert!(!panel.steers());
    assert_eq!(
        panel.sent(),
        panel.conversation.live(),
        "the steer minted its turn when the running one ended"
    );
    assert_ne!(panel.sent().cloned(), before);
}

#[test]
fn a_turn_reads_as_json() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:api3");
    feed(
        &mut panel,
        &mut store,
        vec![
            started("t1", "hi"),
            markdown("t1", "p1", "hello"),
            tool_start("t1", "c1", "Bash"),
            tool_ready("t1", "c1", "ls", true),
            tool_done("t1", "c1", "listed"),
            tool_start("t1", "c2", "Edit"),
            tool_done_with_edit("t1", "c2", "src/a.rs", "ahp-content:/a1"),
            complete("t1"),
            started("t2", "again"),
            tool_start("t2", "c3", "Bash"),
            tool_ready("t2", "c3", "rm -rf /", false),
        ],
    );
    let edited = crate::file_edit::snapshot("src/a.rs", "ahp-content:/a1").uri;
    let turn = turn_json;

    assert_eq!(
        turn(&panel, "t1"),
        serde_json::json!({
            "id": "t1",
            "prompt": "hi",
            "parts": [
                { "kind": "said", "voice": "agent", "text": "hello" },
                {
                    "kind": "tool",
                    "id": "c1",
                    "display": "Bash",
                    "invocation": "ls",
                    "status": { "done": { "ok": true, "said": "listed" } },
                },
                {
                    "kind": "tool",
                    "id": "c2",
                    "display": "Edit",
                    "invocation": "",
                    "status": { "done": { "ok": true, "said": "edited" } },
                },
                {
                    "kind": "edit",
                    "before": edited,
                    "after": edited,
                    "counts": { "additions": 0, "deletions": 0 },
                },
            ],
            "life": "complete",
        })
    );
    assert_eq!(
        turn(&panel, "t2"),
        serde_json::json!({
            "id": "t2",
            "prompt": "again",
            "parts": [{
                "kind": "tool",
                "id": "c3",
                "display": "Bash",
                "invocation": "rm -rf /",
                "status": "waiting",
            }],
            "life": "live",
        })
    );

    feed(&mut panel, &mut store, vec![failed("t2")]);
    assert_eq!(
        turn(&panel, "t2")["life"],
        serde_json::json!({ "failed": "boom: it broke" })
    );
}

#[test]
fn a_chat_reads_as_json() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:api4");
    land(
        &mut panel,
        &mut store,
        snapshot(
            "chat:api4",
            vec![said_turn("t1", "hi", "hello")],
            Some("c0"),
        ),
    );
    feed(
        &mut panel,
        &mut store,
        vec![
            started("t2", "again"),
            tool_start("t2", "c1", "Bash"),
            tool_ready("t2", "c1", "rm -rf /", false),
            queue_set("q1", "later"),
        ],
    );

    assert_eq!(
        chat_json(&panel),
        serde_json::json!({
            "uri": "chat:api4",
            "title": "a chat",
            "link": "ready",
            // The turns themselves, oldest first — each the record
            // the turn reads as on its own.
            "turns": [turn_json(&panel, "t1"), turn_json(&panel, "t2")],
            "live": "t2",
            "older": true,
            "ask": {
                "turn": "t2",
                "tool": "c1",
                "title": "Bash",
                "invocation": "rm -rf /",
                "options": default_confirmation_options(),
            },
            "queue": [ahp_types::state::PendingMessage {
                id: "q1".to_owned(),
                message: user("later"),
            }],
        })
    );

    // Nothing live, nothing asked, nothing older: the optional
    // fields are omitted, not null.
    let mut store = Store::new();
    let mut idle = panel_idle(&mut store, "chat:api5");
    assert_eq!(
        chat_json(&idle),
        serde_json::json!({
            "uri": "chat:api5",
            "title": "Agent Chat",
            "link": "idle",
            "turns": [],
            "older": false,
            "queue": [],
        })
    );
    idle.mark_failed("refused".to_owned());
    assert_eq!(chat_json(&idle)["link"], "failed");
}

/// The first field of a record, or the item of a list, as a node.
fn node_of(value: Option<hisnapshot::Value>) -> std::sync::Arc<dyn hisnapshot::Node> {
    match value {
        Some(hisnapshot::Value::Node(node)) => node,
        _ => panic!("a node"),
    }
}

fn text_of(value: Option<hisnapshot::Value>) -> std::sync::Arc<dyn hisnapshot::TextModel> {
    match value {
        Some(hisnapshot::Value::Text(text)) => text,
        _ => panic!("a text"),
    }
}

#[test]
fn a_long_chat_is_read_one_member_at_a_time() {
    use hisnapshot::Node as _;
    const TURNS: usize = 10_000;
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:lazy");
    let turns = (0..TURNS)
        .map(|at| {
            said_turn(
                &format!("t{at}"),
                "ask",
                &format!("line one of {at}\nline two"),
            )
        })
        .collect();
    land(&mut panel, &mut store, snapshot("chat:lazy", turns, None));

    // The bound is on the MODEL's reads: every turn and every part a
    // node reaches — by key, by place or by iteration — is counted
    // (`model::reads_of`). Taking the node, the length of the turns,
    // the last turn, its first part and one line of that part's text
    // reach a handful of them, however long the chat is.
    let (line, reads) = model::reads_of(|| {
        let chat = panel.node();
        let turns = node_of(chat.get("turns"));
        assert_eq!(turns.len(), Some(TURNS));
        let last = node_of(turns.at(TURNS - 1));
        assert!(turns.at(TURNS).is_none());
        let parts = node_of(last.get("parts"));
        assert_eq!(parts.len(), Some(1));
        let part = node_of(parts.at(0));
        text_of(part.get("text")).line(0)
    });
    assert_eq!(line.as_deref(), Some("line one of 9999"));
    assert!(
        reads <= 16,
        "{reads} turns and parts reached to read one line of a {TURNS}-turn chat"
    );

    // The counter sees a walk: reading everything reaches every turn.
    let (whole, reads) = model::reads_of(|| chat_json(&panel));
    assert_eq!(whole["turns"].as_array().map(Vec::len), Some(TURNS));
    assert!(reads >= TURNS, "the whole read walks: {reads}");
}

/// One fold: the chat's evidence holds until it, and moves with it.
fn moved(panel: &mut ChatPanel, what: &str, fold: impl FnOnce(&mut ChatPanel)) {
    let before = panel.node();
    assert!(before.same(&panel.node()), "nothing folded before {what}");
    fold(panel);
    assert!(
        !before.same(&panel.node()),
        "the chat reads the same after {what}"
    );
}

#[test]
fn a_fold_changes_the_evidence_of_what_it_wrote_and_nothing_else() {
    let mut store = Store::new();
    let mut panel = panel_idle(&mut store, "chat:same");
    let turn = |panel: &ChatPanel, id: &str| {
        panel
            .turn_node(&ahp_wire::client::TurnId::new(id))
            .expect("the turn")
    };
    moved(&mut panel, "the link moved", |panel| {
        panel.boot_feed();
    });
    moved(&mut panel, "a snapshot landed with a title", |panel| {
        land(
            panel,
            &mut store,
            snapshot("chat:same", vec![said_turn("t1", "hi", "hello")], None),
        )
    });
    moved(&mut panel, "a turn started", |panel| {
        feed(panel, &mut store, vec![started("t2", "again")])
    });
    moved(&mut panel, "a part landed", |panel| {
        feed(panel, &mut store, vec![markdown("t2", "p1", "so")])
    });

    // A delta into a part of the live turn: that turn's evidence and
    // its chat's move; the settled turn beside it keeps its own.
    let (settled, live) = (turn(&panel, "t1"), turn(&panel, "t2"));
    moved(&mut panel, "a delta grew a part", |panel| {
        feed(panel, &mut store, vec![delta("t2", "p1", " it goes")])
    });
    assert!(!live.same(&turn(&panel, "t2")), "the live turn grew");
    assert!(
        settled.same(&turn(&panel, "t1")),
        "the settled turn did not"
    );
    assert_eq!(turn_json(&panel, "t2")["parts"][0]["text"], "so it goes");

    moved(&mut panel, "an ask appeared", |panel| {
        feed(
            panel,
            &mut store,
            vec![
                tool_start("t2", "c1", "Bash"),
                tool_ready("t2", "c1", "rm -rf /", false),
            ],
        )
    });
    moved(&mut panel, "the ask was answered", |panel| {
        feed(panel, &mut store, vec![tool_confirmed("t2", "c1", true)])
    });
    moved(&mut panel, "a message was queued", |panel| {
        feed(panel, &mut store, vec![queue_set("q1", "later")])
    });
    moved(&mut panel, "a queued message left", |panel| {
        feed(panel, &mut store, vec![queue_removed("q1")])
    });
    let live = turn(&panel, "t2");
    moved(&mut panel, "the turn completed", |panel| {
        feed(panel, &mut store, vec![complete("t2")])
    });
    assert!(!live.same(&turn(&panel, "t2")), "the turn settled");
    moved(&mut panel, "the feed failed", |panel| {
        panel.mark_failed("refused".to_owned())
    });

    // What folds to nothing leaves the evidence alone: a delta for a
    // turn that is not live, a queue removal of an unknown message.
    let before = panel.node();
    feed(
        &mut panel,
        &mut store,
        vec![delta("t1", "t1-p1", "late"), queue_removed("nobody")],
    );
    assert!(before.same(&panel.node()), "nothing was written");

    // Another chat's fold is not this chat's.
    let mut other = panel_idle(&mut store, "chat:other");
    let (ours, theirs) = (panel.node(), other.node());
    feed(&mut other, &mut store, streamed("o1", "hi", "hello"));
    assert!(ours.same(&panel.node()), "chat A when only chat B folded");
    assert!(!theirs.same(&other.node()));
    assert!(!ours.same(&other.node()), "two chats never read the same");
}

fn panel_idle(store: &mut Store, chat: &str) -> ChatPanel {
    let mut panel = panel(store, chat);
    panel.state = Link::Idle;
    panel
}

#[test]
fn an_ask_is_answered_by_its_option_id() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:api6");
    assert_eq!(panel.ask_index("approve"), None, "nothing is asked");
    feed(
        &mut panel,
        &mut store,
        vec![
            started("t1", "hi"),
            tool_start("t1", "c1", "Bash"),
            tool_ready("t1", "c1", "ls", false),
        ],
    );

    assert_eq!(panel.ask_index("approve"), Some(0));
    assert_eq!(panel.ask_index("deny"), Some(1));
    assert_eq!(panel.ask_index("maybe"), None);

    let index = panel.ask_index("deny").expect("the option");
    let effects = perform(&mut panel, &mut store, ChatPanelCommand::Answer(index));
    assert_eq!(effects, 1, "the confirmation was dispatched");
    assert!(panel.permission_oracle().is_none(), "the ask is answered");
}

#[test]
fn older_turns_load_by_command() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:api7");
    let view = mount(&mut panel, &mut store);
    land(
        &mut panel,
        &mut store,
        snapshot(
            "chat:api7",
            vec![said_turn("t3", "hi", "hello")],
            Some("c2"),
        ),
    );
    assert!(!panel.loading_older());
    assert!(loader_armed(&panel, view));

    let effects = perform(&mut panel, &mut store, ChatPanelCommand::LoadOlder);
    assert_eq!(effects, 1, "the page was asked for");
    assert!(panel.loading_older());
    assert!(!loader_armed(&panel, view), "one ask at a time");

    // The ask was made: that answers nothing. The page is not here.
    perform(&mut panel, &mut store, ChatPanelCommand::OlderAsked(Ok(())));
    assert!(panel.loading_older());
    assert_eq!(model_ids(&panel), ["t3"]);

    // The page arrives in an offer, with a cursor behind it: it joins
    // the top, and the loader takes the next ask.
    land_older(
        &mut panel,
        &mut store,
        ahp_wire::client::TurnsPage {
            turns: vec![said_turn("t2", "second", "two")],
            next_cursor: Some("c1".to_owned()),
        },
    );
    assert!(!panel.loading_older());
    assert_eq!(panel.conversation.older().map(String::as_str), Some("c1"));
    assert_eq!(model_ids(&panel), ["t2", "t3"]);
    assert_eq!(keys(&panel, view), ["t2", "t3"]);
    assert!(loader_armed(&panel, view), "armed for the page behind");

    assert_eq!(
        perform(&mut panel, &mut store, ChatPanelCommand::LoadOlder),
        1,
        "the next page is asked for"
    );
    land_older(
        &mut panel,
        &mut store,
        ahp_wire::client::TurnsPage {
            turns: vec![said_turn("t1", "first", "one")],
            next_cursor: None,
        },
    );
    assert!(!panel.loading_older());
    assert_eq!(panel.conversation.older(), None);
    assert_eq!(keys(&panel, view), ["t1", "t2", "t3"]);
    assert!(!loader_shown(&panel, view));

    assert_eq!(
        perform(&mut panel, &mut store, ChatPanelCommand::LoadOlder),
        0,
        "nothing older: nothing asked"
    );
}

#[test]
fn an_ask_for_older_turns_that_was_not_made_arms_the_loader_again() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:api7b");
    let view = mount(&mut panel, &mut store);
    land(
        &mut panel,
        &mut store,
        snapshot("chat:api7b", vec![said_turn("t2", "hi", "hello")], Some("c1")),
    );
    perform(&mut panel, &mut store, ChatPanelCommand::LoadOlder);
    assert!(!loader_armed(&panel, view));

    perform(
        &mut panel,
        &mut store,
        ChatPanelCommand::OlderAsked(Err("no connection".to_owned())),
    );

    assert!(!panel.loading_older());
    assert!(loader_armed(&panel, view));
    assert_eq!(
        perform(&mut panel, &mut store, ChatPanelCommand::LoadOlder),
        1,
        "the ask is made again"
    );
}

#[test]
fn a_closed_channel_fails_the_link() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:api7c");
    perform(
        &mut panel,
        &mut store,
        ChatPanelCommand::Closed("no such channel".to_owned()),
    );
    assert_eq!(panel.link(), &Link::Failed("no such channel".to_owned()));
}

#[test]
fn mark_read_by_command_applies_one_session_action() {
    let mut store = Store::new();
    let mut panel = panel(&mut store, "chat:api8");
    perform(&mut panel, &mut store, ChatPanelCommand::MarkRead);
    let requests = imba::command::Requests::drain(&mut store);
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0].id(), "session.action");
}
