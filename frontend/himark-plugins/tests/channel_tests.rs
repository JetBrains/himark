// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Channels (docs/channels.md) end to end: the Store's record, the
//! rebase loop and the production wire, against a real
//! `agent_host::server::Host`. The channel is the annotations of the
//! local session; a second client dispatches what the first must
//! hear.

use std::sync::Arc;
use std::time::Duration;

use ahp_state::annotations::AnnotationsState;
use ahp_types::actions::StateAction;
use ahp_wire::channels::testing::TestStore;
use ahp_wire::channels::{self, Offer, OfferFunction, Reconcile};
use ahp_wire::client::SessionClient as _;
use ahp_wire::client::{ChannelUri, Client, HostId, Servers};
use ahp_wire::wire::WireHost;
use imba::store::Store;

mod common;
use common::probe::{Probe, ProbeConnector};
use common::{bind_backend, block_on};

const TEN: Duration = Duration::from_secs(10);

/// What the offer function was called with, one row per call.
#[derive(Clone, Debug, PartialEq)]
struct Row {
    /// A reconcile from no state.
    first: bool,
    /// The actions of an offer; `None` for a reconcile.
    received: Option<Vec<String>>,
    old_speculations: Vec<String>,
    new_speculations: Vec<String>,
    /// The annotations of the state to stand on.
    state: Vec<String>,
}

#[derive(Clone, Default)]
struct Seen {
    rows: rpds::VectorSync<Row>,
    closed: rpds::VectorSync<String>,
}

fn id_of(action: &StateAction) -> String {
    match action {
        StateAction::AnnotationsSet(set) => set.annotation.id.clone(),
        other => format!("{other:?}"),
    }
}

fn ids_of(state: &AnnotationsState) -> Vec<String> {
    state
        .annotations()
        .map(|annotation| annotation.id().to_owned())
        .collect()
}

fn ids(actions: &rpds::VectorSync<ahp_state::Action<AnnotationsState>>) -> Vec<String> {
    actions.iter().map(|action| id_of(action.get())).collect()
}

/// Records every call in the Store.
struct Recording;

impl OfferFunction<AnnotationsState> for Recording {
    fn offer(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        _fx: &mut imba::command::Fx<'_>,
        offer: &Offer<AnnotationsState>,
    ) {
        let row = Row {
            first: false,
            received: Some(ids(&offer.received)),
            old_speculations: ids(&offer.old_speculations),
            new_speculations: ids(&offer.new_speculations),
            state: ids_of(&offer.new_state),
        };
        store.update::<Seen>(|seen| seen.rows.push_back_mut(row));
    }

    fn reconcile(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        _fx: &mut imba::command::Fx<'_>,
        reconcile: &Reconcile<AnnotationsState>,
    ) {
        let row = Row {
            first: reconcile.old_state.is_none(),
            received: None,
            old_speculations: ids(&reconcile.old_speculations),
            new_speculations: ids(&reconcile.new_speculations),
            state: ids_of(&reconcile.new_state),
        };
        store.update::<Seen>(|seen| seen.rows.push_back_mut(row));
    }

    fn closed(
        &self,
        store: &mut Store,
        _ui: &imba::ui::UiCtx,
        _fx: &mut imba::command::Fx<'_>,
        reason: &str,
    ) {
        let reason = reason.to_owned();
        store.update::<Seen>(|seen| seen.closed.push_back_mut(reason));
    }
}

struct Bench {
    _dir: tempfile::TempDir,
    url: String,
    probe: Arc<Probe>,
    a: Arc<WireHost>,
    host: HostId,
    ui: TestStore,
}

fn channel() -> ChannelUri {
    ChannelUri::new(format!("{}/annotations", host_discovery::LOCAL_FS_SESSION))
}

fn set(id: &str) -> StateAction {
    serde_json::from_value(serde_json::json!({
        "type": "annotations/set",
        "annotation": {
            "id": id,
            "origin": {"session": host_discovery::LOCAL_FS_SESSION},
            "resource": "file:///tmp/notes.md",
            "range": {"start": {"line": 1, "character": 0}, "end": {"line": 1, "character": 4}},
            "resolved": false,
            "entries": [{"id": format!("{id}-e1"), "text": {"markdown": "why?"},
                         "_meta": {"himark": {"author": "user"}}}],
        },
    }))
    .expect("a wire action")
}

/// A backend, the probed client `a` registered as a host of the
/// Store, and its annotations channel subscribed with the first
/// reconcile taken.
fn bench() -> Bench {
    let dir = tempfile::tempdir().expect("backend home");
    let url = bind_backend(
        dir.path(),
        agent_host::testing::fake_cli_command(dir.path()),
    );
    let probe = Arc::new(Probe::default());
    let a = Arc::new(WireHost::at(
        ahp_wire::wire::test_runtime(),
        Arc::new(ProbeConnector(Arc::clone(&probe))),
        url.clone(),
    ));
    let mut ui = TestStore::default();
    let mut host = HostId::LOCAL;
    ui.store.update::<Servers>(|servers| {
        host = servers.mint(Client::of(Arc::clone(&a)));
    });
    ui.run(|store, _ui, fx| {
        channels::subscribe::<AnnotationsState>(
            store,
            fx,
            host,
            &channel(),
            Arc::new(Recording),
        );
    });
    ui.receive_until("the first reconcile", TEN, |store| rows(store).len() == 1);
    Bench {
        _dir: dir,
        url,
        probe,
        a,
        host,
        ui,
    }
}

fn rows(store: &Store) -> Vec<Row> {
    store
        .get::<Seen>()
        .map(|seen| seen.rows.iter().cloned().collect())
        .unwrap_or_default()
}

impl Bench {
    fn other(&self) -> Arc<WireHost> {
        Arc::new(WireHost::at(
            ahp_wire::wire::test_runtime(),
            himark_plugins::test_connector(),
            self.url.clone(),
        ))
    }

    fn apply(&mut self, id: &str) -> bool {
        let host = self.host;
        self.ui.run(|store, ui, fx| {
            channels::apply::<AnnotationsState>(store, ui, fx, host, &channel(), set(id))
        })
    }

    fn state(&self) -> Vec<String> {
        channels::state::<AnnotationsState>(&self.ui.store, self.host, &channel())
            .map(|state| ids_of(&state))
            .unwrap_or_default()
    }

    /// The host's own state of the channel, as a client that just
    /// subscribed hears it.
    fn fresh(&self) -> Vec<String> {
        use ahp_wire::client::AnnotationsClient as _;
        let fresh = self.other();
        let state = block_on(fresh.subscribe_annotations(
            ahp_wire::client::SessionUri::new(host_discovery::LOCAL_FS_SESSION),
        ))
        .expect("a fresh subscribe");
        state
            .annotations
            .iter()
            .map(|annotation| annotation.id.clone())
            .collect()
    }

    fn wait_for_host(&self, what: &str, done: impl Fn(&[String]) -> bool) {
        let deadline = std::time::Instant::now() + TEN;
        while !done(&self.fresh()) {
            assert!(std::time::Instant::now() < deadline, "never happened: {what}");
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    /// The connection of `a` is cut and no dial goes through.
    fn go_offline(&self) {
        self.probe.refuse_dials(true);
        self.probe.last_link().cut.store(true, std::sync::atomic::Ordering::SeqCst);
        let deadline = std::time::Instant::now() + TEN;
        while self.a.is_live() {
            assert!(std::time::Instant::now() < deadline, "the cut was never noticed");
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    fn come_back(&self) {
        self.probe.refuse_dials(false);
    }
}

fn dispatch(client: &WireHost, id: &str) {
    block_on(client.dispatch_action(channel(), set(id)))
        .unwrap_or_else(|error| panic!("dispatch {id}: {error}"));
}

#[test]
fn a_subscribe_reconciles_from_no_state() {
    let bench = bench();
    assert_eq!(
        rows(&bench.ui.store),
        vec![Row {
            first: true,
            received: None,
            old_speculations: vec![],
            new_speculations: vec![],
            state: vec![],
        }]
    );
}

#[test]
fn an_action_is_applied_before_it_is_sent_and_its_confirmation_offers_nothing() {
    let mut bench = bench();
    assert!(bench.apply("mine"));
    // In the command, with nothing sent yet.
    assert_eq!(bench.state(), ["mine"]);
    assert_eq!(
        rows(&bench.ui.store)[1],
        Row {
            first: false,
            received: Some(vec!["mine".to_owned()]),
            old_speculations: vec![],
            new_speculations: vec!["mine".to_owned()],
            state: vec!["mine".to_owned()],
        }
    );
    bench.wait_for_host("the host applied it", |held| held == ["mine"]);
    // The host's answer confirms the speculation: the state does not
    // move, and nothing is offered. A foreign action after it is: by
    // then the speculation is state, and no speculation of the UI's.
    let b = bench.other();
    dispatch(&b, "theirs");
    bench.ui.receive_until("the foreign action", TEN, |store| rows(store).len() == 3);
    assert_eq!(
        rows(&bench.ui.store)[2],
        Row {
            first: false,
            received: Some(vec!["theirs".to_owned()]),
            old_speculations: vec![],
            new_speculations: vec![],
            state: vec!["mine".to_owned(), "theirs".to_owned()],
        }
    );
    assert_eq!(bench.state(), ["mine", "theirs"]);
}

#[test]
fn two_actions_reach_the_host_in_the_order_they_were_applied() {
    let mut bench = bench();
    let wanted: Vec<String> = (0..40).map(|index| format!("n{index}")).collect();
    for id in &wanted {
        assert!(bench.apply(id));
    }
    assert_eq!(bench.state(), wanted);
    bench.wait_for_host("the host applied all of them", |held| held.len() == wanted.len());
    assert_eq!(bench.fresh(), wanted);
}

#[test]
fn a_reconnect_replays_what_was_missed() {
    let mut bench = bench();
    bench.go_offline();
    let b = bench.other();
    dispatch(&b, "missed");
    bench.come_back();
    bench.ui.receive_until("the replay", TEN, |store| rows(store).len() == 2);
    assert_eq!(
        rows(&bench.ui.store)[1],
        Row {
            first: false,
            received: Some(vec!["missed".to_owned()]),
            old_speculations: vec![],
            new_speculations: vec![],
            state: vec!["missed".to_owned()],
        }
    );
    // And the channel is live again.
    dispatch(&b, "after");
    bench.ui.receive_until("a live action after the reconnect", TEN, |store| {
        rows(store).len() == 3
    });
    assert_eq!(bench.state(), ["missed", "after"]);
    assert!(bench.apply("mine"));
    bench.wait_for_host("a dispatch after the reconnect", |held| held.len() == 3);
}

#[test]
fn an_action_applied_with_no_connection_is_sent_by_the_reconnect() {
    let mut bench = bench();
    bench.go_offline();
    assert!(bench.apply("offline"));
    // The UI shows it at once.
    assert_eq!(bench.state(), ["offline"]);
    bench.come_back();
    bench.wait_for_host("the reconnect sent it", |held| held == ["offline"]);
    // The UI stood on it all along: the host's answer offers nothing.
    let b = bench.other();
    dispatch(&b, "after");
    bench.ui.receive_until("a live action after the reconnect", TEN, |store| {
        rows(store).len() == 3
    });
    assert_eq!(
        rows(&bench.ui.store)[2],
        Row {
            first: false,
            received: Some(vec!["after".to_owned()]),
            old_speculations: vec![],
            new_speculations: vec![],
            state: vec!["offline".to_owned(), "after".to_owned()],
        }
    );
    assert_eq!(bench.fresh(), ["offline", "after"]);
}

#[test]
fn actions_applied_with_no_connection_follow_what_was_missed_in_order() {
    let mut bench = bench();
    bench.go_offline();
    let b = bench.other();
    dispatch(&b, "missed");
    assert!(bench.apply("first"));
    assert!(bench.apply("second"));
    bench.come_back();
    bench.wait_for_host("the reconnect sent both", |held| held.len() == 3);
    assert_eq!(bench.fresh(), ["missed", "first", "second"]);
    bench.ui.receive_until("the replay", TEN, |store| {
        rows(store).last().is_some_and(|row| row.received == Some(vec!["missed".to_owned()]))
    });
    assert_eq!(bench.state(), ["missed", "first", "second"]);
    let last = rows(&bench.ui.store).pop().expect("a row");
    assert_eq!(last.new_speculations, ["first", "second"], "nothing is undone");
}

#[test]
fn a_reconnect_past_the_replay_window_reconciles_to_the_hosts_state() {
    let mut bench = bench();
    assert!(bench.apply("before"));
    bench.wait_for_host("the host applied it", |held| held == ["before"]);
    bench.go_offline();
    // More than the host keeps for a replay.
    let b = bench.other();
    for index in 0..600 {
        dispatch(&b, &format!("gap{index}"));
    }
    bench.wait_for_host("the host applied the gap", |held| held.len() == 601);
    bench.come_back();
    bench.ui.receive_until("the reconcile", TEN, |store| {
        rows(store).last().is_some_and(|row| row.received.is_none() && !row.first)
    });
    assert_eq!(bench.state(), bench.fresh());
    assert_eq!(bench.state().len(), 601);
    // And the channel is live again.
    dispatch(&b, "after");
    bench.ui.receive_until("a live action after the reconcile", TEN, |store| {
        rows(store).last().is_some_and(|row| row.received == Some(vec!["after".to_owned()]))
    });
    assert_eq!(bench.state().len(), 602);
}
