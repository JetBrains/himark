// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! TEST SUPPORT: a Store with the channel effects run by hand, for a
//! test that drives channels with no application around them.

use std::future::Future;
use std::sync::Arc;
use std::task::{Context, Poll, Wake, Waker};
use std::time::{Duration, Instant};

use imba::command::{Fx, Verb};
use imba::effect::{Batch, EffectHandler, Message};
use imba::store::Store;
use imba::ui::UiCtx;

use super::{HandleReceiveFromLoop, HandleSendToLoop, LoopOutput, ReceiveFromLoopEffect, SendToLoopEffect};
use crate::client::ClientFuture;

type Lift = Box<dyn FnOnce(Box<dyn std::any::Any + Send + Sync>) -> Option<Verb> + Send>;

pub struct TestStore {
    pub store: Store,
    ui: UiCtx,

    /// The waiting for offers that are standing, one per client.
    waiting: Vec<(ClientFuture<Vec<LoopOutput>>, Lift)>,
}

struct Unpark(std::thread::Thread);

impl Wake for Unpark {
    fn wake(self: Arc<Self>) {
        self.0.unpark();
    }
}

impl Default for TestStore {
    fn default() -> Self {
        Self {
            store: Store::new(),
            ui: UiCtx::dont_use_too_slow(),
            waiting: Vec::new(),
        }
    }
}

impl TestStore {
    /// Perform `command`, then run what it pushed: a message to the
    /// loop is sent at once, in push order; a wait for offers stands
    /// until `receive`.
    pub fn run<T>(&mut self, command: impl FnOnce(&mut Store, &UiCtx, &mut Fx<'_>) -> T) -> T {
        let mut batch = Batch::new();
        let out = command(&mut self.store, &self.ui, &mut batch.effects());
        self.launch(batch);
        out
    }

    fn launch(&mut self, batch: Batch<Verb>) {
        let mut follow_ups = Vec::new();
        for message in batch.drain() {
            match message {
                Message::Launch(_, effect) | Message::Relaunch(_, _, effect) => {
                    let (is_tell, is_landings) =
                        (effect.is::<SendToLoopEffect>(), effect.is::<ReceiveFromLoopEffect>());
                    let (payload, lift) = effect.into_payload().split();
                    if is_tell {
                        let message = *payload.downcast::<SendToLoopEffect>().expect("typed above");
                        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
                        let mut sent = Box::pin(HandleSendToLoop.handle(message));
                        let _ = sent.as_mut().poll(&mut Context::from_waker(&waker));
                    } else if is_landings {
                        let wait = *payload.downcast::<ReceiveFromLoopEffect>().expect("typed above");
                        self.waiting
                            .push((Box::pin(async move { HandleReceiveFromLoop.handle(wait).await }), lift));
                    }
                }
                Message::FollowUp(verb) => follow_ups.push(verb),
                Message::Cancel(_) => {}
            }
        }
        for verb in follow_ups {
            self.perform(verb);
        }
    }

    fn perform(&mut self, verb: Verb) {
        let Verb::Once(once) = verb else {
            return;
        };
        let Some(command) = once.take() else {
            return;
        };
        let mut batch = Batch::new();
        command.perform(&mut self.store, &self.ui, &mut batch.effects());
        self.launch(batch);
    }

    /// Wait for the loop of some client to make something, and receive
    /// it. False when nothing came within `within`.
    pub fn receive(&mut self, within: Duration) -> bool {
        let waker = Waker::from(Arc::new(Unpark(std::thread::current())));
        let mut context = Context::from_waker(&waker);
        let deadline = Instant::now() + within;
        loop {
            let ready = self
                .waiting
                .iter_mut()
                .enumerate()
                .find_map(|(index, (wait, _))| match wait.as_mut().poll(&mut context) {
                    Poll::Ready(messages) => Some((index, messages)),
                    Poll::Pending => None,
                });
            if let Some((index, messages)) = ready {
                let (_, lift) = self.waiting.swap_remove(index);
                if let Some(verb) = lift(Box::new(messages)) {
                    self.perform(verb);
                }
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            std::thread::park_timeout((deadline - now).min(Duration::from_millis(20)));
        }
    }

    /// Land what the loops make until `done` holds. Panics with
    /// `what` when it does not within `within`.
    pub fn receive_until(&mut self, what: &str, within: Duration, done: impl Fn(&Store) -> bool) {
        let deadline = Instant::now() + within;
        while !done(&self.store) {
            let left = deadline.saturating_duration_since(Instant::now());
            assert!(!left.is_zero(), "never happened: {what}");
            self.receive(left.min(Duration::from_millis(100)));
        }
    }
}

/// TEST SUPPORT: the first reconcile of a channel that was subscribed
/// on `state`: from no state.
pub fn first_reconcile<S: ahp_state::WireState>(state: S) -> super::Reconcile<S> {
    super::Reconcile::<S> {
        count: 0,
        wire: state.clone(),
        old_wire: None,
        old_state: None,
        new_state: state,
        old_speculations: rpds::VectorSync::new_sync(),
        new_speculations: rpds::VectorSync::new_sync(),
    }
}

/// TEST SUPPORT: a host that a test scripts, as the line of a rebase
/// loop. It answers a subscribe with the state the test gave for the
/// channel, confirms every dispatch as it was sent, and delivers the
/// actions the test pushes.
pub struct ScriptedHost {
    state: Arc<std::sync::Mutex<ScriptedHostState>>,

    /// The channels whose subscribe the host does not answer for now
    /// (`hold`).
    held: tokio::sync::watch::Sender<std::collections::HashSet<String>>,
}

#[derive(Default)]
struct ScriptedHostState {
    served: std::collections::HashMap<String, ahp_types::state::SnapshotState>,
    events: Option<super::ConnectionEvents>,
    server_seq: u64,
    sent: Vec<(String, ahp_types::actions::StateAction)>,
    subscribed: Vec<String>,
}

impl ScriptedHostState {
    fn answer(&mut self, channel: String, events: super::ConnectionEvents) -> Result<(), String> {
        match self.served.get(&channel).cloned() {
            Some(served) => {
                events.send(super::ConnectionEvent::Subscribed {
                    connection: super::ConnectionId::default(),
                    channel,
                    state: super::ChannelState::Protocol(served),
                    server_seq: super::ServerSeq(self.server_seq),
                });
                self.events = Some(events);
                Ok(())
            }
            None => Err(format!("no such channel: {channel}")),
        }
    }
}

const SCRIPTED_CLIENT: &str = "scripted-client";

impl ScriptedHost {
    /// The host and the handle of the loop that runs on it.
    pub fn start(runtime: &tokio::runtime::Handle) -> (Arc<ScriptedHost>, super::Channels) {
        let host = Arc::new(ScriptedHost {
            state: Arc::new(std::sync::Mutex::new(ScriptedHostState::default())),
            held: tokio::sync::watch::Sender::new(std::collections::HashSet::new()),
        });
        let channels = super::Channels::start(runtime, Arc::clone(&host) as Arc<dyn super::Connection>);
        (host, channels)
    }

    /// Serve `channel`: a subscribe is answered with `state`.
    pub fn serve(&self, channel: &str, state: ahp_types::state::SnapshotState) {
        self.state
            .lock()
            .expect("host")
            .served
            .insert(channel.to_owned(), state);
    }

    /// The host applied `action` on `channel`, on its own account.
    pub fn push(&self, channel: &str, action: ahp_types::actions::StateAction) {
        let mut state = self.state.lock().expect("host");
        state.server_seq += 1;
        let envelope = ahp_types::actions::ActionEnvelope {
            channel: channel.to_owned(),
            action,
            server_seq: state.server_seq,
            origin: None,
            rejection_reason: None,
        };
        if let Some(events) = &state.events {
            events.send(super::ConnectionEvent::Envelope(envelope));
        }
    }

    /// While `channel` is held, the host does not answer a subscribe
    /// of it. The ones that came meanwhile are answered when the hold
    /// ends, with what is served then.
    pub fn hold(&self, channel: &str, held: bool) {
        self.held.send_modify(|channels| {
            if held {
                channels.insert(channel.to_owned());
            } else {
                channels.remove(channel);
            }
        });
    }

    /// Every subscribe that reached the host, in order.
    pub fn subscribed(&self) -> Vec<String> {
        self.state.lock().expect("host").subscribed.clone()
    }

    /// Every dispatch that reached the host, in order.
    pub fn sent(&self) -> Vec<(String, ahp_types::actions::StateAction)> {
        self.state.lock().expect("host").sent.clone()
    }
}

impl super::Connection for ScriptedHost {
    fn client_id(&self) -> String {
        SCRIPTED_CLIENT.to_owned()
    }

    fn subscribe(&self, channel: String, events: super::ConnectionEvents) -> ClientFuture<Result<(), String>> {
        let mut state = self.state.lock().expect("host");
        state.subscribed.push(channel.clone());
        if !self.held.borrow().contains(&channel) {
            return Box::pin(std::future::ready(state.answer(channel, events)));
        }
        let state = Arc::clone(&self.state);
        let mut held = self.held.subscribe();
        Box::pin(async move {
            let _ = held.wait_for(|held| !held.contains(&channel)).await;
            state.lock().expect("host").answer(channel, events)
        })
    }

    fn unsubscribe(&self, _channel: String) -> ClientFuture<()> {
        Box::pin(std::future::ready(()))
    }

    fn send(
        &self,
        _connection: super::ConnectionId,
        channel: String,
        client_seq: super::ClientSeq,
        action: Arc<ahp_types::actions::StateAction>,
    ) -> ClientFuture<()> {
        let mut state = self.state.lock().expect("host");
        state.sent.push((channel.clone(), (*action).clone()));
        state.server_seq += 1;
        let envelope = ahp_types::actions::ActionEnvelope {
            channel,
            action: (*action).clone(),
            server_seq: state.server_seq,
            origin: Some(ahp_types::actions::ActionOrigin {
                client_id: SCRIPTED_CLIENT.to_owned(),
                client_seq: client_seq.0 as i64,
            }),
            rejection_reason: None,
        };
        if let Some(events) = &state.events {
            events.send(super::ConnectionEvent::Envelope(envelope));
        }
        Box::pin(std::future::ready(()))
    }
}
