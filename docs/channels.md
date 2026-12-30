# Channels

*How the client holds the state of an AHP channel, applies actions to
it before the host confirms them, and stays consistent over a
connection that comes and goes. §10 says what is built and which
features use it.*

## 1. Terms

| Term | Meaning |
| --- | --- |
| **Wire state** | The state of a channel as the protocol specifies it. |
| **Action** | A function acting on wire state. |
| **Local state** | State the wire does not know about, which actions also affect: a document with its undo history and carets, a chat's rows and cells. |
| **Speculation** | What the UI dispatches: a pure function of a state to the action that it is there, or to nothing. Held until the host confirms its action. |
| **Speculative state** | Wire state with the speculations applied. This is what the UI stands on. |
| **Dispatch** | A message to the rebase loop. |
| **Offer** | A message from the rebase loop: the host applied actions, or a speculation is gone. |
| **Reconcile** | A message from the rebase loop: the host gave a state, and the actions that led to it are lost. |
| **Offer function** | The policy that carries local state across an offer or a reconcile. |

## 2. Rules

1. An action is always applied speculatively: first to the state, then
   sent. Sending is an effect. It has no result and cannot fail.
2. Local state moves only through the offer function, by actions in
   order. Nothing writes it from the side.
3. Actions leave for the host through one consumer, in order.
4. A reconnect loses nothing. After a replay the loop sends again
   every action that the host has not answered. After a snapshot the
   offer function dispatches anew what the host's state lacks (§7).
5. Dispatching an action is not a request. Requests (`listSessions`,
   `resourceRead`, …) stay requests and are no part of this.

The model is AHP's own
(microsoft.github.io/agent-host-protocol/guide/reconciliation.html):
confirmed state, pending actions, and the optimistic state computed
from the two. It differs in rule 4: that guide clears the pending
actions at a reconnect. Terminals are not covered here.

## 3. Where state lives

**The Store (UI thread)** holds one record per subscribed channel, keyed
by (ahp client, channel URI). A channel URI is unique only inside one
host, and the counts below belong to one client.

- the speculative state;
- the count of actions dispatched on the channel;
- the offer function.

Local state is not in the record. The offer function reaches it through
the Store, as a command does.

**The rebase loop (an effect handler)** owns the rebase log of every
channel: the confirmed wire state, the speculations, and the entries
waiting to be applied again. Nothing else sees a log, so nothing locks
one. The loop is the only writer to the wire.

Dispatch, offer and reconcile are the only ways across.

## 4. What a channel supplies

- **The wire state and how an action applies to it.** Applying answers
  the action as applied, or nothing when the action no longer means
  anything on this state. Wire state is a persistent value of our own,
  built on `rpds`, with no exception: it is applied to on the UI
  thread (§5), kept once per speculation in the log, and carried in
  every dispatch, offer and reconcile. The `ahp_types` state structs are not used
  as state. They are how a snapshot is encoded on the wire, and are
  turned into our state in the rebase loop, off the UI thread.
- **The offer function**, given at subscribe: a value of the trait
  `OfferFunction`, with the methods `offer` and `reconcile`, each
  working on the Store. It may hold whatever it needs. There is no
  general way to carry local state across a change; it is a policy per
  channel. Documents do OT there.
- **The speculation** (`rebase::channel::Speculation`): the function
  `action(state)`, and how an action applies to a state. On most
  channels a speculation is the action itself, the same on every state
  (`ahp_state::Action`). A document edit is not: on a state that
  another edit moved it is the edit carried over that one, on the new
  version (`ahp_docsync::speculation::DocumentEdit`).

## 5. Applying an action

A feature calls one thing: apply (ahp client, channel URI, action). On
the UI thread, in the command:

1. Take the speculative state `S` from the record.
2. Apply the action: `S'`. An action that means nothing on `S` ends
   here: nothing is stored and nothing is sent.
3. Store `S'`, add one to the count.
4. Send the dispatch `(S', action)` to the rebase loop.
5. Call `offer` of the offer function with `S`, `S'`, `[action]`.

The UI is updated in the command that applied the action; the send is
an effect of that command.

The offer of step 5 is made on the UI thread, without the loop. Its
wire state and its speculations are those of the last offer taken,
with what was dispatched since.

A feature that is itself the channel's local state, and applies the
action inside its own command, cannot be reached through the Store
while that command runs. It takes the offer of step 5 back
(`speculate`) and gives it to its offer function itself. The record
and the dispatch are the same.

## 6. Messages

| Direction | Message | Carries |
| --- | --- | --- |
| UI → loop | dispatch | `S'`, the action |
| UI → loop | took | the count of the offer or reconcile taken |
| loop → UI | offer | the count of dispatches the loop has received; the new wire state; the old and the new speculative state; the old and the new speculations; the actions received |
| loop → UI | reconcile | the same without the actions, and with the old wire state; the old states are absent for a channel just subscribed |

Both carry everything; the offer function uses what its policy needs.

**An offer** has the actions that lead from the old state to the new
one, in order. A rejection's offer has none: only its speculations
differ, and the new state is the old one with the rejected action
undone.

**A reconcile** has no actions: the host gave a new wire state and the
actions that led to it are lost. The offer function works from the
states alone.

**An offer that lost the race is dropped, never repaired.** The same
holds for a reconcile. The UI takes
one only if its count equals the number of actions it has
dispatched. Otherwise the UI has moved on. The dispatch that overtook
the offer reaches the loop, which sees that it was made on a stale
state (an offer is outstanding and not taken), applies it again on the
state it now holds, and makes a new offer that fits.

## 7. The rebase loop

The log and its transitions are `frontend/rebase` as it is.

- **A dispatch arrives.** No offer outstanding: the action goes on the
  tip with `S'` as its result, and is sent. An offer outstanding: the
  action is applied again on the loop's state, sent, and an offer is
  owed.
- **The host confirms a speculation.** It becomes confirmed state. The
  speculative state does not change; no offer.
- **The host confirms or rejects by `origin`.** The envelope that
  answers a client's dispatch carries that client's `origin`
  (`clientId`, `clientSeq`). The host answers every dispatch with
  exactly one such envelope: the action as it applied it, which may
  differ from the one sent, or the action with a `rejectionReason`
  when it applied nothing. A dispatch with no answer would stay a
  speculation until the next reconnect.
- **The host rejects a speculation** (its envelope carries a
  `rejectionReason`). It leaves the log; the speculations after it are
  applied again on the confirmed state. An offer follows in which the
  old speculations contain the action and the new ones do not: an undo.
- **A foreign action arrives.** It is applied to the confirmed state;
  every speculation is applied again on top. One that applies to
  nothing leaves the log. An offer follows, with the action in it.
- **Applying again is asking the function again.** The log keeps
  the speculation and the action it was last. Each time the state
  under it moves, `action(state)` is asked again:
  - the same action: nothing is sent. The host has it, or will;
  - another action: it is sent, under the sequence number the
    speculation has, and so is every speculation after it, changed or
    not;
  - nothing: the speculation leaves the log.

  So the function decides what is sent again, and there is no setting
  for it. On a channel whose host applies whatever it is sent (plain
  `dispatchAction`), a speculation must be the same action on every
  state: an action sent twice would be applied twice.
- **A document edit that the host did not apply gets no answer.** The
  host applies an edit only on the version it was made on (`base`).
  The version moves only by an edit, and every edit is sent to every
  subscriber, in order. So an edit of ours that is still unconfirmed
  when a foreign edit arrives was not applied; applied again, it is
  another action (carried over the foreign edit, on its version) and
  is sent again. The copy still on its way is refused by the same
  rule. The edits after it were refused with it, which is why they
  are sent again even when they came out the same. The host puts
  `origin` on the edit it applied, like any channel, and sends no
  rejection.
- **A reconnect with a replay.** The replay is the envelopes that
  were missed, in order, and the log takes each as it takes a live
  one: an answer to a dispatch of this client by its `origin`, any
  other as a foreign action. Messages on a connection are ordered, so
  a speculation that the replay does not answer never reached the
  host. Every such speculation is applied again (`RebaseLog::requeue`)
  and sent again, in order, under the sequence number it had. Nothing
  is undone. That includes an action applied while there was no
  connection: the UI shows it at once, and the next connection sends
  it.
- **A reconnect with snapshots.** Each snapshot replaces the confirmed
  state of its channel, and the log keeps no speculation: it cannot
  tell which of them the host's state includes. A reconcile follows.
  It carries the old wire state, the old speculative state and the
  new wire state, and the offer function settles the difference from
  the states, in its command: what the UI stood on and the host's
  state lacks, it applies again (§5), which sends it. The chat applies
  again a turn that the host's state does not know. A document merges
  the three states and applies the difference.

Two things keep a dispatch from being applied twice:

- The loop names the connection of each send. The wire drops a send
  whose connection is gone, even when another one stands by then: the
  loop sends it when it takes the reconnect, and not before.
- The host applies no dispatch from a connection that a reconnect of
  the same client replaced, and answers the reconnect only when the
  dispatch that connection was applying is done.

## 8. Subscribe and unsubscribe

Subscribe takes the offer function. The record is created at once,
with no state; the log is created when the host's snapshot arrives,
and the first message of the channel is a reconcile from no state: the
offer function builds local state from it. There is no separate way to
seed a feature. An action applied before that reconcile is taken is
dropped: there is no state to apply it to.

`OfferFunction` has a third method, `closed`, which does nothing
unless a feature writes it. It is called when the channel closes: the
host refused the subscribe, or a reconnect found the channel gone. The
record is removed first. Subscribing is a request like any other and
can fail; whether to subscribe again is the feature's decision.

One channel has one record. A second subscribe of a channel that has
one is ignored.

Unsubscribe removes the record and the log.

## 9. The connection

The loop has no connection of its own. It works through the trait
`channels::Connection`: subscribe, unsubscribe, send one dispatch, and
`ConnectionEvents`, through which the connection sends its events to
the loop. The wire (`WireHost`) is a `Connection`; a test uses another
(`channels::testing::ScriptedHost`).

- **Sending.** The loop awaits each send before it takes the next
  message, so dispatches reach the socket in the order they were
  applied. A send names its connection (`ConnectionId`); with that
  connection gone it is dropped, and the reconnect sends it.
- **Sequence numbers.** A number of the host is a `ServerSeq`, a
  number of this client's dispatch is a `ClientSeq`; the two are
  different types. The loop numbers its dispatches itself, from a
  base above the numbers that the `ahp` client gives to a dispatch
  made beside the loop. An answer to one of those is taken as a plain
  action, never as the answer to a speculation.
- **Envelopes.** The connection sends each envelope of a subscribed channel
  whole. The loop reads its `origin` (is it the answer to a dispatch
  of this client) and its `rejectionReason`. An envelope at or below
  the highest `ServerSeq` applied on the channel is a copy and is
  dropped: the host serves a channel once per subscription, and a
  reconnect can replay what a dying connection delivered last. A
  rejection carries no number of its own and is matched by its origin
  alone.
- **Reconnect.** The wire's reconnect asks the loop which channels it
  holds, includes them in the one `reconnect` request, and sends the
  host's result for them before any live envelope of the new
  connection.
- **Staying connected.** With the first subscribe the wire starts one
  task that dials again whenever the connection dies. Nothing of the
  loop polls, so nothing else would.
- **The client id.** `initialize` and `reconnect` both send the wire's
  own id; it is what the host puts in `origin`.

## 10. What is built

| Piece | Where |
| --- | --- |
| The log, and one channel's side of the loop as a value | `frontend/rebase` (`RebaseLog`, `channel::Speculation`, `channel::Channel`, `channel::Offer`, `channel::Reconcile`) |
| A document's state, action and edit in the loop's terms, tested against the host's document | `frontend/ahp-docsync/src/speculation.rs` (`DocumentState`, `DocumentAction`, `DocumentEdit`) |
| Wire states: chat, session, change set, annotations | `frontend/ahp-state`, each tested against the reference reducer |
| The loop, the record, `subscribe`, `apply`, `speculate`, `unsubscribe` | `frontend/ahp-wire/src/channels.rs` |
| The wire as a `Connection`; reconnect results routed to the loop | `frontend/ahp-wire/src/wire.rs` |
| Chat on the loop | `frontend/ahp-chat` (`ChatOfferFunction`) |
| Session on the loop | `frontend/ahp-session/src/session/channel.rs` (`SessionOfferFunction`) |
| Change sets of folders and of commits on the loop | `frontend/ahp-changes` (`FolderSetOfferFunction`, `CommitSetOfferFunction`) |
| Test support: a Store whose effects a test runs, a host that a test scripts | `channels::testing` (`TestStore`, `ScriptedHost`) |
| The host answers every dispatch with one envelope carrying `origin`: the action it applied, or the action with a `rejectionReason` | `backend/agent-host/src/server.rs` (`dispatch_answered`) |
| End to end against a real host | `frontend/himark-plugins/tests/channel_tests.rs` |

A channel is on the loop or on the old road (a feed and a poll per
feature), never both. A dispatch made on the old road for a channel of
the loop still works: its answer arrives as a plain action.

## 11. What is left of the old road

- Annotations and documents are not on the loop: each holds its own
  replica and its own poll. A document's edit is a speculation
  already, and the host answers it with `origin`; its subscription,
  its offers to the editor and its save still run on the life task of
  `ahp-docsync`.
- The `SessionClient` and `ChangesClient` methods that subscribed and
  polled a channel have no caller in the client and are not deleted
  yet. `dispatch_action`, the dispatch beside the loop, is still used
  by annotations, by a chat's stop, and by tests.
- Nothing removes the record of a chat when its panel goes away.
- A reconcile of a chat does not build a pending permission request
  again. A message that the host rejects does not return to the
  composer.
- A turn that the chat sends again while another turn runs on the
  host shows as running until the host answers that it queued it.
