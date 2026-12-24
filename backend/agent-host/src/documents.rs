// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

pub(crate) use himark_ahp_ext_types::mirror::{mint, Document};

pub(crate) const CHANNEL_PREFIX: &str = "ahp-document:/";

use std::collections::{HashMap, VecDeque};
use std::sync::{Arc, Mutex};

use himark_ahp_ext_types::documents::{DocumentApplied, TextOperation};
use himark_ahp_ext_types::text;
use serde_json::{json, Value};

/// The outbox of a subscriber: a connection's, or the inbox of a
/// follower.
pub(crate) type Outbox = tokio::sync::mpsc::UnboundedSender<Vec<u8>>;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct FollowerId(u64);

/// Whose a row among the subscribers of a channel is.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum SubscriberId {
    Connection(u64),
    Follower(FollowerId),
}

/// A consumer inside the host that follows document channels as a
/// client does: a language server, a connection to the search
/// server. Its row among the subscribers of a channel gets the lines
/// that a connection gets. The snapshot of its subscription, a store
/// and the end of the document reach it as lines of its own, which
/// never leave the process. It hears a document and does not keep it
/// open.
///
/// The follower holds the documents as it heard them, and its
/// listener thread tells the peer process each step in order.
#[derive(Clone)]
pub(crate) struct Follower {
    pub(crate) id: FollowerId,
    pub(crate) inbox: Outbox,
    held: Arc<Mutex<HashMap<String, HeldDocument>>>,
    /// The requests that wait for the listener, in the order of
    /// their marks in the inbox.
    marks: Arc<Mutex<VecDeque<tokio::sync::oneshot::Sender<()>>>>,
}

/// A document as a follower holds it.
pub(crate) struct HeldDocument {
    /// The version that the peer counts: one at the open, one more
    /// with every change.
    pub(crate) version: i64,
    /// The LSP language id of the routing; empty when there is none.
    pub(crate) language: String,
    pub(crate) document: Document,
}

/// The process that a follower feeds, in the vocabulary of LSP text
/// synchronization. Each call is made in the order of the channel,
/// with the documents of the follower locked.
pub(crate) trait TextDocumentSync: Send + Sync + 'static {
    /// The peer counts utf-16 code units, not the utf-8 ones of the
    /// document channel.
    fn utf16(&self) -> bool;
    fn did_open(&self, uri: &str, held: &HeldDocument);
    /// `operation` is in the units of the peer.
    fn did_change(&self, uri: &str, version: i64, operation: &TextOperation);
    fn did_save(&self, uri: &str);
    fn did_close(&self, uri: &str);
}

/// The inbox of a follower, for its listener.
pub(crate) struct FollowerLines {
    follower: Follower,
    lines: tokio::sync::mpsc::UnboundedReceiver<Vec<u8>>,
}

impl Follower {
    pub(crate) fn new() -> (Follower, FollowerLines) {
        static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
        let (inbox, lines) = tokio::sync::mpsc::unbounded_channel();
        let follower = Follower {
            id: FollowerId(NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)),
            inbox,
            held: Arc::default(),
            marks: Arc::default(),
        };
        let lines = FollowerLines {
            follower: follower.clone(),
            lines,
        };
        (follower, lines)
    }

    /// Resolves when the peer has every line that was in the inbox
    /// at the call: a request goes to the peer after the edits that
    /// came before the request.
    pub(crate) fn caught_up(&self) -> tokio::sync::oneshot::Receiver<()> {
        let (reached, mark) = tokio::sync::oneshot::channel();
        // The lock spans the send: the marks are in the order of
        // their lines.
        let mut marks = self.marks.lock().expect("follower marks");
        marks.push_back(reached);
        let _ = self.inbox.send(line(MARK, json!({})));
        mark
    }

    /// The documents as the follower holds them, by uri.
    pub(crate) fn held<R>(&self, read: impl FnOnce(&HashMap<String, HeldDocument>) -> R) -> R {
        read(&self.held.lock().expect("follower documents"))
    }
}

impl FollowerLines {
    /// Start the listener: the thread that tells `peer` what the
    /// follower hears. It holds no peer: the inbox closes when the
    /// peer and its subscriptions are gone.
    pub(crate) fn listen<P: TextDocumentSync>(
        mut self,
        peer: std::sync::Weak<P>,
    ) -> std::io::Result<()> {
        std::thread::Builder::new()
            .name("follower".to_owned())
            .spawn(move || {
                let mut uris: HashMap<String, String> = HashMap::new();
                while let Some(line) = self.lines.blocking_recv() {
                    let Some(peer) = peer.upgrade() else {
                        break;
                    };
                    self.follower.heard(&mut uris, &*peer, &line);
                }
            })
            .map(|_| ())
    }
}

impl Follower {
    /// One line of the inbox. `uris` are the documents by channel.
    fn heard(&self, uris: &mut HashMap<String, String>, peer: &impl TextDocumentSync, line: &[u8]) {
        let Ok(message) = serde_json::from_slice::<Value>(line) else {
            return;
        };
        let params = &message["params"];
        let field = |name: &str| params[name].as_str().unwrap_or_default().to_owned();
        let channel = field("channel");
        let mut held = self.held.lock().expect("follower documents");
        match message["method"].as_str().unwrap_or_default() {
            OPENED => {
                let Ok(version) = field("version").parse() else {
                    return;
                };
                let (uri, opened) = (
                    field("uri"),
                    HeldDocument {
                        version: 1,
                        language: field("language"),
                        document: Document::open(&field("text"), version),
                    },
                );
                peer.did_open(&uri, &opened);
                held.insert(uri.clone(), opened);
                uris.insert(channel, uri);
            }
            "action" => {
                let applied = serde_json::from_value::<DocumentApplied>(params["action"].clone());
                let (Some(uri), Ok(applied)) = (uris.get(&channel), applied) else {
                    return;
                };
                let Some(document) = held.get_mut(uri) else {
                    return;
                };
                // The units of the peer are read from the text before
                // the operation.
                let operation = match peer.utf16() {
                    true => text::utf16_operation(document.document.text(), &applied.operation),
                    false => Ok(applied.operation.clone()),
                };
                if let (Ok(operation), true) = (operation, document.document.dispatch(&applied)) {
                    document.version += 1;
                    peer.did_change(uri, document.version, &operation);
                }
            }
            STORED => {
                if let Some(uri) = uris.get(&channel) {
                    peer.did_save(uri);
                }
            }
            CLOSED => {
                if let Some(uri) = uris.remove(&channel) {
                    held.remove(&uri);
                    peer.did_close(&uri);
                }
            }
            MARK => {
                if let Some(reached) = self.marks.lock().expect("follower marks").pop_front() {
                    let _ = reached.send(());
                }
            }
            _ => {}
        }
    }
}

const OPENED: &str = "follower/opened";
const STORED: &str = "follower/stored";
const CLOSED: &str = "follower/closed";
const MARK: &str = "follower/mark";

fn line(method: &str, params: Value) -> Vec<u8> {
    crate::rpc::line(&crate::rpc::notification(method, params))
}

/// The snapshot of a subscription.
pub(crate) fn opened_line(
    channel: &str,
    uri: &str,
    language: &str,
    document: &Document,
) -> Vec<u8> {
    line(
        OPENED,
        json!({
            "channel": channel,
            "uri": uri,
            "language": language,
            "text": text::materialize(document.text()),
            "version": document.version(),
        }),
    )
}

/// The document of the channel was stored.
pub(crate) fn stored_line(channel: &str) -> Vec<u8> {
    line(STORED, json!({ "channel": channel }))
}

/// The document of the channel was disposed.
pub(crate) fn closed_line(channel: &str) -> Vec<u8> {
    line(CLOSED, json!({ "channel": channel }))
}

/// The params of `textDocument/didChange`. The replacements go in
/// reverse order, last range first: each change addresses text that
/// the changes before it in the notification left untouched.
pub(crate) fn did_change(uri: &str, version: i64, operation: &TextOperation) -> Value {
    let changes: Vec<Value> = operation
        .replacements
        .iter()
        .rev()
        .map(|replacement| {
            let (start, end) = (replacement.range.start, replacement.range.end);
            json!({
                "range": {
                    "start": { "line": start.line, "character": start.character },
                    "end": { "line": end.line, "character": end.character },
                },
                "text": replacement.text,
            })
        })
        .collect();
    json!({
        "textDocument": { "uri": uri, "version": version },
        "contentChanges": changes,
    })
}
