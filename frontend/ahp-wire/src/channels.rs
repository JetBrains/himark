// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Channels (docs/channels.md): the Store's record of every
//! subscribed channel, the rebase loop that owns the logs and writes
//! to the wire, and the two ways across — dispatch and offer.
//!
//! A feature calls `subscribe` with its offer function, `apply` with
//! an action, and `unsubscribe`. Nothing else here is its business.

use std::any::Any;
use std::collections::HashMap;
use std::sync::Arc;

use ahp_state::{Action, FromSnapshot, WireState};
use ahp_types::actions::{ActionEnvelope, StateAction};
use ahp_types::common::Uri;
use ahp_types::state::SnapshotState;
use imba::command::{DynamicOnceCommand, Fx, OneShot, Verb};
use imba::effect::{AnyEffect, Effect, EffectHandler, Effects};
use imba::store::Store;
use imba::ui::UiCtx;
use rebase::channel::{Channel, Envelope, Outgoing};
pub use rebase::channel::{ClientSeq, ServerSeq};
use rpds::{HashTrieMapSync, HashTrieSetSync, VectorSync};
use tokio::sync::mpsc::{UnboundedReceiver, UnboundedSender};

use crate::client::{ChannelUri, ClientFuture, HostId, Servers};

#[cfg(any(test, feature = "test-support"))]
pub mod testing;

/// A message from the rebase loop about a channel whose wire state is
/// `S`: the actions that the host applied, or a speculation that is
/// gone.
pub type Offer<S> = rebase::channel::Offer<Action<S>>;

/// A message from the rebase loop about a channel whose wire state is
/// `S`: the host gave a state, and the actions that led to it are
/// lost.
pub type Reconcile<S> = rebase::channel::Reconcile<Action<S>>;

type Update<S> = rebase::channel::Update<Action<S>>;

/// The policy that carries local state across a change of the wire
/// state. It is given at subscribe and called in a command, in the
/// order the loop made its messages.
pub trait OfferFunction<S: WireState>: Send + Sync + 'static {
    /// The host applied actions, or a speculation is gone.
    fn offer(&self, store: &mut Store, ui: &UiCtx, fx: &mut Fx<'_>, offer: &Offer<S>);

    /// The host gave a state: build local state from it. The first
    /// call for a channel is from no state.
    fn reconcile(&self, store: &mut Store, ui: &UiCtx, fx: &mut Fx<'_>, reconcile: &Reconcile<S>);

    /// The channel ended on the host, or was never there: the
    /// subscribe was refused, or a reconnect found it gone. The record
    /// is removed before this is called.
    fn closed(&self, store: &mut Store, ui: &UiCtx, fx: &mut Fx<'_>, reason: &str) {
        let _ = (store, ui, fx, reason);
    }
}

// ─── The connection ──────────────────────────────────────────────────

/// What the rebase loop needs of a connection to one host. The wire
/// is one; a test scripts another.
pub trait Connection: Send + Sync + 'static {
    /// The id that the host puts in the `origin` of the envelope that
    /// answers a dispatch of this client.
    fn client_id(&self) -> String;

    /// Subscribe a channel. On success the connection has sent
    /// `ConnectionEvent::Subscribed`, and sends every envelope of the
    /// channel after it. An error is the host's refusal, or no
    /// connection for longer than the wire waits.
    fn subscribe(&self, channel: Uri, events: ConnectionEvents)
        -> ClientFuture<Result<(), String>>;

    /// The future resolves when the unsubscribe is written, or the
    /// connection is gone: a subscribe of the same channel after it is
    /// written after it.
    fn unsubscribe(&self, channel: Uri) -> ClientFuture<()>;

    /// Write one dispatch on `connection`. It has no result. With
    /// that connection gone it is dropped, even when another one
    /// stands by then: the loop sends it again when it hears of the
    /// reconnect, and must not send it twice.
    fn send(
        &self,
        connection: ConnectionId,
        channel: Uri,
        client_seq: ClientSeq,
        action: Arc<StateAction>,
    ) -> ClientFuture<()>;
}

/// One connection of a client to its host, among those it has had.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ConnectionId(pub u64);

/// What a connection tells the loop.
pub enum ConnectionEvent {
    /// The host answered a subscribe with the state of the channel.
    Subscribed {
        /// The connection that the subscribe was answered on.
        connection: ConnectionId,
        channel: Uri,
        state: ChannelState,
        server_seq: ServerSeq,
    },

    Envelope(ActionEnvelope),

    /// A reconnect is about to ask the host for the channels of the
    /// loop: which are they?
    ListChannels(tokio::sync::oneshot::Sender<Vec<Uri>>),

    Reconnected(Reconnected),
}

/// The state of a channel as a host gives it.
pub enum ChannelState {
    /// A state that the protocol specifies.
    Protocol(SnapshotState),

    /// The state of an extension's channel, as it came: the channel's
    /// kind reads it.
    Extension(serde_json::Value),
}

/// The state that a reconnect answered for one channel.
pub struct ChannelSnapshot {
    pub channel: Uri,
    pub state: ChannelState,

    /// The number of the last action applied to the state.
    pub server_seq: ServerSeq,
}

/// The host's answer to a reconnect, for the channels of the loop.
pub struct Reconnected {
    /// The connection that replaced the lost one.
    pub connection: ConnectionId,

    /// The channels that the reconnect asked for.
    pub channels: Vec<Uri>,

    /// The host counts from before the client's cursor: it was
    /// restarted, and no sequence number of the old count means
    /// anything.
    pub restarted: bool,

    pub result: ReconnectResult,
}

pub enum ReconnectResult {
    /// The actions missed, in order, and the channels that the host
    /// no longer has.
    Replay {
        actions: Vec<ActionEnvelope>,
        missing: Vec<Uri>,
    },

    /// The state of each channel; the actions that led to it are
    /// lost. A channel with no snapshot is gone.
    Snapshots(Vec<ChannelSnapshot>),
}

/// Where a connection sends its events.
#[derive(Clone)]
pub struct ConnectionEvents(UnboundedSender<LoopInput>);

impl ConnectionEvents {
    pub fn send(&self, event: ConnectionEvent) {
        let _ = self.0.send(LoopInput::Connection(event));
    }
}

// ─── The loop ────────────────────────────────────────────────────────

/// What the loop takes in.
pub enum LoopInput {
    Ui(UiMessage),
    Connection(ConnectionEvent),
    SubscribeRefused { channel: Uri, reason: String },
}

/// What the UI sends the loop.
pub enum UiMessage {
    Subscribe {
        channel: Uri,
        make: MakeChannel,
    },
    Unsubscribe {
        channel: Uri,

        /// Answered when the unsubscribe is written: the host is asked
        /// nothing about the channel before that.
        done: Option<tokio::sync::oneshot::Sender<()>>,
    },

    /// What the UI dispatched, as the channel's kind reads it: for a
    /// state of the protocol, `ProtocolDispatch`.
    Dispatch { channel: Uri, dispatch: Erased },

    /// Answer when the host has answered everything dispatched on the
    /// channel before this. Dropped unanswered when the channel is
    /// not subscribed.
    Settled {
        channel: Uri,
        done: tokio::sync::oneshot::Sender<()>,
    },

    /// The UI took the offer or the reconcile made at this count.
    Took {
        channel: Uri,
        count: u64,
    },
}

/// What the loop sends the UI.
pub enum LoopOutput {
    /// An offer or a reconcile of a channel, its wire state's type
    /// erased.
    Update { channel: Uri, update: Erased },
    Closed { channel: Uri, reason: String },
}

/// A value whose type the receiver knows from the channel's kind.
pub type Erased = Box<dyn Any + Send + Sync>;

/// Make the log of a channel from the state that the host answered a
/// subscribe with; nothing when the state is of another kind.
pub type MakeChannel = fn(ChannelState, ServerSeq) -> Option<Box<dyn ErasedChannel>>;

/// What the UI dispatches on a channel of a state of the protocol: an
/// action that it applied to the state it stood on, and the state
/// that gave.
struct ProtocolDispatch<S> {
    after: S,
    action: Arc<StateAction>,
}

/// The loop's subscription of one channel.
enum Subscription {
    /// Subscribed by the UI, not yet answered by the host.
    Subscribing(MakeChannel),

    Subscribed {
        channel: Box<dyn ErasedChannel>,

        /// The highest sequence number of the host applied here.
        last_server_seq: ServerSeq,
    },
}

/// One channel's log in the loop, its kind erased. A state of the
/// protocol is `Channel<Action<S>>`; an extension brings its own.
pub trait ErasedChannel: Send {
    /// Answers the action to send, if one is.
    fn dispatch(&mut self, client_seq: ClientSeq, dispatch: Erased) -> Option<Arc<StateAction>>;

    fn took(&mut self, count: u64);

    fn envelope(
        &mut self,
        server_seq: ServerSeq,
        own: Option<ClientSeq>,
        rejected: bool,
        action: StateAction,
    );

    /// Answers the speculations to send again, in order.
    fn replay(&mut self, envelopes: Vec<Envelope<StateAction>>) -> Vec<Outgoing<Arc<StateAction>>>;

    /// False when the state is of another kind.
    fn snapshot(&mut self, state: ChannelState, server_seq: ServerSeq) -> bool;

    /// Apply every waiting speculation again. Answers the actions to
    /// send, in order: those that came out other than they were sent.
    fn apply_again(&mut self) -> Vec<Outgoing<Arc<StateAction>>>;

    /// What the UI is due, as the record of the channel reads it.
    fn update(&mut self) -> Option<Erased>;

    /// The dispatches that the host has not answered.
    fn unanswered(&self) -> usize;

    /// Whether the channel of this name is the same channel on a host
    /// that was restarted. A host keeps a session; what it holds in
    /// memory alone is gone, and the name may be another's.
    fn outlives_host(&self) -> bool {
        true
    }
}

/// The state of the protocol that a channel of `S` stands on.
fn protocol_state<S: FromSnapshot>(state: ChannelState) -> Option<S> {
    match state {
        ChannelState::Protocol(state) => Some(S::of_wire(S::from_snapshot(state)?)),
        ChannelState::Extension(_) => None,
    }
}

fn make_channel<S: FromSnapshot>(
    state: ChannelState,
    server_seq: ServerSeq,
) -> Option<Box<dyn ErasedChannel>> {
    let state = protocol_state::<S>(state)?;
    Some(Box::new(Channel::<Action<S>>::new(state, server_seq)))
}

impl<S: FromSnapshot> ErasedChannel for Channel<Action<S>> {
    fn dispatch(&mut self, client_seq: ClientSeq, dispatch: Erased) -> Option<Arc<StateAction>> {
        let ProtocolDispatch { after, action } = *dispatch.downcast::<ProtocolDispatch<S>>().ok()?;
        let action = Action::shared(action);
        Channel::dispatch(self, client_seq, after, action.clone(), action)
            .map(|outgoing| Arc::clone(outgoing.action.arc()))
    }

    fn took(&mut self, count: u64) {
        Channel::took(self, count);
    }

    fn envelope(
        &mut self,
        server_seq: ServerSeq,
        own: Option<ClientSeq>,
        rejected: bool,
        action: StateAction,
    ) {
        Channel::envelope(self, server_seq, own, rejected, Action::new(action));
    }

    fn replay(&mut self, envelopes: Vec<Envelope<StateAction>>) -> Vec<Outgoing<Arc<StateAction>>> {
        let envelopes = envelopes.into_iter().map(|envelope| Envelope {
            server_seq: envelope.server_seq,
            own: envelope.own,
            rejected: envelope.rejected,
            action: Action::new(envelope.action),
        });
        Channel::replay(self, envelopes)
            .into_iter()
            .map(for_wire)
            .collect()
    }

    fn snapshot(&mut self, state: ChannelState, server_seq: ServerSeq) -> bool {
        match protocol_state::<S>(state) {
            Some(state) => {
                Channel::snapshot(self, state, server_seq);
                true
            }
            None => false,
        }
    }

    fn apply_again(&mut self) -> Vec<Outgoing<Arc<StateAction>>> {
        Channel::apply_again(self)
            .into_iter()
            .map(for_wire)
            .collect()
    }

    fn update(&mut self) -> Option<Erased> {
        Channel::update(self).map(|update| Box::new(update) as Erased)
    }

    fn unanswered(&self) -> usize {
        Channel::unanswered(self)
    }
}

fn for_wire<S>(outgoing: Outgoing<Action<S>>) -> Outgoing<Arc<StateAction>> {
    Outgoing {
        client_seq: outgoing.client_seq,
        action: Arc::clone(outgoing.action.arc()),
    }
}

/// One ahp client's rebase loop, as the UI holds it: where its
/// messages to the loop go, and where the loop's messages wait.
#[derive(Clone)]
pub struct Channels {
    input: UnboundedSender<LoopInput>,
    output: Arc<tokio::sync::Mutex<UnboundedReceiver<LoopOutput>>>,
}

/// The loop numbers its dispatches itself, apart from the numbers
/// that the `ahp` client gives to a dispatch made beside the loop: an
/// answer to one of those is never taken for an answer to a
/// speculation.
const FIRST_CLIENT_SEQ: u64 = 1 << 32;

impl Channels {
    /// Start the loop of `connection` on the runtime.
    pub fn start(runtime: &tokio::runtime::Handle, connection: Arc<dyn Connection>) -> Self {
        let (channels, input, output) = Self::unstarted();
        runtime.spawn(channels.clone().run(connection, input, output));
        channels
    }

    /// The handle with its loop not running yet: a connection that
    /// holds the handle itself is built between the two.
    pub fn unstarted() -> (
        Self,
        UnboundedReceiver<LoopInput>,
        UnboundedSender<LoopOutput>,
    ) {
        let (input, loop_input) = tokio::sync::mpsc::unbounded_channel();
        let (loop_output, output) = tokio::sync::mpsc::unbounded_channel();
        let channels = Self {
            input,
            output: Arc::new(tokio::sync::Mutex::new(output)),
        };
        (channels, loop_input, loop_output)
    }

    /// A client with no channels: nothing subscribed on it is ever
    /// answered.
    pub fn none() -> Self {
        let (channels, loop_input, loop_output) = Self::unstarted();
        // Kept open, so that a wait for the loop's messages waits
        // instead of ending.
        std::mem::forget((loop_input, loop_output));
        channels
    }

    pub fn connection_events(&self) -> ConnectionEvents {
        ConnectionEvents(self.input.clone())
    }

    /// The subscribed channels of the loop, for the reconnect that
    /// asks the host for them.
    pub async fn subscribed_channels(&self) -> Vec<Uri> {
        let (ask, answer) = tokio::sync::oneshot::channel();
        self.connection_events()
            .send(ConnectionEvent::ListChannels(ask));
        answer.await.unwrap_or_default()
    }

    /// Send a message to the loop. It takes the messages of one
    /// sender in the order they were sent.
    pub fn send(&self, message: UiMessage) {
        let _ = self.input.send(LoopInput::Ui(message));
    }

    /// The messages that the loop made since the last call; waits
    /// while there are none.
    fn receive(&self) -> ClientFuture<Vec<LoopOutput>> {
        let output = Arc::clone(&self.output);
        Box::pin(async move {
            let mut output = output.lock().await;
            let mut batch = Vec::new();
            output.recv_many(&mut batch, 256).await;
            batch
        })
    }

    /// The rebase loop: the one owner of every log of this client and
    /// the one writer to its wire.
    pub async fn run(
        self,
        connection: Arc<dyn Connection>,
        mut input: UnboundedReceiver<LoopInput>,
        output: UnboundedSender<LoopOutput>,
    ) {
        let client_id = connection.client_id();
        let mut subscriptions: HashMap<Uri, Subscription> = HashMap::new();
        let mut next_client_seq = FIRST_CLIENT_SEQ;
        // The connection that the loop has heard of last: the one its
        // dispatches are written on.
        let mut connection_id = ConnectionId::default();
        // The unsubscribes being written: a subscribe of the same
        // channel is written after its unsubscribe.
        let mut unsubscribing: HashMap<Uri, tokio::task::JoinHandle<()>> = HashMap::new();
        // Who waits for a channel to have nothing unanswered.
        let mut settling: HashMap<Uri, Vec<tokio::sync::oneshot::Sender<()>>> = HashMap::new();
        while let Some(message) = input.recv().await {
            // The channels that this message may have left with
            // something for the UI.
            let changed: Vec<Uri> = match message {
                LoopInput::Ui(UiMessage::Subscribe { channel, make }) => {
                    if subscriptions.contains_key(&channel) {
                        tracing::warn!(target: "ahp_wire", %channel, "channel subscribed twice: the first subscription stands");
                        continue;
                    }
                    subscriptions.insert(channel.clone(), Subscription::Subscribing(make));
                    let unsubscribed = unsubscribing.remove(&channel);
                    let (connection, events) = (Arc::clone(&connection), self.connection_events());
                    let input = self.input.clone();
                    tokio::spawn(async move {
                        if let Some(unsubscribed) = unsubscribed {
                            let _ = unsubscribed.await;
                        }
                        if let Err(reason) = connection.subscribe(channel.clone(), events).await {
                            let _ = input.send(LoopInput::SubscribeRefused { channel, reason });
                        }
                    });
                    Vec::new()
                }
                LoopInput::Ui(UiMessage::Unsubscribe { channel, done }) => {
                    if subscriptions.remove(&channel).is_some() {
                        settling.remove(&channel);
                        let written = connection.unsubscribe(channel.clone());
                        let unsubscribed = tokio::spawn(async move {
                            written.await;
                            if let Some(done) = done {
                                let _ = done.send(());
                            }
                        });
                        unsubscribing.insert(channel, unsubscribed);
                    }
                    Vec::new()
                }
                LoopInput::Ui(UiMessage::Settled { channel, done }) => {
                    if matches!(subscriptions.get(&channel), Some(Subscription::Subscribed { .. })) {
                        settling.entry(channel.clone()).or_default().push(done);
                    }
                    vec![channel]
                }
                LoopInput::Ui(UiMessage::Dispatch { channel, dispatch }) => {
                    let Some(Subscription::Subscribed { channel: log, .. }) = subscriptions.get_mut(&channel)
                    else {
                        continue;
                    };
                    let client_seq = ClientSeq(next_client_seq);
                    next_client_seq += 1;
                    if let Some(action) = log.dispatch(client_seq, dispatch) {
                        connection
                            .send(connection_id, channel.clone(), client_seq, action)
                            .await;
                    }
                    vec![channel]
                }
                LoopInput::Ui(UiMessage::Took { channel, count }) => {
                    let Some(Subscription::Subscribed { channel: log, .. }) = subscriptions.get_mut(&channel)
                    else {
                        continue;
                    };
                    log.took(count);
                    vec![channel]
                }
                LoopInput::SubscribeRefused { channel, reason } => {
                    if matches!(subscriptions.get(&channel), Some(Subscription::Subscribing(_))) {
                        subscriptions.remove(&channel);
                        let _ = output.send(LoopOutput::Closed { channel, reason });
                    }
                    Vec::new()
                }
                LoopInput::Connection(ConnectionEvent::Subscribed {
                    connection: answered_on,
                    channel,
                    state,
                    server_seq,
                }) => {
                    // A reconnect is heard of before any subscribe on
                    // its connection is answered; the first connection
                    // is heard of here.
                    connection_id = connection_id.max(answered_on);
                    let Some(Subscription::Subscribing(make)) = subscriptions.get(&channel) else {
                        continue;
                    };
                    match make(state, server_seq) {
                        Some(log) => {
                            subscriptions.insert(
                                channel.clone(),
                                Subscription::Subscribed {
                                    channel: log,
                                    last_server_seq: server_seq,
                                },
                            );
                            vec![channel]
                        }
                        None => {
                            subscriptions.remove(&channel);
                            tokio::spawn(connection.unsubscribe(channel.clone()));
                            let _ = output.send(LoopOutput::Closed {
                                channel,
                                reason: "the host answered a state of another kind".to_owned(),
                            });
                            Vec::new()
                        }
                    }
                }
                LoopInput::Connection(ConnectionEvent::Envelope(envelope)) => {
                    let Some(Subscription::Subscribed {
                        channel: log,
                        last_server_seq,
                    }) = subscriptions.get_mut(&envelope.channel)
                    else {
                        continue;
                    };
                    let channel = envelope.channel.clone();
                    let Some(envelope) = fresh(envelope, &client_id, last_server_seq) else {
                        continue;
                    };
                    log.envelope(
                        envelope.server_seq,
                        envelope.own,
                        envelope.rejected,
                        envelope.action,
                    );
                    vec![channel]
                }
                LoopInput::Connection(ConnectionEvent::ListChannels(answer)) => {
                    let subscribed = subscriptions
                        .iter()
                        .filter(|(_, subscription)| matches!(subscription, Subscription::Subscribed { .. }))
                        .map(|(channel, _)| channel.clone())
                        .collect();
                    let _ = answer.send(subscribed);
                    Vec::new()
                }
                LoopInput::Connection(ConnectionEvent::Reconnected(reconnected)) => {
                    connection_id = reconnected.connection;
                    let (changed, unanswered, refused) =
                        reconnect(&mut subscriptions, reconnected, &client_id, &output);
                    // The reconnect subscribed them on the host again.
                    for channel in refused {
                        let unsubscribed = tokio::spawn(connection.unsubscribe(channel.clone()));
                        unsubscribing.insert(channel, unsubscribed);
                    }
                    settling.retain(|channel, _| subscriptions.contains_key(channel));
                    for (channel, outgoing) in unanswered {
                        connection
                            .send(connection_id, channel, outgoing.client_seq, outgoing.action)
                            .await;
                    }
                    changed
                }
            };
            for channel in changed {
                let Some(Subscription::Subscribed { channel: log, .. }) = subscriptions.get_mut(&channel) else {
                    continue;
                };
                for outgoing in log.apply_again() {
                    connection
                        .send(
                            connection_id,
                            channel.clone(),
                            outgoing.client_seq,
                            outgoing.action,
                        )
                        .await;
                }
                if let Some(update) = log.update() {
                    let _ = output.send(LoopOutput::Update {
                        channel: channel.clone(),
                        update,
                    });
                }
                if log.unanswered() == 0 {
                    for done in settling.remove(&channel).unwrap_or_default() {
                        let _ = done.send(());
                    }
                }
            }
        }
    }
}

/// An envelope of the wire as the log takes it; nothing for a copy.
/// The host applied nothing for a rejection, so it carries the number
/// of the action before it. Any other envelope at or below the last
/// number applied is a copy: the host serves a channel once per
/// subscription on it, and a reconnect replays what a dying connection
/// delivered last.
fn fresh(
    envelope: ActionEnvelope,
    client_id: &str,
    last_server_seq: &mut ServerSeq,
) -> Option<Envelope<StateAction>> {
    let server_seq = ServerSeq(envelope.server_seq);
    let rejected = envelope.rejection_reason.is_some();
    if !rejected {
        if server_seq <= *last_server_seq {
            return None;
        }
        *last_server_seq = server_seq;
    }
    Some(Envelope {
        server_seq,
        own: envelope
            .origin
            .as_ref()
            .filter(|origin| origin.client_id == client_id)
            .map(|origin| ClientSeq(origin.client_seq as u64)),
        rejected,
        action: envelope.action,
    })
}

/// Take the host's result of a reconnect. Answers the channels that
/// may have something for the UI, the speculations that the host
/// never received, to send again in order, and the channels that the
/// host has and the loop closed.
#[allow(clippy::type_complexity)]
fn reconnect(
    subscriptions: &mut HashMap<Uri, Subscription>,
    reconnected: Reconnected,
    client_id: &str,
    output: &UnboundedSender<LoopOutput>,
) -> (Vec<Uri>, Vec<(Uri, Outgoing<Arc<StateAction>>)>, Vec<Uri>) {
    let mut gone: Vec<Uri> = Vec::new();
    let mut unanswered = Vec::new();
    // A restarted host has none of the channels that it held in
    // memory: one of the name is another channel.
    let mut refused: Vec<Uri> = Vec::new();
    if reconnected.restarted {
        for channel in &reconnected.channels {
            if let Some(Subscription::Subscribed { channel: log, .. }) = subscriptions.get(channel) {
                if !log.outlives_host() {
                    refused.push(channel.clone());
                }
            }
        }
    }
    for channel in &refused {
        if subscriptions.remove(channel).is_some() {
            let _ = output.send(LoopOutput::Closed {
                channel: channel.clone(),
                reason: "the host was restarted".to_owned(),
            });
        }
    }
    match reconnected.result {
        ReconnectResult::Replay { actions, missing } => {
            let mut replayed: HashMap<Uri, Vec<ActionEnvelope>> = HashMap::new();
            for envelope in actions {
                replayed
                    .entry(envelope.channel.clone())
                    .or_default()
                    .push(envelope);
            }
            for channel in &reconnected.channels {
                let Some(Subscription::Subscribed {
                    channel: log,
                    last_server_seq,
                }) = subscriptions.get_mut(channel)
                else {
                    continue;
                };
                if reconnected.restarted {
                    *last_server_seq = ServerSeq(0);
                }
                let missed = replayed
                    .remove(channel)
                    .unwrap_or_default()
                    .into_iter()
                    .filter_map(|envelope| fresh(envelope, client_id, last_server_seq))
                    .collect();
                for outgoing in log.replay(missed) {
                    unanswered.push((channel.clone(), outgoing));
                }
            }
            gone.extend(missing);
        }
        ReconnectResult::Snapshots(snapshots) => {
            let mut states: HashMap<Uri, ChannelSnapshot> = snapshots
                .into_iter()
                .map(|snapshot| (snapshot.channel.clone(), snapshot))
                .collect();
            for channel in &reconnected.channels {
                let Some(Subscription::Subscribed {
                    channel: log,
                    last_server_seq,
                }) = subscriptions.get_mut(channel)
                else {
                    continue;
                };
                match states.remove(channel) {
                    Some(snapshot) => {
                        *last_server_seq = snapshot.server_seq;
                        if !log.snapshot(snapshot.state, snapshot.server_seq) {
                            gone.push(channel.clone());
                            refused.push(channel.clone());
                        }
                    }
                    None => gone.push(channel.clone()),
                }
            }
        }
    }
    for channel in &gone {
        if subscriptions.remove(channel).is_some() {
            let _ = output.send(LoopOutput::Closed {
                channel: channel.clone(),
                reason: "the channel is gone on the host".to_owned(),
            });
        }
    }
    (reconnected.channels, unanswered, refused)
}

// ─── The Store ───────────────────────────────────────────────────────

/// The record of every subscribed channel, by ahp client and channel
/// URI: a URI is unique only inside one host.
#[derive(Clone, Default)]
struct Records {
    by_channel: HashTrieMapSync<RecordKey, Arc<dyn ErasedRecord>>,

    /// The clients whose loop's messages are being waited for.
    receiving: HashTrieSetSync<HostId>,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct RecordKey {
    host: HostId,
    channel: Uri,
}

impl RecordKey {
    fn new(host: HostId, channel: &ChannelUri) -> Self {
        Self {
            host,
            channel: channel.as_str().to_owned(),
        }
    }
}

struct Record<S: WireState> {
    /// Nothing until the first reconcile was taken.
    state: Option<RecordState<S>>,

    /// The actions dispatched on the channel.
    count: u64,

    function: Arc<dyn OfferFunction<S>>,
}

struct RecordState<S: WireState> {
    /// What the UI stands on.
    speculative: S,

    /// The wire state and the speculations as of the last offer or
    /// reconcile taken, with what was dispatched since.
    wire: S,
    speculations: VectorSync<Action<S>>,
}

impl<S: WireState> Record<S> {
    fn with_state(&self, state: RecordState<S>, count: u64) -> Arc<dyn ErasedRecord> {
        Arc::new(Record {
            state: Some(state),
            count,
            function: Arc::clone(&self.function),
        })
    }
}

/// The UI's side of a subscribed channel, its kind erased. A state
/// of the protocol is a `Record<S>`; an extension brings its own.
pub trait ErasedRecord: Send + Sync + 'static {
    fn as_any(&self) -> &dyn Any;

    /// Take what the loop's channel made for the UI (`update`).
    fn take(
        &self,
        store: &mut Store,
        ui: &UiCtx,
        fx: &mut Fx<'_>,
        host: HostId,
        channel: Uri,
        update: Erased,
    );

    /// The channel is gone and the record with it.
    fn closed(
        &self,
        store: &mut Store,
        ui: &UiCtx,
        fx: &mut Fx<'_>,
        host: HostId,
        channel: Uri,
        reason: &str,
    );
}

impl<S: WireState> ErasedRecord for Record<S> {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn take(
        &self,
        store: &mut Store,
        ui: &UiCtx,
        fx: &mut Fx<'_>,
        host: HostId,
        channel: Uri,
        update: Erased,
    ) {
        let Ok(update) = update.downcast::<Update<S>>() else {
            return;
        };
        let key = RecordKey { host, channel };
        // The UI dispatched since the loop made this: it has moved
        // on. The loop hears the dispatch and makes another.
        if update.count() != self.count {
            return;
        }
        let record = self.with_state(
            RecordState {
                speculative: update.new_state().clone(),
                wire: update.wire().clone(),
                speculations: update.new_speculations().clone(),
            },
            self.count,
        );
        let host = key.host;
        let channel = key.channel.clone();
        store.update::<Records>(|records| {
            records.by_channel.insert_mut(key, record);
        });
        send_to_loop(
            store,
            fx,
            host,
            UiMessage::Took {
                channel,
                count: self.count,
            },
        );
        match &*update {
            Update::<S>::Offer(offer) => self.function.offer(store, ui, fx, offer),
            Update::<S>::Reconcile(reconcile) => self.function.reconcile(store, ui, fx, reconcile),
        }
    }

    fn closed(
        &self,
        store: &mut Store,
        ui: &UiCtx,
        fx: &mut Fx<'_>,
        _host: HostId,
        _channel: Uri,
        reason: &str,
    ) {
        self.function.closed(store, ui, fx, reason);
    }
}

fn record(store: &Store, key: &RecordKey) -> Option<Arc<dyn ErasedRecord>> {
    store.get::<Records>()?.by_channel.get(key).cloned()
}

/// The rebase loop of a host's client.
pub fn loop_of(store: &Store, host: HostId) -> Option<Channels> {
    Servers::client(store, host).map(|client| client.session.channels())
}

/// Subscribe a channel of a kind of its own: `make` makes its log in
/// the loop, and `record` takes what that log makes for the UI. The
/// subscribe is sent here and now, and so must be every message of
/// the record after it: the loop takes them in the order sent.
/// Answers the loop, or nothing when the host has none or the channel
/// is subscribed.
pub fn subscribe_record(
    store: &mut Store,
    fx: &mut Fx<'_>,
    host: HostId,
    channel: &ChannelUri,
    record: Arc<dyn ErasedRecord>,
    make: MakeChannel,
) -> Option<Channels> {
    let key = RecordKey::new(host, channel);
    if self::record(store, &key).is_some() {
        return None;
    }
    let to_loop = loop_of(store, host)?;
    let receiving = store
        .get::<Records>()
        .is_some_and(|records| records.receiving.contains(&host));
    store.update::<Records>(|records| {
        records.by_channel.insert_mut(key.clone(), record);
        records.receiving.insert_mut(host);
    });
    to_loop.send(UiMessage::Subscribe {
        channel: key.channel,
        make,
    });
    if !receiving {
        receive_from_loop(store, fx, host);
    }
    Some(to_loop)
}

/// Remove the record of a channel subscribed by `subscribe_record`,
/// and unsubscribe it here and now. The answer resolves when the
/// unsubscribe is written.
pub fn unsubscribe_record(
    store: &mut Store,
    host: HostId,
    channel: &ChannelUri,
) -> Option<tokio::sync::oneshot::Receiver<()>> {
    let key = RecordKey::new(host, channel);
    self::record(store, &key)?;
    store.update::<Records>(|records| {
        records.by_channel.remove_mut(&key);
    });
    let (done, written) = tokio::sync::oneshot::channel();
    loop_of(store, host)?.send(UiMessage::Unsubscribe {
        channel: key.channel,
        done: Some(done),
    });
    Some(written)
}

fn send_to_loop<R: 'static>(
    store: &Store,
    fx: &mut Effects<'_, R>,
    host: HostId,
    message: UiMessage,
) {
    let Some(channels) = loop_of(store, host) else {
        return;
    };
    fx.push(AnyEffect::notification(SendToLoopEffect {
        channels,
        message,
    }));
}

/// Subscribe a channel of `host` whose wire state is `S`. The first
/// message is a reconcile on the host's state, from no state.
pub fn subscribe<S: FromSnapshot>(
    store: &mut Store,
    fx: &mut Fx<'_>,
    host: HostId,
    channel: &ChannelUri,
    function: Arc<dyn OfferFunction<S>>,
) {
    let key = RecordKey::new(host, channel);
    if record(store, &key).is_some() {
        tracing::warn!(target: "ahp_wire", %channel, "channel subscribed twice: the first subscription stands");
        return;
    }
    let record: Arc<dyn ErasedRecord> = Arc::new(Record::<S> {
        state: None,
        count: 0,
        function,
    });
    let receiving = store
        .get::<Records>()
        .is_some_and(|records| records.receiving.contains(&host));
    store.update::<Records>(|records| {
        records.by_channel.insert_mut(key.clone(), record);
        records.receiving.insert_mut(host);
    });
    send_to_loop(
        store,
        fx,
        host,
        UiMessage::Subscribe {
            channel: key.channel,
            make: make_channel::<S>,
        },
    );
    if !receiving {
        receive_from_loop(store, fx, host);
    }
}

/// Remove the record and the log of a channel.
pub fn unsubscribe(store: &mut Store, fx: &mut Fx<'_>, host: HostId, channel: &ChannelUri) {
    let key = RecordKey::new(host, channel);
    if record(store, &key).is_none() {
        return;
    }
    store.update::<Records>(|records| {
        records.by_channel.remove_mut(&key);
    });
    send_to_loop(
        store,
        fx,
        host,
        UiMessage::Unsubscribe {
            channel: key.channel,
            done: None,
        },
    );
}

/// The speculative state of a channel: what the UI stands on.
pub fn state<S: WireState>(store: &Store, host: HostId, channel: &ChannelUri) -> Option<S> {
    let held = record(store, &RecordKey::new(host, channel))?;
    let record = held.as_any().downcast_ref::<Record<S>>()?;
    Some(record.state.as_ref()?.speculative.clone())
}

/// Apply an action to a channel (docs/channels.md §5): to the
/// speculative state, through the offer function to local state, and
/// then to the rebase loop, which sends it. Answers false when
/// nothing was applied: the channel is not subscribed or has no state
/// yet, or the action means nothing on its state.
pub fn apply<S: WireState>(
    store: &mut Store,
    ui: &UiCtx,
    fx: &mut Fx<'_>,
    host: HostId,
    channel: &ChannelUri,
    action: StateAction,
) -> bool {
    let Some(offer) = speculate::<S, Verb>(store, fx, host, channel, action) else {
        return false;
    };
    let held = record(store, &RecordKey::new(host, channel));
    if let Some(record) = held
        .as_ref()
        .and_then(|held| held.as_any().downcast_ref::<Record<S>>())
    {
        record.function.offer(store, ui, fx, &offer);
    }
    true
}

/// `apply` for the feature that is the channel's local state, inside
/// its own command: the record moves and the dispatch leaves, and the
/// offer comes back for the caller to give to its offer function
/// itself. A command that holds its own state out of the Store cannot
/// be reached through it.
pub fn speculate<S: WireState, R: 'static>(
    store: &mut Store,
    fx: &mut Effects<'_, R>,
    host: HostId,
    channel: &ChannelUri,
    action: StateAction,
) -> Option<Offer<S>> {
    let key = RecordKey::new(host, channel);
    let Some(held) = record(store, &key) else {
        tracing::warn!(target: "ahp_wire", %channel, "action dropped: the channel is not subscribed");
        return None;
    };
    let Some(record) = held.as_any().downcast_ref::<Record<S>>() else {
        tracing::warn!(target: "ahp_wire", %channel, "action dropped: the channel holds a state of another kind");
        return None;
    };
    let Some(state) = record.state.as_ref() else {
        tracing::warn!(target: "ahp_wire", %channel, "action dropped: the channel has no state yet");
        return None;
    };
    let mut after = state.speculative.clone();
    if !after.apply(&action) {
        return None;
    }
    let action = Action::<S>::new(action);
    let speculations = state.speculations.push_back(action.clone());
    let offer = Offer::<S> {
        count: record.count + 1,
        wire: state.wire.clone(),
        old_state: state.speculative.clone(),
        new_state: after.clone(),
        old_speculations: state.speculations.clone(),
        new_speculations: speculations.clone(),
        received: VectorSync::new_sync().push_back(action.clone()),
    };
    let moved = record.with_state(
        RecordState {
            speculative: after.clone(),
            wire: state.wire.clone(),
            speculations,
        },
        record.count + 1,
    );
    let channel = key.channel.clone();
    store.update::<Records>(|records| {
        records.by_channel.insert_mut(key, moved);
    });
    send_to_loop(
        store,
        fx,
        host,
        UiMessage::Dispatch {
            channel,
            dispatch: Box::new(ProtocolDispatch {
                after,
                action: Arc::clone(action.arc()),
            }),
        },
    );
    Some(offer)
}

fn receive_from_loop(store: &Store, fx: &mut Fx<'_>, host: HostId) {
    let Some(channels) = loop_of(store, host) else {
        return;
    };
    fx.push(
        AnyEffect::new(ReceiveFromLoopEffect { channels }).map(move |messages| {
            Verb::Once(OneShot::new(
                Box::new(TakeLoopOutput { host, messages }) as Box<dyn DynamicOnceCommand>
            ))
        }),
    );
}

/// The messages of one client's loop, taken into the Store.
struct TakeLoopOutput {
    host: HostId,
    messages: Vec<LoopOutput>,
}

impl DynamicOnceCommand for TakeLoopOutput {
    /// One message per command: an offer function may answer with a
    /// command of its own (a follow-up), and that command must run on
    /// the record as this message left it, before the next message
    /// moves it. The rest follows as a follow-up, behind whatever the
    /// offer function pushed.
    fn perform(self: Box<Self>, store: &mut Store, ui: &UiCtx, fx: &mut Fx<'_>) {
        let host = self.host;
        let mut messages = self.messages.into_iter();
        match messages.next() {
            Some(LoopOutput::Update { channel, update }) => {
                let key = RecordKey { host, channel };
                if let Some(record) = record(store, &key) {
                    record.take(store, ui, fx, host, key.channel, update);
                }
            }
            Some(LoopOutput::Closed { channel, reason }) => {
                let key = RecordKey { host, channel };
                if let Some(record) = record(store, &key) {
                    store.update::<Records>(|records| {
                        records.by_channel.remove_mut(&key);
                    });
                    record.closed(store, ui, fx, host, key.channel, &reason);
                }
            }
            None => {}
        }
        let rest: Vec<LoopOutput> = messages.collect();
        if rest.is_empty() {
            receive_from_loop(store, fx, host);
        } else {
            fx.follow_up(Verb::Once(OneShot::new(Box::new(TakeLoopOutput {
                host,
                messages: rest,
            })
                as Box<dyn DynamicOnceCommand>)));
        }
    }
}

// ─── The effects ─────────────────────────────────────────────────────

/// A message to the rebase loop. Sending is all it does: it has no
/// result and cannot fail.
pub struct SendToLoopEffect {
    channels: Channels,
    message: UiMessage,
}

impl std::fmt::Display for SendToLoopEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.message {
            UiMessage::Subscribe { channel, .. } => write!(out, "subscribe {channel}"),
            UiMessage::Unsubscribe { channel, .. } => write!(out, "unsubscribe {channel}"),
            UiMessage::Dispatch { channel, .. } => write!(out, "dispatch on {channel}"),
            UiMessage::Took { channel, count } => write!(out, "took {count} of {channel}"),
            UiMessage::Settled { channel, .. } => write!(out, "settled {channel}"),
        }
    }
}

impl Effect for SendToLoopEffect {
    type Result = ();
}

pub struct HandleSendToLoop;

impl EffectHandler<SendToLoopEffect> for HandleSendToLoop {
    async fn handle(&self, effect: SendToLoopEffect) {
        effect.channels.send(effect.message);
    }
}

/// Wait for the next messages of one client's rebase loop.
pub struct ReceiveFromLoopEffect {
    channels: Channels,
}

impl std::fmt::Display for ReceiveFromLoopEffect {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("receive from the rebase loop")
    }
}

impl Effect for ReceiveFromLoopEffect {
    type Result = Vec<LoopOutput>;
}

pub struct HandleReceiveFromLoop;

impl EffectHandler<ReceiveFromLoopEffect> for HandleReceiveFromLoop {
    async fn handle(&self, effect: ReceiveFromLoopEffect) -> Vec<LoopOutput> {
        effect.channels.receive().await
    }
}

// ─── Test support ────────────────────────────────────────────────────

/// An offer function that does nothing.
#[cfg(any(test, feature = "test-support"))]
struct NoOfferFunction;

#[cfg(any(test, feature = "test-support"))]
impl<S: WireState> OfferFunction<S> for NoOfferFunction {
    fn offer(&self, _: &mut Store, _: &UiCtx, _: &mut Fx<'_>, _: &Offer<S>) {}

    fn reconcile(&self, _: &mut Store, _: &UiCtx, _: &mut Fx<'_>, _: &Reconcile<S>) {}
}

/// TEST SUPPORT: a record that stands on `state`, as if the first
/// reconcile of the channel had been taken. No loop is behind it:
/// what the host would do is played with `host_applies` and
/// `host_replaces_state`.
#[cfg(any(test, feature = "test-support"))]
pub fn subscribed_on<S: WireState>(
    store: &mut Store,
    host: HostId,
    channel: &ChannelUri,
    state: S,
) {
    let record: Arc<dyn ErasedRecord> = Arc::new(Record {
        state: Some(RecordState {
            speculative: state.clone(),
            wire: state,
            speculations: VectorSync::new_sync(),
        }),
        count: 0,
        function: Arc::new(NoOfferFunction),
    });
    store.update::<Records>(|records| {
        records
            .by_channel
            .insert_mut(RecordKey::new(host, channel), record);
    });
}

/// TEST SUPPORT: the offer that the loop makes when the host confirms
/// every speculation and then applies `actions`. The record takes it.
#[cfg(any(test, feature = "test-support"))]
pub fn host_applies<S: WireState>(
    store: &mut Store,
    host: HostId,
    channel: &ChannelUri,
    actions: impl IntoIterator<Item = StateAction>,
) -> Option<Offer<S>> {
    let key = RecordKey::new(host, channel);
    let held = record(store, &key)?;
    let record = held.as_any().downcast_ref::<Record<S>>()?;
    let state = record.state.as_ref()?;
    let mut applied = state.speculative.clone();
    let mut received = VectorSync::new_sync();
    for action in actions {
        if applied.apply(&action) {
            received.push_back_mut(Action::new(action));
        }
    }
    let offer = Offer::<S> {
        count: record.count,
        wire: applied.clone(),
        old_state: state.speculative.clone(),
        new_state: applied.clone(),
        old_speculations: VectorSync::new_sync(),
        new_speculations: VectorSync::new_sync(),
        received,
    };
    confirmed(store, key, record, applied);
    Some(offer)
}

/// TEST SUPPORT: the reconcile that the loop makes when a reconnect
/// is answered with the host's state: every speculation is dropped.
/// The record takes it.
#[cfg(any(test, feature = "test-support"))]
pub fn host_replaces_state<S: WireState>(
    store: &mut Store,
    host: HostId,
    channel: &ChannelUri,
    replacement: S,
) -> Option<Reconcile<S>> {
    let key = RecordKey::new(host, channel);
    let held = record(store, &key)?;
    let record = held.as_any().downcast_ref::<Record<S>>()?;
    let state = record.state.as_ref()?;
    let reconcile = Reconcile::<S> {
        count: record.count,
        wire: replacement.clone(),
        old_wire: Some(state.wire.clone()),
        old_state: Some(state.speculative.clone()),
        new_state: replacement.clone(),
        old_speculations: state.speculations.clone(),
        new_speculations: VectorSync::new_sync(),
    };
    confirmed(store, key, record, replacement);
    Some(reconcile)
}

/// The record standing on a state that the host confirmed whole.
#[cfg(any(test, feature = "test-support"))]
fn confirmed<S: WireState>(store: &mut Store, key: RecordKey, record: &Record<S>, state: S) {
    let moved = record.with_state(
        RecordState {
            speculative: state.clone(),
            wire: state,
            speculations: VectorSync::new_sync(),
        },
        record.count,
    );
    store.update::<Records>(|records| {
        records.by_channel.insert_mut(key, moved);
    });
}
