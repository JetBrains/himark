// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Places as JSON (docs/scripting-api.md, "Workbench surface"): each
//! place kind has a name and a [`PlaceCodec`] that writes a pane's
//! place and reads the argument of `open`. A codec works in the
//! session of the window it is asked for: that session stands in
//! for an omitted `session`, and a location resolves in it.

use std::sync::Arc;

use ahp_session::session::state::Hosts;
use ahp_wire::SessionId;
use documents::text_ext::LineCol;
use editor::location::{Authority, ResourceLocation, ResourceType};
use hikit::navigation::{NavigationLocation, Place};
use imba::store::Store;
use serde_json::Value;

pub type Fields = serde_json::Map<String, Value>;

/// A place to its fields, without `kind`; `None` when the place is
/// not this codec's.
pub type Encode =
    Arc<dyn Fn(&Store, &SessionId, &NavigationLocation) -> Option<Fields> + Send + Sync>;

pub type Decode =
    Arc<dyn Fn(&Store, &SessionId, &Fields) -> Result<NavigationLocation, String> + Send + Sync>;

#[derive(Clone)]
pub struct PlaceCodec {
    pub kind: &'static str,
    pub encode: Encode,
    pub decode: Decode,
}

/// The registered codecs, by kind.
#[derive(Clone, Default)]
pub struct PlaceCodecs(rpds::HashTrieMapSync<&'static str, PlaceCodec>);

impl PlaceCodecs {
    pub fn register(store: &mut Store, codec: PlaceCodec) {
        store.update::<PlaceCodecs>(|codecs| {
            codecs.0.insert_mut(codec.kind, codec);
        });
    }

    /// The place as `{kind, ...}`; `None` when no codec knows its type.
    pub fn encode(store: &Store, home: &SessionId, place: &NavigationLocation) -> Option<Value> {
        store.get::<PlaceCodecs>()?.0.values().find_map(|codec| {
            (codec.encode)(store, home, place).map(|mut fields| {
                fields.insert("kind".to_owned(), codec.kind.into());
                Value::Object(fields)
            })
        })
    }

    pub fn decode(
        store: &Store,
        home: &SessionId,
        place: &Value,
    ) -> Result<NavigationLocation, String> {
        let fields = place
            .as_object()
            .ok_or_else(|| "a place is an object".to_owned())?;
        let kind = text(fields, "kind")?;
        let codec = store
            .get::<PlaceCodecs>()
            .and_then(|codecs| codecs.0.get(kind))
            .ok_or_else(|| format!("unknown place kind: {kind}"))?;
        (codec.decode)(store, home, fields)
    }
}

/// The place kinds of the first cut.
pub(crate) fn register(store: &mut Store) {
    [
        document(),
        diff(),
        locations(),
        chat(),
        sessions(),
        of_session("changes", hiahp::places::ChangesPlace, |place| &place.0),
        of_session("history", hiahp::places::HistoryPlace, |place| &place.0),
        of_session("comments", hiahp::places::CommentsPlace, |place| &place.0),
        of_session("files", hiahp::places::FilesPlace, |place| &place.0),
        of_session("search", hiahp::places::SearchPlace, |place| &place.0),
        changes_canvas(),
        terminal(),
    ]
    .into_iter()
    .for_each(|codec| PlaceCodecs::register(store, codec));
}

/// A location as a string: the uri its host's `ResourceUriMap` gives
/// it. A scratch or demo location has no uri and is spelled
/// `<authority>:/<path>`.
pub fn location_string(store: &Store, location: &ResourceLocation) -> String {
    match location.is_synthetic() {
        true => format!(
            "{}:/{}",
            location.authority().as_str(),
            location.path().join("/")
        ),
        false => uris(store, SessionId::of_location(store, location).host)
            .uri_of(location)
            .into_string(),
    }
}

/// The location a string names in the `home` session: a uri through
/// the host's `ResourceUriMap`, a path against the session's first
/// folder (the link door's rule, `links::placed`).
pub fn location_of(
    store: &Store,
    home: &SessionId,
    kind: ResourceType,
    spelled: &str,
) -> Result<ResourceLocation, String> {
    let synthetic = spelled
        .split_once(":/")
        .filter(|(_, path)| !path.starts_with('/'))
        .map(|(authority, path)| {
            ResourceLocation::new(
                kind.clone(),
                Authority::new(authority),
                path.split('/')
                    .filter(|segment| !segment.is_empty())
                    .map(str::to_owned)
                    .collect::<Vec<String>>(),
            )
        })
        .filter(ResourceLocation::is_synthetic);
    match (synthetic, spelled.contains("://")) {
        (Some(location), _) => Ok(location),
        (None, true) => uris(store, home.host)
            .location_of(
                &ahp_wire::client::ResourceUri::new(spelled),
                kind,
                &ahp_wire::client::route_authority(home.host, &home.session),
            )
            .ok_or_else(|| format!("not a location: {spelled}")),
        (None, false) => ahp_session::session::folders::session_folders(store, home)
            .first()
            .and_then(|folder| crate::links::placed(folder, spelled))
            .map(|placed| {
                ResourceLocation::new(kind, placed.authority().clone(), placed.path().to_vec())
            })
            .ok_or_else(|| format!("no session folder to resolve the path against: {spelled}")),
    }
}

/// A session as `{host, uri}`; `host` is the name scripts know the
/// host by (`hiahp::api::host_key`), absent for an unregistered host.
pub fn session_json(store: &Store, session: &SessionId) -> Value {
    Value::Object(
        [
            (
                "host",
                hiahp::api::host_key(store, session.host).map(Value::from),
            ),
            ("uri", Some(session.session.as_str().into())),
        ]
        .into_iter()
        .filter_map(|(name, value)| Some((name.to_owned(), value?)))
        .collect(),
    )
}

/// The `session` field, or the `home` session when it is omitted.
fn session_of(store: &Store, home: &SessionId, fields: &Fields) -> Result<SessionId, String> {
    match fields.get("session") {
        None => Ok(home.clone()),
        Some(session) => {
            let part = |name: &str| {
                session
                    .get(name)
                    .and_then(Value::as_str)
                    .ok_or_else(|| format!("`session.{name}` is a string"))
            };
            let host = part("host")?;
            Ok(SessionId {
                host: hiahp::api::resolve_host(store, host)
                    .ok_or_else(|| format!("unknown host: {host}"))?,
                session: ahp_wire::client::SessionUri::new(part("uri")?),
            })
        }
    }
}

fn uris(
    store: &Store,
    host: ahp_wire::client::HostId,
) -> Arc<dyn ahp_wire::client::ResourceUriMap> {
    Hosts::uris(store, host).unwrap_or_else(|| Arc::new(ahp_wire::uris::FileUris))
}

fn text<'a>(fields: &'a Fields, name: &str) -> Result<&'a str, String> {
    fields
        .get(name)
        .and_then(Value::as_str)
        .ok_or_else(|| format!("`{name}` is a string"))
}

fn number(fields: &Fields, name: &str) -> Result<Option<u64>, String> {
    fields
        .get(name)
        .map(|value| {
            value
                .as_u64()
                .ok_or_else(|| format!("`{name}` is a whole number"))
        })
        .transpose()
}

fn fields<const N: usize>(named: [(&'static str, Option<Value>); N]) -> Fields {
    named
        .into_iter()
        .filter_map(|(name, value)| Some((name.to_owned(), value?)))
        .collect()
}

/// `document {location, line?, column?}`. `line` and `column` count
/// from 1; a column is a byte column, as `LineCol` is. Written for a
/// `DocumentPlace`, a `SourcePlace` and an editor pane's
/// `EditorPlace` (its caret); read as a `DocumentPlace`.
fn document() -> PlaceCodec {
    let written = |store: &Store, location: &ResourceLocation, at: Option<LineCol>| {
        fields([
            ("location", Some(location_string(store, location).into())),
            ("line", at.map(|at| (at.line + 1).into())),
            ("column", at.map(|at| (at.col + 1).into())),
        ])
    };
    PlaceCodec {
        kind: "document",
        encode: Arc::new(move |store, home, place| {
            let start = |target: &Option<std::ops::Range<LineCol>>| {
                target.as_ref().map(|target| target.start)
            };
            place
                .place::<himark::places::DocumentPlace>()
                .map(|place| written(store, &place.location, start(&place.target)))
                .or_else(|| {
                    place
                        .place::<himark::places::SourcePlace>()
                        .map(|place| written(store, &place.location, start(&place.target)))
                })
                .or_else(|| {
                    place
                        .place::<hikit::navigation::EditorPlace>()
                        .map(|place| written(store, &place.location, caret(store, home, place)))
                })
        }),
        decode: Arc::new(|store, home, fields| {
            let location = location_of(
                store,
                home,
                ResourceType::document(),
                text(fields, "location")?,
            )?;
            let column = number(fields, "column")?.unwrap_or(1);
            let target = number(fields, "line")?.map(|line| {
                let at = LineCol {
                    line: line.saturating_sub(1) as u32,
                    col: column.saturating_sub(1) as u32,
                };
                at..at
            });
            Ok(NavigationLocation::new(himark::places::DocumentPlace {
                location,
                target,
                focus: true,
            }))
        }),
    }
}

/// Where an editor pane's caret stands, read off the open document.
fn caret(
    store: &Store,
    home: &SessionId,
    place: &hikit::navigation::EditorPlace,
) -> Option<LineCol> {
    let documents = Hosts::state(store, home)?.documents();
    let id = documents::OpenDocuments::by_location(store, documents, &place.location)?;
    let document = documents::OpenDocuments::document_ref(store, documents, id)?;
    Some(documents::text_ext::line_col_at(
        &mut document.text().view(),
        place.caret as usize,
    ))
}

/// `diff {old, new}`. Written for a `DiffPlace` of the shell road
/// and of a diff pane; read as the shell road's.
fn diff() -> PlaceCodec {
    let written = |store: &Store, old: &ResourceLocation, new: &ResourceLocation| {
        fields([
            ("old", Some(location_string(store, old).into())),
            ("new", Some(location_string(store, new).into())),
        ])
    };
    PlaceCodec {
        kind: "diff",
        encode: Arc::new(move |store, _home, place| {
            place
                .place::<himark::places::DiffPlace>()
                .map(|place| written(store, &place.old, &place.new))
                .or_else(|| {
                    place
                        .place::<canvas::diff_pane::DiffPlace>()
                        .map(|place| written(store, &place.old, &place.new))
                })
        }),
        decode: Arc::new(|store, home, fields| {
            let side =
                |name| location_of(store, home, ResourceType::document(), text(fields, name)?);
            Ok(NavigationLocation::new(himark::places::DiffPlace {
                old: side("old")?,
                new: side("new")?,
            }))
        }),
    }
}

/// `locations {locations: [...]}` — a `LocationsPlace`.
fn locations() -> PlaceCodec {
    PlaceCodec {
        kind: "locations",
        encode: Arc::new(|store, _home, place| {
            place
                .place::<himark::places::LocationsPlace>()
                .map(|place| {
                    fields([(
                        "locations",
                        Some(
                            place
                                .0
                                .iter()
                                .map(|location| Value::from(location_string(store, location)))
                                .collect(),
                        ),
                    )])
                })
        }),
        decode: Arc::new(|store, home, fields| {
            fields
                .get("locations")
                .and_then(Value::as_array)
                .ok_or_else(|| "`locations` is an array".to_owned())?
                .iter()
                .map(|spelled| {
                    spelled
                        .as_str()
                        .ok_or_else(|| "a location is a string".to_owned())
                        .and_then(|spelled| {
                            location_of(store, home, ResourceType::document(), spelled)
                        })
                })
                .collect::<Result<Vec<ResourceLocation>, String>>()
                .map(|locations| NavigationLocation::new(himark::places::LocationsPlace(locations)))
        }),
    }
}

/// `chat {session, chat?}`. With `chat` it is a chat pane's place
/// (`ahp_chat::chats::ChatPlace`) in the session's chats; without,
/// the session's chat as a whole (`hiahp::places::ChatPlace`).
fn chat() -> PlaceCodec {
    PlaceCodec {
        kind: "chat",
        encode: Arc::new(|store, home, place| {
            place
                .place::<hiahp::places::ChatPlace>()
                .map(|place| fields([("session", Some(session_json(store, &place.0)))]))
                .or_else(|| {
                    place
                        .place::<ahp_chat::chats::ChatPlace>()
                        .filter(|place| {
                            Hosts::state(store, home)
                                .is_some_and(|state| state.chats() == place.chats)
                        })
                        .map(|place| {
                            fields([
                                ("session", Some(session_json(store, home))),
                                ("chat", Some(place.chat.as_str().into())),
                            ])
                        })
                })
        }),
        decode: Arc::new(|store, home, fields| {
            let session = session_of(store, home, fields)?;
            match fields.get("chat") {
                None => Ok(NavigationLocation::new(hiahp::places::ChatPlace(session))),
                Some(_) => Ok(NavigationLocation::new(ahp_chat::chats::ChatPlace {
                    chats: Hosts::state(store, &session)
                        .ok_or_else(|| "the session is not entered".to_owned())?
                        .chats(),
                    chat: ahp_wire::client::ChatUri::new(text(fields, "chat")?),
                })),
            }
        }),
    }
}

/// `sessions` — the sessions browser, a `SessionsPlace` showing the
/// window's session.
fn sessions() -> PlaceCodec {
    PlaceCodec {
        kind: "sessions",
        encode: Arc::new(|_store, _home, place| {
            place
                .place::<hiahp::places::SessionsPlace>()
                .map(|_| Fields::new())
        }),
        decode: Arc::new(|store, home, fields| {
            session_of(store, home, fields)
                .map(|session| NavigationLocation::new(hiahp::places::SessionsPlace(session)))
        }),
    }
}

/// `<kind> {session}` — a place that is one session's view.
fn of_session<P: Place>(
    kind: &'static str,
    place_of: fn(SessionId) -> P,
    session: fn(&P) -> &SessionId,
) -> PlaceCodec {
    PlaceCodec {
        kind,
        encode: Arc::new(move |store, _home, place| {
            place
                .place::<P>()
                .map(|place| fields([("session", Some(session_json(store, session(place))))]))
        }),
        decode: Arc::new(move |store, home, fields| {
            session_of(store, home, fields)
                .map(|session| NavigationLocation::new(place_of(session)))
        }),
    }
}

/// `changes-canvas {session, folder?, commit?}`. With `folder` it is
/// a canvas pane's place (`CanvasPlace`): that folder's working copy,
/// or its commit `commit`. Without, the session's changes with rows
/// opening the canvas (`ChangesCanvasPlace`).
fn changes_canvas() -> PlaceCodec {
    use changesview::hichanges::CanvasSource;
    PlaceCodec {
        kind: "changes-canvas",
        encode: Arc::new(|store, home, place| {
            place
                .place::<hiahp::places::ChangesCanvasPlace>()
                .map(|place| fields([("session", Some(session_json(store, &place.0)))]))
                .or_else(|| {
                    place
                        .place::<canvas::diff_canvas::CanvasPlace>()
                        .filter(|place| {
                            Hosts::state(store, home)
                                .is_some_and(|state| state.changes() == place.changes)
                        })
                        .map(|place| {
                            fields([
                                ("session", Some(session_json(store, home))),
                                (
                                    "folder",
                                    Some(location_string(store, place.source.folder()).into()),
                                ),
                                (
                                    "commit",
                                    match &place.source {
                                        CanvasSource::WorkingCopy { .. } => None,
                                        CanvasSource::Commit { id, .. } => Some(id.as_str().into()),
                                    },
                                ),
                            ])
                        })
                })
        }),
        decode: Arc::new(|store, home, fields| {
            let session = session_of(store, home, fields)?;
            match fields.get("folder") {
                None => Ok(NavigationLocation::new(hiahp::places::ChangesCanvasPlace(
                    session,
                ))),
                Some(_) => {
                    let folder = location_of(
                        store,
                        &session,
                        ResourceType::directory(),
                        text(fields, "folder")?,
                    )?;
                    Ok(NavigationLocation::new(canvas::diff_canvas::CanvasPlace {
                        changes: Hosts::state(store, &session)
                            .ok_or_else(|| "the session is not entered".to_owned())?
                            .changes(),
                        source: match fields.get("commit") {
                            None => CanvasSource::WorkingCopy { folder },
                            Some(_) => CanvasSource::Commit {
                                folder,
                                id: changesview::hichanges::Revision::new(text(fields, "commit")?),
                            },
                        },
                        reveal: None,
                    }))
                }
            }
        }),
    }
}

/// `terminal {terminal?}` — a terminal pane's place (`TerminalPlace`)
/// in the window's session. `terminal` is the terminal's number;
/// omitted, it is the session's newest terminal.
fn terminal() -> PlaceCodec {
    PlaceCodec {
        kind: "terminal",
        encode: Arc::new(|store, home, place| {
            place
                .place::<terminals::pane::TerminalPlace>()
                .filter(|place| {
                    Hosts::state(store, home)
                        .is_some_and(|state| state.terminals() == place.terminals)
                })
                .map(|place| fields([("terminal", Some(place.id.raw().into()))]))
        }),
        decode: Arc::new(|store, home, fields| {
            let terminals = Hosts::state(store, home)
                .ok_or_else(|| "the session is not entered".to_owned())?
                .terminals();
            let open = terminals::Terminals::list(store, terminals);
            let id = match number(fields, "terminal")? {
                Some(number) => open
                    .into_iter()
                    .find(|id| id.raw() == number)
                    .ok_or_else(|| format!("no terminal {number}")),
                None => open
                    .into_iter()
                    .max_by_key(|id| id.raw())
                    .ok_or_else(|| "the session has no terminal".to_owned()),
            }?;
            Ok(NavigationLocation::new(terminals::pane::TerminalPlace {
                terminals,
                id,
            }))
        }),
    }
}
