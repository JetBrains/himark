// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Clients on one document of a host, each through its own channel
//! (`rebase::channel::Channel`). The host is the document that the
//! agent host holds (`mirror::Document`): it applies an edit made on
//! its version, tells every client, and says nothing of any other.

use std::collections::VecDeque;

use documents::sync::{SyncEdit, SyncState};
use editor::edit_log::{EditIdentity, EditLog};
use himark_ahp_ext_types::documents::Uid;
use himark_ahp_ext_types::mirror::Document;
use operation::builder::OperationBuilder;
use rebase::channel::{Channel, ClientSeq, Envelope, Outgoing, ServerSeq, Speculation};
use rebase::Action;
use text::text::Text;

use super::{DocumentAction, DocumentEdit, DocumentState};

const OPENED: Uid = Uid(1);

struct Client {
    channel: Channel<DocumentEdit>,

    /// What the editor shows: the speculative state.
    shown: DocumentState,

    /// The edits made here.
    count: u64,

    /// The envelopes on their way here, and the edits on their way to
    /// the host: the wire, in order.
    arriving: VecDeque<Envelope<DocumentAction>>,
    leaving: VecDeque<Outgoing<DocumentAction>>,

    /// Every edit that left, for the tests to count.
    sent: usize,
}

impl Client {
    fn subscribed(text: &str) -> Self {
        let state = DocumentState {
            sync: SyncState::new(Text::from_string_exact(text), EditLog::new()),
            version: OPENED,
        };
        let mut channel = Channel::new(state.clone(), ServerSeq(0));
        let first = channel.update().expect("the first update");
        channel.took(first.count());
        Self {
            channel,
            shown: state,
            count: 0,
            arriving: VecDeque::new(),
            leaving: VecDeque::new(),
            sent: 0,
        }
    }

    fn text(&self) -> String {
        read(&self.shown.sync.text)
    }

    /// Replace `delete` bytes at `at` with `insert`, as the editor
    /// does: on the text it shows.
    fn edit(&mut self, id: u128, at: usize, delete: usize, insert: &str) {
        let text = &self.shown.sync.text;
        let mut builder = OperationBuilder::new();
        if at > 0 {
            builder.push_retain(at as u32);
        }
        if delete > 0 {
            builder.push_delete(text.view().byte_string(at, at + delete));
        }
        if !insert.is_empty() {
            builder.push_insert(insert.to_owned());
        }
        let tail = text.byte_count() - at - delete;
        if tail > 0 {
            builder.push_retain(tail as u32);
        }
        let edit = DocumentEdit {
            edit: SyncEdit::captured(
                self.shown.sync.log.clone(),
                builder.finish(),
                EditIdentity::mint(),
            ),
            id: Uid(id),
        };
        let action = edit
            .action(&self.shown)
            .and_then(|action| action.apply(&mut self.shown))
            .expect("an edit of the text shown");
        self.count += 1;
        let sent = self
            .channel
            .dispatch(ClientSeq(self.count), self.shown.clone(), edit, action);
        self.leave(sent);
    }

    fn leave(&mut self, sent: impl IntoIterator<Item = Outgoing<DocumentAction>>) {
        for outgoing in sent {
            self.sent += 1;
            self.leaving.push_back(outgoing);
        }
    }

    /// Take the next envelope, as the loop does, and what the loop
    /// then has for the editor.
    fn hear(&mut self) -> bool {
        let Some(envelope) = self.arriving.pop_front() else {
            return false;
        };
        self.channel.envelope(
            envelope.server_seq,
            envelope.own,
            envelope.rejected,
            envelope.action,
        );
        let again = self.channel.apply_again();
        self.leave(again);
        if let Some(update) = self.channel.update() {
            if update.count() == self.count {
                self.shown = update.new_state().clone();
                self.channel.took(self.count);
            }
        }
        true
    }
}

struct Host {
    document: Document,
    server_seq: u64,
}

impl Host {
    fn open(text: &str) -> Self {
        Self {
            document: Document::open(text, OPENED),
            server_seq: 0,
        }
    }

    fn text(&self) -> String {
        himark_ahp_ext_types::text::materialize(self.document.text())
    }

    /// Take the next edit of `clients[from]`. Answers whether the
    /// document applied it.
    fn receive(&mut self, clients: &mut [Client], from: usize) -> Option<bool> {
        let outgoing = clients[from].leaving.pop_front()?;
        if !self.document.dispatch(&outgoing.action.applied) {
            return Some(false);
        }
        self.server_seq += 1;
        for (index, client) in clients.iter_mut().enumerate() {
            client.arriving.push_back(Envelope {
                server_seq: ServerSeq(self.server_seq),
                own: (index == from).then_some(outgoing.client_seq),
                rejected: false,
                action: DocumentAction::of_host(outgoing.action.applied.clone()),
            });
        }
        Some(true)
    }
}

fn read(text: &Text) -> String {
    text.view().substring(0..text.byte_count() as u32)
}

/// Deliver everything, in any fair order, until nothing moves.
fn settle(host: &mut Host, clients: &mut [Client]) {
    loop {
        let mut moved = false;
        for index in 0..clients.len() {
            moved |= host.receive(clients, index).is_some();
            moved |= clients[index].hear();
        }
        if !moved {
            return;
        }
    }
}

fn assert_converged(host: &Host, clients: &[Client]) {
    for client in clients {
        assert_eq!(client.text(), host.text(), "the editor shows the host's text");
        assert_eq!(read(&client.channel.wire().sync.text), host.text());
        assert_eq!(client.channel.wire().version, host.document.version());
        assert_eq!(client.channel.unanswered(), 0, "every edit was answered");
    }
}

#[test]
fn an_edit_made_on_the_hosts_version_is_sent_once() {
    let mut host = Host::open("hello");
    let mut clients = [Client::subscribed("hello")];
    clients[0].edit(10, 5, 0, "!");

    settle(&mut host, &mut clients);
    assert_eq!(host.text(), "hello!");
    assert_eq!(clients[0].sent, 1);
    assert_converged(&host, &clients);
}

#[test]
fn an_edit_that_the_host_did_not_apply_is_sent_again_on_the_edit_that_beat_it() {
    let mut host = Host::open("hello");
    let mut clients = [Client::subscribed("hello"), Client::subscribed("hello")];
    clients[0].edit(10, 5, 0, "!");
    clients[1].edit(20, 0, 0, ">> ");

    assert_eq!(host.receive(&mut clients, 1), Some(true));
    assert_eq!(
        host.receive(&mut clients, 0),
        Some(false),
        "made on a version that the document has left: not applied, not answered"
    );
    assert!(clients[0].arriving.len() == 1, "only the edit that beat it");

    settle(&mut host, &mut clients);
    assert_eq!(host.text(), ">> hello!");
    assert_eq!(clients[0].sent, 2, "once, and once again carried over");
    assert_eq!(clients[1].sent, 1);
    assert_converged(&host, &clients);
}

#[test]
fn the_edits_after_one_that_was_not_applied_are_sent_again_with_it() {
    let mut host = Host::open("hello");
    let mut clients = [Client::subscribed("hello"), Client::subscribed("hello")];
    // Two edits, the second on the first; the other client's edit
    // touches text after both, so the second is the same operation on
    // the same base when it is applied again.
    clients[0].edit(10, 0, 0, "a");
    clients[0].edit(11, 1, 0, "b");
    clients[1].edit(20, 5, 0, "!");

    assert_eq!(host.receive(&mut clients, 1), Some(true));
    assert_eq!(host.receive(&mut clients, 0), Some(false));
    assert_eq!(host.receive(&mut clients, 0), Some(false), "its base never was");

    settle(&mut host, &mut clients);
    assert_eq!(host.text(), "abhello!");
    assert_eq!(clients[0].sent, 4);
    assert_converged(&host, &clients);
}

#[test]
fn an_edit_that_another_made_too_leaves_nothing_to_send() {
    let mut host = Host::open("hello");
    let mut clients = [Client::subscribed("hello"), Client::subscribed("hello")];
    clients[0].edit(10, 0, 5, "");
    clients[1].edit(20, 0, 5, "");

    settle(&mut host, &mut clients);
    assert_eq!(host.text(), "");
    assert_converged(&host, &clients);
}

/// Three clients type and delete at random places while the wire
/// delivers in a random order; whatever the order, they end on the
/// host's text with nothing unanswered.
#[test]
fn clients_that_edit_at_once_converge() {
    for seed in 1..=200u64 {
        let mut random = seed.wrapping_mul(0x9e37_79b9_7f4a_7c15);
        let mut next = move |bound: usize| {
            random ^= random << 13;
            random ^= random >> 7;
            random ^= random << 17;
            (random % bound.max(1) as u64) as usize
        };
        let mut host = Host::open("the quick brown fox");
        let mut clients = [
            Client::subscribed("the quick brown fox"),
            Client::subscribed("the quick brown fox"),
            Client::subscribed("the quick brown fox"),
        ];
        let mut id = 100u128;
        for _ in 0..60 {
            let index = next(clients.len());
            match next(4) {
                0 | 1 => {
                    let length = clients[index].shown.sync.text.byte_count();
                    let at = next(length + 1);
                    let delete = next((length - at).min(3) + 1);
                    let insert = ["", "x", "yz"][next(3)];
                    if delete > 0 || !insert.is_empty() {
                        id += 1;
                        clients[index].edit(id, at, delete, insert);
                    }
                }
                2 => {
                    host.receive(&mut clients, index);
                }
                _ => {
                    clients[index].hear();
                }
            }
        }
        settle(&mut host, &mut clients);
        for client in &clients {
            assert_eq!(client.text(), host.text(), "seed {seed}");
            assert_eq!(client.channel.unanswered(), 0, "seed {seed}");
            assert_eq!(client.channel.wire().version, host.document.version(), "seed {seed}");
        }
    }
}
