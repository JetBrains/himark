// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Tailnet host discovery, the saved host list, and the tailnet
//! face (docs/ahp/tailnet.md phases 2–3). The lockfile law extends
//! here: discovery is the EMBEDDER's — the wire sees names and
//! URLs, himark sees rows, nothing below this module sees tailscale.
//!
//! State management is the store's, nothing else's:
//! - the shell-visible state is [`TailnetFaceState`], a store
//!   component written ONLY by the posted [`TailnetChanged`]
//!   command and read over the C ABI between batches — the same
//!   road every catalog read takes, and the batch that writes it is
//!   the wake;
//! - the shell's connect action is [`TailnetFlows`], a flow closure
//!   installed in the store (the `AgentFlows` precedent) that sends
//!   on a channel the scanner owns the other end of;
//! - everything the scanner tracks is a plain owned field.
//!
//! `hosts.json` under the data root keeps the discovered hosts
//! (keyed by URL — HostIds are per-process), so rows appear at boot
//! before the node is up and survive an expired login. The data
//! root is THREADED from `himark_create`; the shell that knows the
//! right place (the iOS container) passes it there.

#[cfg(feature = "capi")]
pub mod capi;

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::Arc;

use himark::app::AppCommand;

const SCAN_SECONDS: u64 = 15;

/// The tailnet vocabulary the faces speak — the state value, the
/// store component, the flows — is the catalog's
/// (`ahp_session::tailnet`), so the sessions drawer and the share
/// command can use it without this crate. This crate WRITES it.
pub use ahp_session::tailnet::{TailnetFaceState, TailnetFlows, TailnetState};

#[derive(Clone, serde::Serialize, serde::Deserialize)]
struct SavedHost {
    name: String,
    url: String,
    /// The row answered the identity of a host the app already
    /// had (its own, over the socket): known so discovery does not
    /// add it again, never registered.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    retired: bool,
    /// The identity the row had answered when it was retired —
    /// what a revival checks before seating it again. Absent on
    /// rows retired unheard (a dead enrollment) or by older builds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    identity: Option<String>,
}

/// The data root: the shell's choice, threaded from `himark_create`;
/// the desktop default is the dotdir.
pub fn data_root(from_shell: Option<PathBuf>) -> Option<PathBuf> {
    if from_shell.is_some() {
        return from_shell;
    }
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join(".himark"))
}

/// The client node's state dir under the root — handed to the
/// connector at boot; its existence is the "tailnet is enabled"
/// latch.
pub fn client_node_dir(root: &Option<PathBuf>) -> Option<PathBuf> {
    Some(root.as_ref()?.join("tailnet-client"))
}

fn hosts_path(root: &Option<PathBuf>) -> Option<PathBuf> {
    Some(root.as_ref()?.join("hosts.json"))
}

fn load(root: &Option<PathBuf>) -> Vec<SavedHost> {
    let Some(path) = hosts_path(root) else {
        return Vec::new();
    };
    let Ok(bytes) = std::fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice(&bytes).unwrap_or_default()
}

fn save(root: &Option<PathBuf>, hosts: &[SavedHost]) {
    let Some(path) = hosts_path(root) else { return };
    let Ok(body) = serde_json::to_vec_pretty(hosts) else {
        return;
    };
    let Some(dir) = path.parent() else { return };
    let _ = std::fs::create_dir_all(dir);
    let scratch = path.with_extension("json.new");
    if std::fs::write(&scratch, body).is_ok() {
        let _ = std::fs::rename(&scratch, &path);
    }
}

/// Register the saved rows (between batches, before any window),
/// install the flows, and start the discovery scanner.
pub fn install(
    app: &mut himark::app::Himark,
    clients: &Arc<ahp_wire::fs::ClientDirectory>,
    tailnet_connector: Arc<desktop::tailnet_connector::TailnetConnector>,
    connector: Arc<dyn ahp_wire::transport::Connector>,
    root: Option<PathBuf>,
) {
    let saved = load(&root);
    let mut known: HashSet<String> = HashSet::new();
    for host in &saved {
        if !known.insert(host.url.clone()) || host.retired {
            continue;
        }
        let seat =
            ahp_wire::wire::WireHost::at(app.runtime(), Arc::clone(&connector), host.url.clone());
        let id = hiahp::engine::register_agent_server(
            app,
            clients,
            &host.name,
            ahp_wire::client::Client::of(Arc::new(seat)),
        );
        let url = host.url.clone();
        app.with_store(|store| hiahp::higent::flows::HostUrls::note(store, &url, id));
    }

    let (connect, connect_requests) = tokio::sync::mpsc::unbounded_channel::<()>();
    // A row the catalog retired (one identity, two roads) is marked
    // in the saved list so the next boot does not dial it.
    let (retire, retirements) = tokio::sync::mpsc::unbounded_channel::<(String, Option<String>)>();
    app.with_store(|store| {
        ahp_session::session::state::HostRetiredHooks::install(
            store,
            Arc::new(move |store, id, identity| {
                if let Some(url) = hiahp::higent::flows::HostUrls::url_of(store, id) {
                    let _ = retire.send((url, identity.map(str::to_owned)));
                }
            }),
        );
    });
    let (revive, revivals) = tokio::sync::mpsc::unbounded_channel::<String>();
    let resume = {
        let connector = Arc::clone(&tailnet_connector);
        let runtime = app.runtime();
        let poster = app.poster();
        Arc::new(move || {
            connector.resume(&runtime);
            // The return from the background is the moment to ask
            // the hosts now, ahead of the next turn of their polls.
            poster.post(AppCommand::Verb(imba::command::Verb::Dynamic(Arc::new(
                ahp_session::session::driver::RetryHosts,
            ))));
        })
    };
    app.with_store(|store| {
        store.put(TailnetFaceState::default());
        store.put(TailnetFlows {
            connect: Arc::new(move || {
                let _ = connect.send(());
            }),
            resume,
        });
    });

    let scanner = Scanner {
        poster: app.poster(),
        runtime: app.runtime(),
        clients: Arc::clone(clients),
        node_source: tailnet_connector,
        connector,
        root,
        known,
        saved,
        online: HashMap::new(),
        published: TailnetState::Off,
        connect_requests,
        connect_requested: false,
        retirements,
        revive,
        revivals,
    };
    app.runtime().spawn(scanner.run());
}

struct Scanner {
    poster: himark::effects::Poster,
    runtime: tokio::runtime::Handle,
    clients: Arc<ahp_wire::fs::ClientDirectory>,
    node_source: Arc<desktop::tailnet_connector::TailnetConnector>,
    connector: Arc<dyn ahp_wire::transport::Connector>,
    root: Option<PathBuf>,
    known: HashSet<String>,
    saved: Vec<SavedHost>,
    online: HashMap<String, bool>,
    published: TailnetState,
    connect_requests: tokio::sync::mpsc::UnboundedReceiver<()>,
    connect_requested: bool,
    retirements: tokio::sync::mpsc::UnboundedReceiver<(String, Option<String>)>,
    /// A retired row seated again (`HostRevived`) answers here, so
    /// the saved list stops calling it retired.
    revive: tokio::sync::mpsc::UnboundedSender<String>,
    revivals: tokio::sync::mpsc::UnboundedReceiver<String>,
}

impl Scanner {
    async fn run(mut self) {
        // Let the first poster land after the host attaches.
        tokio::time::sleep(std::time::Duration::from_secs(2)).await;
        loop {
            if !self.enabled() {
                self.announce(TailnetState::Off);
                // Not enabled: no node has ever logged in here. The
                // first ts.net Add Host flips the dir latch; a
                // shell's Connect Tailscale arrives on the channel.
                let lull = tokio::time::sleep(std::time::Duration::from_secs(45));
                tokio::select! {
                    _ = lull => {}
                    request = self.connect_requests.recv() => {
                        self.connect_requested |= request.is_some();
                    }
                }
                continue;
            }
            let status = match self.node_source.node().await {
                Ok(node) => node.status().await,
                Err(error) => Err(error),
            };
            let status = match status {
                Ok(status) => status,
                Err(error) => {
                    tracing::warn!(target: "tailnet_hosts", %error, "scan");
                    tokio::time::sleep(std::time::Duration::from_secs(SCAN_SECONDS)).await;
                    continue;
                }
            };
            let pace = if status.running() {
                self.announce(TailnetState::Running);
                self.digest(&status);
                SCAN_SECONDS
            } else if status.needs_machine_auth() {
                self.announce(TailnetState::WaitingApproval);
                5
            } else if !status.auth_url.is_empty() {
                // The login cadence is fast: a shell is likely
                // showing this URL right now.
                self.announce(TailnetState::NeedsLogin {
                    auth_url: status.auth_url.clone(),
                });
                3
            } else {
                self.announce(TailnetState::Starting);
                2
            };
            tokio::time::sleep(std::time::Duration::from_secs(pace)).await;
        }
    }

    fn enabled(&mut self) -> bool {
        while let Ok(()) = self.connect_requests.try_recv() {
            self.connect_requested = true;
        }
        self.mark_retired();
        if self.connect_requested {
            return true;
        }
        client_node_dir(&self.root).is_some_and(|dir| dir.exists())
    }

    /// On a change, post the command that writes the store — the
    /// batch is what wakes the shell, which reads the store back.
    /// A login the USER asked for in this run also opens the browser
    /// (a saved node whose login merely expired at boot does not pop
    /// one up unasked).
    fn announce(&mut self, state: TailnetState) {
        if self.published == state {
            return;
        }
        self.published = state.clone();
        self.poster
            .post(AppCommand::Verb(imba::command::Verb::Dynamic(Arc::new(
                TailnetChanged {
                    state,
                    open_login: self.connect_requested,
                },
            ))));
    }

    /// Mark the rows the catalog retired, so neither this run's
    /// scans nor the next boot seat them again.
    fn mark_retired(&mut self) {
        let mut changed = false;
        while let Ok(url) = self.revivals.try_recv() {
            if let Some(host) = self.saved.iter_mut().find(|host| host.url == url) {
                changed |= host.retired;
                host.retired = false;
            }
        }
        while let Ok((url, identity)) = self.retirements.try_recv() {
            self.known.insert(url.clone());
            match self.saved.iter_mut().find(|host| host.url == url) {
                Some(host) => {
                    changed |= !host.retired || (identity.is_some() && host.identity != identity);
                    host.retired = true;
                    if identity.is_some() {
                        host.identity = identity;
                    }
                }
                None => {
                    self.saved.push(SavedHost {
                        name: url.clone(),
                        url,
                        retired: true,
                        identity,
                    });
                    changed = true;
                }
            }
        }
        if changed {
            save(&self.root, &self.saved);
        }
    }

    fn digest(&mut self, status: &tailnet::Status) {
        let mut wake_failed_rows = false;
        self.mark_retired();
        for peer in status.agent_host_peers() {
            let Some((label, url)) = candidate(peer) else {
                continue;
            };
            if self.known.insert(url.clone()) {
                self.saved.push(SavedHost {
                    name: label.clone(),
                    url: url.clone(),
                    retired: false,
                    identity: None,
                });
                save(&self.root, &self.saved);
                tracing::info!(target: "tailnet_hosts", %label, %url, "discovered");
                self.poster
                    .post(AppCommand::Verb(imba::command::Verb::Dynamic(Arc::new(
                        HostDiscovered {
                            name: label,
                            url: url.clone(),
                            runtime: self.runtime.clone(),
                            connector: Arc::clone(&self.connector),
                            clients: Arc::clone(&self.clients),
                        },
                    ))));
            } else if peer.online && !self.online.get(&url).copied().unwrap_or(false) {
                // A known host came back — nudge the Failed rows,
                // which never retry on their own.
                wake_failed_rows = true;
                // …and a RETIRED one gets a second hearing: the row
                // it lost to may be the road that died since (the
                // host re-enrolled, the old device lingers offline).
                if let Some(host) = self
                    .saved
                    .iter()
                    .find(|host| host.url == url && host.retired)
                {
                    self.poster
                        .post(AppCommand::Verb(imba::command::Verb::Dynamic(Arc::new(
                            HostRevived {
                                seat: HostDiscovered {
                                    name: host.name.clone(),
                                    url: url.clone(),
                                    runtime: self.runtime.clone(),
                                    connector: Arc::clone(&self.connector),
                                    clients: Arc::clone(&self.clients),
                                },
                                identity: host.identity.clone(),
                                revived: self.revive.clone(),
                            },
                        ))));
                }
            }
            self.online.insert(url, peer.online);
        }
        // The rows the tailnet itself calls dead leave: they would
        // sit "offline" forever beside the live row of the very same
        // machine. Retired, not forgotten — online again, they get
        // the hearing above.
        for url in dead_rows(status, &self.saved) {
            tracing::info!(target: "tailnet_hosts", %url, "dead enrollment: retiring the row");
            if let Some(host) = self.saved.iter_mut().find(|host| host.url == url) {
                host.retired = true;
            }
            save(&self.root, &self.saved);
            self.poster
                .post(AppCommand::Verb(imba::command::Verb::Dynamic(Arc::new(
                    HostGone { url },
                ))));
        }
        if wake_failed_rows {
            self.poster
                .post(AppCommand::Verb(imba::command::Verb::Dynamic(Arc::new(
                    ahp_session::session::driver::RetryHosts,
                ))));
        }
    }
}

/// The drawer label and dial URL for a discovered peer. MagicDNS
/// names dial (they survive IP churn); the label is the machine
/// name with our prefix shed.
fn candidate(peer: &tailnet::NodeStatus) -> Option<(String, String)> {
    let dns = peer.dns_name.trim_end_matches('.');
    if dns.is_empty() {
        return None;
    }
    let url = format!("ws://{dns}:7297/");
    let label = peer
        .host_name
        .strip_prefix(tailnet::HOSTNAME_PREFIX)
        .filter(|short| !short.is_empty())
        .unwrap_or(&peer.host_name)
        .to_owned();
    Some((label, url))
}

/// The live saved rows whose device is dead by the tailnet's own
/// account: GONE from the netmap (removed in the console, expired
/// away), or offline under a hostname an ONLINE peer now carries — a
/// superseded enrollment (the host lost its node state and joined
/// again; the control plane names the newcomer `…-1`). Only names
/// inside this tailnet are judged, and only against a netmap that
/// lists somebody.
fn dead_rows(status: &tailnet::Status, saved: &[SavedHost]) -> Vec<String> {
    let Some(suffix) = status
        .self_node
        .as_ref()
        .and_then(|own| own.dns_name.trim_end_matches('.').split_once('.'))
        .map(|(_, tailnet)| format!(".{tailnet}:7297/"))
    else {
        return Vec::new();
    };
    if status.peers.is_empty() {
        return Vec::new();
    }
    let peers: HashMap<String, &tailnet::NodeStatus> = status
        .agent_host_peers()
        .filter_map(|peer| Some((candidate(peer)?.1, peer)))
        .collect();
    saved
        .iter()
        .filter(|host| !host.retired && host.url.ends_with(&suffix))
        .filter(|host| match peers.get(&host.url) {
            None => true,
            Some(peer) => {
                !peer.online
                    && peers
                        .values()
                        .any(|other| other.online && other.host_name == peer.host_name)
            }
        })
        .map(|host| host.url.clone())
        .collect()
}

/// A dead enrollment's row leaves the catalog (the retire hook
/// reports back, which is harmless: the scanner marked it already).
struct HostGone {
    url: String,
}

impl imba::command::DynamicCommand for HostGone {
    fn id(&self) -> &'static str {
        "tailnet.host-gone"
    }

    fn name(&self) -> String {
        format!("Tailnet host gone: {}", self.url)
    }

    fn perform(
        &self,
        store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        _fx: &mut imba::command::Fx<'_>,
    ) {
        if let Some(id) = hiahp::higent::flows::HostUrls::host_at(store, &self.url) {
            ahp_session::session::state::Hosts::retire(store, id);
        }
    }
}

/// A retired row whose device is online again asks for its seat
/// back. It stays retired while the identity it lost over is held
/// by a row that still stands for the host — the local one (the
/// socket road), or a connected one. Otherwise it is seated and
/// dialed; should it answer a live twin after all, the catalog
/// retires it once more.
struct HostRevived {
    seat: HostDiscovered,
    identity: Option<String>,
    revived: tokio::sync::mpsc::UnboundedSender<String>,
}

impl imba::command::DynamicCommand for HostRevived {
    fn id(&self) -> &'static str {
        "tailnet.host-revived"
    }

    fn name(&self) -> String {
        format!("Tailnet host back: {}", self.seat.name)
    }

    fn perform(
        &self,
        store: &mut imba::store::Store,
        ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
    ) {
        use ahp_session::session::state::{HostStatus, Hosts};
        let local = store
            .get::<ahp_wire::client::LocalHost>()
            .and_then(|local| local.0);
        let held = self.identity.is_some()
            && Hosts::list(store).into_iter().any(|(id, host)| {
                host.identity == self.identity
                    && (Some(id) == local || matches!(host.status, HostStatus::Connected))
            });
        if held {
            return;
        }
        match hiahp::higent::flows::HostUrls::host_at(store, &self.seat.url) {
            // Retired in THIS run: the seat is still minted, only
            // the row left.
            Some(id) if Hosts::host(store, id).is_none() => {
                ahp_session::session::agents::Agents::seed(store, id, self.seat.name.clone());
                Hosts::install_uris(store, id, Arc::new(ahp_wire::uris::FileUris));
            }
            Some(_) => return,
            None => imba::command::DynamicCommand::perform(&self.seat, store, ui, fx),
        }
        tracing::info!(target: "tailnet_hosts", url = %self.seat.url, "retired row revived");
        let _ = self.revived.send(self.seat.url.clone());
    }
}

/// The scanner's state landing: writes the component the faces read
/// — and walks the user to the login page when they asked for the
/// tailnet and the node answered with one.
struct TailnetChanged {
    state: TailnetState,
    open_login: bool,
}

impl imba::command::DynamicCommand for TailnetChanged {
    fn id(&self) -> &'static str {
        "tailnet.state-changed"
    }

    fn name(&self) -> String {
        format!("Tailnet: {:?}", self.state)
    }

    fn perform(
        &self,
        store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        _fx: &mut imba::command::Fx<'_>,
    ) {
        store.update::<TailnetFaceState>(|held| held.state = self.state.clone());
        if let (TailnetState::NeedsLogin { auth_url }, true) = (&self.state, self.open_login) {
            if !himark::host::OpenUrl::open(store, auth_url) {
                eprintln!("[tailnet] login needed — open {auth_url}");
            }
        }
    }
}

/// The posted mint: runs store-in-hand on the UI thread; all the
/// scanning stayed on the runtime.
struct HostDiscovered {
    name: String,
    url: String,
    runtime: tokio::runtime::Handle,
    connector: Arc<dyn ahp_wire::transport::Connector>,
    clients: Arc<ahp_wire::fs::ClientDirectory>,
}

impl imba::command::DynamicCommand for HostDiscovered {
    fn id(&self) -> &'static str {
        "tailnet.host-discovered"
    }

    fn name(&self) -> String {
        format!("Tailnet host: {}", self.name)
    }

    fn perform(
        &self,
        store: &mut imba::store::Store,
        _ui: &imba::ui::UiCtx,
        _fx: &mut imba::command::Fx<'_>,
    ) {
        // A host the user already typed in by this URL IS this host:
        // one seat, the saved row keeps the label.
        if hiahp::higent::flows::HostUrls::host_at(store, &self.url).is_some() {
            return;
        }
        let seat = ahp_wire::wire::WireHost::at(
            self.runtime.clone(),
            Arc::clone(&self.connector),
            self.url.clone(),
        );
        hiahp::higent::flows::mint_agent_server_at(
            store,
            &self.clients,
            &self.name,
            &self.url,
            ahp_wire::client::Client::of(Arc::new(seat)),
        );
    }
}

#[cfg(test)]
mod tests {
    fn peer(host_name: &str, dns_name: &str) -> tailnet::NodeStatus {
        serde_json::from_value(serde_json::json!({
            "HostName": host_name,
            "DNSName": dns_name,
            "TailscaleIPs": ["100.64.0.9"],
            "UserID": 1,
            "Online": true
        }))
        .expect("a peer parses")
    }

    #[test]
    fn candidates_dial_magicdns_and_shed_the_prefix() {
        let found = super::candidate(&peer("himark-studio", "himark-studio.tail1.ts.net."));
        assert_eq!(
            found,
            Some((
                "studio".to_owned(),
                "ws://himark-studio.tail1.ts.net:7297/".to_owned()
            ))
        );
    }

    /// A saved row the catalog retired stays in the file (so the
    /// scan knows it) but never registers; older files without the
    /// flag read as live rows.
    #[test]
    fn retired_rows_are_remembered_but_not_live() {
        let rows: Vec<super::SavedHost> = serde_json::from_str(
            r#"[{"name":"a","url":"ws://a:7297/"},{"name":"b","url":"ws://b:7297/","retired":true}]"#,
        )
        .expect("rows parse");
        assert!(!rows[0].retired);
        assert!(rows[1].retired);
        let back = serde_json::to_string(&rows).expect("rows print");
        assert!(back.contains(r#""retired":true"#));
        assert_eq!(
            back.matches("retired").count(),
            1,
            "the flag prints only when set"
        );
    }

    /// The 2026-12-11 shape: a host re-enrolled, so its old device
    /// lingers offline under the hostname the live `-1` device
    /// carries; a third device left the tailnet outright. Both dead
    /// rows go; the live one, a merely-offline one, a retired one
    /// and a name outside this tailnet stay.
    #[test]
    fn dead_enrollments_are_told_from_hosts_that_are_merely_off() {
        let status: tailnet::Status = serde_json::from_value(serde_json::json!({
            "BackendState": "Running",
            "Self": {"HostName": "himark-client-desk", "DNSName": "himark-client-desk.tail1.ts.net.", "UserID": 1, "Online": true},
            "Peer": {
                "old": {"HostName": "himark-mbp", "DNSName": "himark-mbp.tail1.ts.net.", "UserID": 1, "Online": false},
                "new": {"HostName": "himark-mbp", "DNSName": "himark-mbp-1.tail1.ts.net.", "UserID": 1, "Online": true},
                "nap": {"HostName": "himark-mini", "DNSName": "himark-mini.tail1.ts.net.", "UserID": 1, "Online": false}
            }
        }))
        .expect("a status parses");
        let row = |name: &str, retired: bool| super::SavedHost {
            name: name.to_owned(),
            url: format!("ws://{name}:7297/"),
            retired,
            identity: None,
        };
        let saved = [
            row("himark-mbp.tail1.ts.net", false),
            row("himark-mbp-1.tail1.ts.net", false),
            row("himark-mini.tail1.ts.net", false),
            row("himark-left.tail1.ts.net", false),
            row("himark-gone-but-retired.tail1.ts.net", true),
            row("himark-elsewhere.tail9.ts.net", false),
        ];
        assert_eq!(
            super::dead_rows(&status, &saved),
            [
                "ws://himark-mbp.tail1.ts.net:7297/",
                "ws://himark-left.tail1.ts.net:7297/"
            ]
        );
    }

    #[test]
    fn degenerate_peers_are_skipped_or_kept_whole() {
        assert_eq!(
            super::candidate(&peer("himark-mini", "")),
            None,
            "no MagicDNS name, no row"
        );
        let found = super::candidate(&peer("himark-", "himark-.tail1.ts.net"));
        assert_eq!(
            found.expect("a row").0,
            "himark-",
            "an empty shed keeps the full name"
        );
    }
}
