// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! One channel under dispatches, envelopes and reconnects
//! (docs/channels.md §6, §7). The state is a list of named notes; an
//! action names what it acts on, so one that already happened applies
//! to nothing.

use rpds::VectorSync;

use crate::channel::{
    Channel, ClientSeq, Envelope, Offer, Outgoing, Reconcile, ServerSeq, Speculation, Update,
};
use crate::Action;

type Notes = VectorSync<&'static str>;

#[derive(Clone, Debug, PartialEq)]
enum Note {
    Add(&'static str),
    Remove(&'static str),
}

impl Action for Note {
    type State = Notes;

    fn apply(self, state: &mut Notes) -> Option<Self> {
        match self {
            Note::Add(name) => {
                if state.iter().any(|held| *held == name) {
                    return None;
                }
                state.push_back_mut(name);
            }
            Note::Remove(name) => {
                if !state.iter().any(|held| *held == name) {
                    return None;
                }
                *state = state
                    .iter()
                    .filter(|held| **held != name)
                    .copied()
                    .collect();
            }
        }
        Some(self)
    }
}

/// A note is the same action on every state.
impl Speculation for Note {
    type Action = Note;

    fn action(&self, _: &Notes) -> Option<Note> {
        Some(self.clone())
    }
}

fn notes(names: &[&'static str]) -> Notes {
    names.iter().copied().collect()
}

fn list<T: Clone>(held: &VectorSync<T>) -> Vec<T> {
    held.iter().cloned().collect()
}

/// The UI's half of the dance: the speculative state it stands on and
/// the count of its dispatches.
struct Ui {
    state: Notes,
    count: u64,
    next_seq: u64,
}

impl Ui {
    /// Subscribe: the first update is a reconcile from no state.
    fn subscribed(channel: &mut Channel<Note>) -> Self {
        let first = next_reconcile(channel, "the first update");
        assert!(first.old_state.is_none(), "from no state");
        channel.took(first.count);
        Self {
            state: first.new_state,
            count: 0,
            next_seq: 1,
        }
    }

    /// §5: apply to the speculative state, then dispatch.
    fn apply(
        &mut self,
        channel: &mut Channel<Note>,
        action: Note,
    ) -> (ClientSeq, Option<Outgoing<Note>>) {
        let mut after = self.state.clone();
        let action = action.apply(&mut after).expect("the action applies here");
        self.state = after.clone();
        self.count += 1;
        let seq = ClientSeq(self.next_seq);
        self.next_seq += 1;
        (seq, channel.dispatch(seq, after, action.clone(), action))
    }

    /// Take an offer if it fits; answer whether it did.
    fn take(&mut self, channel: &mut Channel<Note>, offer: &Offer<Note>) -> bool {
        if offer.count != self.count {
            return false;
        }
        assert_eq!(
            offer.old_state, self.state,
            "an offer that fits starts where the UI stands"
        );
        self.state = offer.new_state.clone();
        channel.took(offer.count);
        true
    }

    fn take_reconcile(&mut self, channel: &mut Channel<Note>, reconcile: &Reconcile<Note>) -> bool {
        if reconcile.count != self.count {
            return false;
        }
        assert_eq!(
            reconcile.old_state.as_ref(),
            Some(&self.state),
            "a reconcile that fits starts where the UI stands"
        );
        self.state = reconcile.new_state.clone();
        channel.took(reconcile.count);
        true
    }
}

fn next_offer(channel: &mut Channel<Note>, why: &str) -> Offer<Note> {
    match channel.update() {
        Some(Update::Offer(offer)) => offer,
        Some(Update::Reconcile(_)) => panic!("a reconcile where an offer was due: {why}"),
        None => panic!("no offer: {why}"),
    }
}

fn next_reconcile(channel: &mut Channel<Note>, why: &str) -> Reconcile<Note> {
    match channel.update() {
        Some(Update::Reconcile(reconcile)) => reconcile,
        Some(Update::Offer(_)) => panic!("an offer where a reconcile was due: {why}"),
        None => panic!("no reconcile: {why}"),
    }
}

fn settle(channel: &mut Channel<Note>) -> Vec<Outgoing<Note>> {
    let mut sent = Vec::new();
    while channel.is_rebasing() {
        sent.extend(channel.step());
    }
    sent
}

#[test]
fn a_dispatch_is_sent_and_its_confirmation_offers_nothing() {
    let mut channel = Channel::new(notes(&["a"]), ServerSeq(10));
    let mut ui = Ui::subscribed(&mut channel);

    let (seq, sent) = ui.apply(&mut channel, Note::Add("b"));
    assert_eq!(
        sent,
        Some(Outgoing {
            client_seq: seq,
            action: Note::Add("b")
        })
    );
    assert!(channel.update().is_none(), "the UI applied it itself");

    channel.envelope(ServerSeq(11), Some(seq), false, Note::Add("b"));
    assert!(
        channel.update().is_none(),
        "the speculative state did not move"
    );
    assert_eq!(channel.wire(), &notes(&["a", "b"]));
    assert_eq!(channel.unanswered(), 0);
}

#[test]
fn a_foreign_action_under_a_speculation_is_offered_and_nothing_is_sent_again() {
    let mut channel = Channel::new(notes(&[]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);
    ui.apply(&mut channel, Note::Add("mine"));

    channel.envelope(ServerSeq(1), None, false, Note::Add("theirs"));
    assert!(
        settle(&mut channel).is_empty(),
        "the same action as was sent: applied again here only"
    );

    let offer = next_offer(&mut channel, "the wire state moved");
    assert_eq!(offer.wire, notes(&["theirs"]));
    assert_eq!(offer.new_state, notes(&["theirs", "mine"]));
    assert_eq!(list(&offer.received), [Note::Add("theirs")]);
    assert_eq!(list(&offer.old_speculations), [Note::Add("mine")]);
    assert_eq!(list(&offer.new_speculations), [Note::Add("mine")]);
    assert!(ui.take(&mut channel, &offer));
}

#[test]
fn an_offer_that_lost_the_race_is_dropped_and_the_next_one_fits() {
    let mut channel = Channel::new(notes(&[]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);

    channel.envelope(ServerSeq(1), None, false, Note::Add("theirs"));
    let lost = next_offer(&mut channel, "offered");

    // The UI dispatches before the offer lands: it stood on the old
    // state, and the dispatch reaches the loop behind the offer.
    let (seq, sent) = ui.apply(&mut channel, Note::Add("mine"));
    assert_eq!(
        sent,
        Some(Outgoing {
            client_seq: seq,
            action: Note::Add("mine")
        }),
        "applied again on the state the loop holds, and sent"
    );
    assert!(!ui.take(&mut channel, &lost), "the UI has moved on");

    let offer = next_offer(&mut channel, "a new offer is owed");
    assert_eq!(offer.count, 1);
    assert_eq!(offer.new_state, notes(&["theirs", "mine"]));
    assert_eq!(list(&offer.received), [Note::Add("theirs")]);
    assert!(ui.take(&mut channel, &offer));
    assert_eq!(ui.state, notes(&["theirs", "mine"]));
}

#[test]
fn offers_come_one_at_a_time_and_each_starts_where_the_last_ends() {
    let mut channel = Channel::new(notes(&[]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);

    channel.envelope(ServerSeq(1), None, false, Note::Add("one"));
    let first = next_offer(&mut channel, "offered");
    channel.envelope(ServerSeq(2), None, false, Note::Add("two"));
    assert!(channel.update().is_none(), "the first is not taken yet");

    assert!(ui.take(&mut channel, &first));
    let second = next_offer(&mut channel, "owed since");
    assert_eq!(second.old_state, notes(&["one"]));
    assert_eq!(list(&second.received), [Note::Add("two")]);
    assert!(ui.take(&mut channel, &second));
}

#[test]
fn a_rejection_is_an_undo() {
    let mut channel = Channel::new(notes(&["a"]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);
    let (first, _) = ui.apply(&mut channel, Note::Add("refused"));
    ui.apply(&mut channel, Note::Add("kept"));

    channel.envelope(ServerSeq(1), Some(first), true, Note::Add("refused"));
    settle(&mut channel);

    let offer = next_offer(&mut channel, "the speculative state moved");
    assert_eq!(
        offer.wire,
        notes(&["a"]),
        "a rejected action is applied by nobody"
    );
    assert_eq!(offer.new_state, notes(&["a", "kept"]));
    assert_eq!(
        list(&offer.old_speculations),
        [Note::Add("refused"), Note::Add("kept")]
    );
    assert_eq!(list(&offer.new_speculations), [Note::Add("kept")]);
    assert!(offer.received.is_empty(), "nothing was received");
    assert!(ui.take(&mut channel, &offer));
}

#[test]
fn the_host_may_answer_with_another_action_than_it_was_sent() {
    let mut channel = Channel::new(notes(&[]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);
    let (seq, _) = ui.apply(&mut channel, Note::Add("started"));

    channel.envelope(ServerSeq(1), Some(seq), false, Note::Add("queued"));
    settle(&mut channel);

    let offer = next_offer(&mut channel, "the speculative state moved");
    assert_eq!(offer.new_state, notes(&["queued"]));
    assert_eq!(list(&offer.old_speculations), [Note::Add("started")]);
    assert!(offer.new_speculations.is_empty());
    assert_eq!(list(&offer.received), [Note::Add("queued")]);
    assert!(ui.take(&mut channel, &offer));
}

#[test]
fn a_replay_confirms_what_arrived_and_sends_the_rest_again() {
    let mut channel = Channel::new(notes(&[]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);
    let (arrived, _) = ui.apply(&mut channel, Note::Add("arrived"));
    let (lost, _) = ui.apply(&mut channel, Note::Add("lost"));
    let (later, _) = ui.apply(&mut channel, Note::Add("later"));

    // The connection was cut. The host had applied the first.
    let again = channel.replay([
        Envelope {
            server_seq: ServerSeq(1),
            own: Some(arrived),
            rejected: false,
            action: Note::Add("arrived"),
        },
        Envelope {
            server_seq: ServerSeq(2),
            own: None,
            rejected: false,
            action: Note::Add("theirs"),
        },
    ]);
    assert_eq!(
        again,
        [
            Outgoing {
                client_seq: lost,
                action: Note::Add("lost"),
            },
            Outgoing {
                client_seq: later,
                action: Note::Add("later"),
            },
        ],
        "in the order they were applied, under the numbers they had"
    );

    let offer = next_offer(&mut channel, "the foreign action");
    assert_eq!(offer.new_state, notes(&["arrived", "theirs", "lost", "later"]));
    assert_eq!(list(&offer.received), [Note::Add("theirs")]);
    assert_eq!(
        list(&offer.new_speculations),
        [Note::Add("lost"), Note::Add("later")]
    );
    assert!(!offer.undoes());
    assert!(ui.take(&mut channel, &offer));

    // The host answers the ones sent again like any dispatch.
    channel.envelope(ServerSeq(3), Some(lost), false, Note::Add("lost"));
    channel.envelope(ServerSeq(4), Some(later), false, Note::Add("later"));
    assert!(channel.update().is_none());
    assert_eq!(channel.unanswered(), 0);
}

#[test]
fn a_replay_of_nothing_sends_every_speculation_again_and_offers_nothing() {
    let mut channel = Channel::new(notes(&[]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);
    let (offline, _) = ui.apply(&mut channel, Note::Add("offline"));

    let again = channel.replay([]);
    assert_eq!(
        again,
        [Outgoing {
            client_seq: offline,
            action: Note::Add("offline"),
        }]
    );
    assert!(channel.update().is_none(), "the UI stands where it stood");
}

#[test]
fn a_replay_that_rejects_a_speculation_undoes_it() {
    let mut channel = Channel::new(notes(&[]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);
    let (refused, _) = ui.apply(&mut channel, Note::Add("refused"));

    let again = channel.replay([Envelope {
        server_seq: ServerSeq(0),
        own: Some(refused),
        rejected: true,
        action: Note::Add("refused"),
    }]);
    assert!(again.is_empty());
    let offer = next_offer(&mut channel, "the undo");
    assert!(offer.undoes());
    assert_eq!(offer.new_state, notes(&[]));
    assert!(ui.take(&mut channel, &offer));
}

#[test]
fn a_snapshot_is_a_reconcile_that_carries_what_the_ui_stood_on() {
    let mut channel = Channel::new(notes(&["a"]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);
    ui.apply(&mut channel, Note::Add("unsent"));

    channel.snapshot(notes(&["a", "b", "c"]), ServerSeq(900));
    let reconcile = next_reconcile(&mut channel, "the host gave a state");
    assert_eq!(reconcile.old_wire, Some(notes(&["a"])));
    assert_eq!(reconcile.old_state, Some(notes(&["a", "unsent"])));
    assert_eq!(list(&reconcile.old_speculations), [Note::Add("unsent")]);
    assert_eq!(reconcile.new_state, notes(&["a", "b", "c"]));
    assert_eq!(reconcile.wire, notes(&["a", "b", "c"]));
    assert!(reconcile.new_speculations.is_empty());
    assert!(ui.take_reconcile(&mut channel, &reconcile));

    // The offers after it carry actions again.
    channel.envelope(ServerSeq(901), None, false, Note::Add("d"));
    let next = next_offer(&mut channel, "offered");
    assert_eq!(list(&next.received), [Note::Add("d")]);
}

#[test]
fn a_dispatch_made_before_a_reconnect_was_taken_is_applied_on_the_new_state() {
    let mut channel = Channel::new(notes(&["a"]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);

    channel.snapshot(notes(&["b"]), ServerSeq(900));
    let lost = next_reconcile(&mut channel, "the host gave a state");
    // Removing "a" means nothing on the host's state: not recorded,
    // not sent. The reconcile that follows undoes it in the UI.
    let (_, sent) = ui.apply(&mut channel, Note::Remove("a"));
    assert_eq!(sent, None);
    assert!(!ui.take_reconcile(&mut channel, &lost));

    let reconcile = next_reconcile(&mut channel, "due again");
    assert_eq!(list(&reconcile.old_speculations), [Note::Remove("a")]);
    assert!(reconcile.new_speculations.is_empty());
    assert_eq!(reconcile.new_state, notes(&["b"]));
    assert!(ui.take_reconcile(&mut channel, &reconcile));
}

#[test]
fn a_confirmed_speculation_is_no_speculation_of_a_later_offer() {
    let mut channel = Channel::new(notes(&[]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);
    let (seq, _) = ui.apply(&mut channel, Note::Add("mine"));
    channel.envelope(ServerSeq(1), Some(seq), false, Note::Add("mine"));

    channel.envelope(ServerSeq(2), None, false, Note::Add("theirs"));
    let offer = next_offer(&mut channel, "offered");
    assert!(
        offer.old_speculations.is_empty(),
        "a confirmed action must not read as undone"
    );
    assert_eq!(offer.old_state, notes(&["mine"]));
    assert!(ui.take(&mut channel, &offer));
}

#[test]
fn a_snapshot_behind_an_offer_in_flight_is_still_a_reconcile() {
    let mut channel = Channel::new(notes(&[]), ServerSeq(0));
    let mut ui = Ui::subscribed(&mut channel);

    channel.envelope(ServerSeq(1), None, false, Note::Add("one"));
    let first = next_offer(&mut channel, "offered");
    channel.snapshot(notes(&["x"]), ServerSeq(900));
    assert!(channel.update().is_none(), "the first is not taken yet");

    assert!(ui.take(&mut channel, &first));
    let second = next_reconcile(&mut channel, "taking the first did not cover the state");
    assert_eq!(second.old_state, Some(notes(&["one"])));
    assert_eq!(second.new_state, notes(&["x"]));
    assert!(ui.take_reconcile(&mut channel, &second));

    channel.envelope(ServerSeq(901), None, false, Note::Add("y"));
    let third = next_offer(&mut channel, "offered");
    assert_eq!(list(&third.received), [Note::Add("y")]);
}

/// A page that its host writes to only from the version it holds: a
/// line names the version it was written on, and gives the next.
#[derive(Clone, Debug, PartialEq)]
struct Page {
    version: u32,
    lines: VectorSync<&'static str>,
}

#[derive(Clone, Debug, PartialEq)]
struct Line {
    base: u32,
    id: u32,
    text: &'static str,
}

/// A line to write, on whatever version the page has.
#[derive(Clone)]
struct Write {
    id: u32,
    text: &'static str,
}

impl Action for Line {
    type State = Page;

    fn apply(self, page: &mut Page) -> Option<Self> {
        if self.base != page.version {
            return None;
        }
        page.lines.push_back_mut(self.text);
        page.version = self.id;
        Some(self)
    }
}

impl Speculation for Write {
    type Action = Line;

    fn action(&self, page: &Page) -> Option<Line> {
        Some(Line {
            base: page.version,
            id: self.id,
            text: self.text,
        })
    }
}

/// A subscribed page whose first reconcile the UI took.
fn page() -> (Channel<Write>, Page) {
    let page = Page {
        version: 0,
        lines: VectorSync::new_sync(),
    };
    let mut channel = Channel::<Write>::new(page.clone(), ServerSeq(0));
    let first = channel.update().expect("the first update");
    channel.took(first.count());
    (channel, page)
}

fn write(
    channel: &mut Channel<Write>,
    page: &mut Page,
    seq: u64,
    write: Write,
) -> Option<Outgoing<Line>> {
    let line = write
        .action(page)
        .and_then(|line| line.apply(page))
        .expect("a line on any page");
    channel.dispatch(ClientSeq(seq), page.clone(), write, line)
}

#[test]
fn a_speculation_that_is_another_action_on_the_new_state_is_sent_again() {
    let (mut channel, mut ui) = page();
    let mine = Write { id: 10, text: "mine" };
    let sent = write(&mut channel, &mut ui, 1, mine);
    assert_eq!(sent.map(|sent| sent.action.base), Some(0));

    // The host wrote another line first: it refused ours for its base.
    let theirs = Line { base: 0, id: 5, text: "theirs" };
    channel.envelope(ServerSeq(1), None, false, theirs.clone());
    let rebased = Line { base: 5, id: 10, text: "mine" };
    assert_eq!(
        channel.apply_again(),
        [Outgoing {
            client_seq: ClientSeq(1),
            action: rebased.clone(),
        }],
        "under the number it had"
    );

    let Some(Update::Offer(offer)) = channel.update() else {
        panic!("the wire state moved");
    };
    assert_eq!(list(&offer.received), [theirs]);
    assert_eq!(list(&offer.new_speculations), [rebased.clone()]);
    assert_eq!(list(&offer.new_state.lines), ["theirs", "mine"]);
    channel.took(offer.count);

    channel.envelope(ServerSeq(2), Some(ClientSeq(1)), false, rebased);
    assert!(channel.update().is_none(), "confirmed as it was sent again");
    assert_eq!(channel.unanswered(), 0);
    assert_eq!(channel.wire().version, 10);
}

#[test]
fn every_speculation_after_one_sent_again_is_sent_again() {
    let (mut channel, mut ui) = page();
    write(&mut channel, &mut ui, 1, Write { id: 10, text: "first" });
    let second = write(&mut channel, &mut ui, 2, Write { id: 11, text: "second" })
        .expect("sent")
        .action;
    assert_eq!(second.base, 10);

    channel.envelope(ServerSeq(1), None, false, Line { base: 0, id: 5, text: "theirs" });
    assert_eq!(
        channel.apply_again(),
        [
            Outgoing {
                client_seq: ClientSeq(1),
                action: Line { base: 5, id: 10, text: "first" },
            },
            Outgoing {
                client_seq: ClientSeq(2),
                action: second,
            },
        ],
        "the second is the action it was: the host refused it with the first"
    );
}

#[test]
fn a_speculation_made_while_others_wait_is_sent_once_when_its_turn_comes() {
    let (mut channel, mut ui) = page();
    write(&mut channel, &mut ui, 1, Write { id: 10, text: "first" });
    channel.envelope(ServerSeq(1), None, false, Line { base: 0, id: 5, text: "theirs" });

    // The UI has not heard of the host's line: it writes on its own page.
    let sent = write(&mut channel, &mut ui, 2, Write { id: 11, text: "second" });
    assert_eq!(sent, None, "the first waits to be applied again");
    assert_eq!(
        channel
            .apply_again()
            .into_iter()
            .map(|sent| (sent.client_seq, sent.action.base))
            .collect::<Vec<_>>(),
        [(ClientSeq(1), 5), (ClientSeq(2), 10)]
    );
}
