// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::sync::Arc;

use ahp_types::actions::{
    ChangesetClearedAction, ChangesetContentChangedAction, ChangesetFileRemovedAction,
    ChangesetFileSetAction, ChangesetStatusChangedAction, StateAction,
};
use ahp_types::state::{ChangesetFile, ChangesetState, ChangesetStatus, FileEdit};
use serde_json::json;

use super::*;
use ahp_changes::changes::{digest_actions, digest_state, CatalogEntry};
use changesview::changes_view::RowItem;
use editor::location::Authority;
use editor::location::ResourceLocation;
use editor::location::ResourceType;
use hikit::forest::ForestNode;

/// The collection the test's sets live in — wired to sibling ids
/// nothing here resolves, the way the ceremony would wire them.
fn changes_id() -> imba::store::Id<Changes> {
    static ID: std::sync::OnceLock<imba::store::Id<Changes>> = std::sync::OnceLock::new();
    *ID.get_or_init(imba::store::Id::mint)
}

fn wired() -> Changes {
    Changes::wired(imba::store::Id::mint(), imba::store::Id::mint())
}

fn folder() -> ResourceLocation {
    ResourceLocation::new(
        ResourceType::directory(),
        Authority::new("local"),
        vec!["tmp".to_owned(), "repo".to_owned()],
    )
}

fn wire_file(
    rel: &str,
    before_ref: Option<&str>,
    deleted: bool,
    counts: (i64, i64),
) -> ChangesetFile {
    let abs = format!("/tmp/repo/{rel}");
    ChangesetFile {
        id: format!("file://{abs}"),
        edit: FileEdit {
            before: before_ref.map(
                |reference| json!({"uri": format!("file://{abs}"), "content": {"uri": reference}}),
            ),
            after: (!deleted).then(|| json!({"uri": format!("file://{abs}")})),
            diff: Some(json!({"added": counts.0, "removed": counts.1})),
        },
        reviewed: None,
        meta: None,
    }
}

fn ready(files: Vec<ChangesetFile>) -> ChangesetState {
    ChangesetState {
        status: ChangesetStatus::Ready,
        error: None,
        files,
        operations: None,
    }
}

struct FileUris;

impl ahp_wire::client::ResourceUriMap for FileUris {
    fn uri_of(&self, location: &ResourceLocation) -> ahp_wire::client::ResourceUri {
        ahp_wire::client::ResourceUri::new(format!("file:///{}", location.path().join("/")))
    }

    fn location_of(
        &self,
        uri: &ahp_wire::client::ResourceUri,
        kind: ResourceType,
        authority: &editor::location::Authority,
    ) -> Option<ResourceLocation> {
        let path = uri.as_str().strip_prefix("file://")?;
        let segments: Vec<String> = path
            .split('/')
            .filter(|segment| !segment.is_empty())
            .map(str::to_owned)
            .collect();
        Some(ResourceLocation::new(kind, authority.clone(), segments))
    }
}

/// The wire roads, the way the offer function travels them: digest
/// on one side, adopt/fold the finished entries on the other.
fn adopt_wire(changes: &mut Changes, folder: &ResourceLocation, state: &ChangesetState) {
    changes.adopt(folder, digest_state(&FileUris, folder, &wire_state(state)));
}

fn wire_state(state: &ChangesetState) -> ahp_state::changeset::ChangesetState {
    use ahp_state::WireState as _;
    ahp_state::changeset::ChangesetState::of_wire(state.clone())
}

fn fold_wire(changes: &mut Changes, folder: &ResourceLocation, actions: &[StateAction]) {
    changes.fold(folder, digest_actions(&FileUris, folder, actions));
}

fn mirror() -> (Changes, ResourceLocation) {
    let mut changes = wired();
    changes.seed_working_set_for_tests(&folder());
    (changes, folder())
}

#[test]
fn the_ref_codec_round_trips() {
    let path = vec!["tmp".to_owned(), "repo".to_owned(), "a.md".to_owned()];
    let before = before_ref_location("local", "hihost-git:/sha\u{1f}/tmp/repo\u{1f}a.md", path);
    assert!(scoped(&before));
    assert!(!scoped(&folder()));
    assert_eq!(before.name(), "a.md", "the name-path shows the file");
    let (origin, raw) = raw_ref(&before).expect("decodes");
    assert_eq!(origin, "local");
    assert_eq!(raw, "hihost-git:/sha\u{1f}/tmp/repo\u{1f}a.md");
    let working = working_copy(&before).expect("the working copy");
    assert_eq!(working.authority().as_str(), "local");
    assert_eq!(working.path(), before.path());
    assert!(working.kind().is_document());
}

#[test]
fn the_catalog_names_the_folders_channel() {
    use ahp_changes::changes::{claim_channels, FolderWire};
    let entry = |description: Option<&str>, uri: &str| CatalogEntry {
        uri: ahp_wire::client::ChannelUri::new(uri),
        description: description.map(str::to_owned),
        kind: "uncommitted".to_owned(),
    };
    let mut folders = rpds::HashTrieMapSync::new_sync();
    folders.insert_mut(
        folder(),
        FolderWire {
            channel: None,
        },
    );
    let fresh = claim_channels(
        &folders,
        &[folder()],
        &[
            entry(Some("/somewhere/else"), "hihost-changes://somewhere/else"),
            entry(Some("/tmp/repo"), "hihost-changes://tmp/repo"),
        ],
    );
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].0, folder());
    assert_eq!(fresh[0].1.as_str(), "hihost-changes://tmp/repo");

    // Claimed: the channel stands, a re-announced catalog claims
    // nothing fresh.
    folders.insert_mut(
        folder(),
        FolderWire {
            channel: Some(ahp_wire::client::ChannelUri::new(
                "hihost-changes://tmp/repo",
            )),
        },
    );
    let again = claim_channels(
        &folders,
        &[folder()],
        &[entry(Some("/tmp/repo"), "hihost-changes://tmp/repo")],
    );
    assert!(again.is_empty());
}

#[test]
fn a_lone_folder_takes_a_lone_foreign_entry() {
    use ahp_changes::changes::{claim_channels, FolderWire};
    let mut folders = rpds::HashTrieMapSync::new_sync();
    folders.insert_mut(
        folder(),
        FolderWire {
            channel: None,
        },
    );
    let fresh = claim_channels(
        &folders,
        &[folder()],
        &[CatalogEntry {
            uri: ahp_wire::client::ChannelUri::new("vscode-changes:/session"),
            description: None,
            kind: "uncommitted".to_owned(),
        }],
    );
    assert_eq!(fresh.len(), 1);
    assert_eq!(fresh[0].1.as_str(), "vscode-changes:/session");
}

#[test]
fn a_snapshot_adopts_into_digested_entries_and_refs() {
    let (mut changes, folder) = mirror();
    adopt_wire(
        &mut changes,
        &folder,
        &ready(vec![
            wire_file("src/notes.md", Some("hihost-git:/one"), false, (2, 1)),
            wire_file("added.md", None, false, (3, 0)),
            wire_file("gone.md", Some("hihost-git:/two"), true, (0, 5)),
        ]),
    );
    let entry = changes.folder_set(&folder).expect("the mirror entry");
    assert_eq!(entry.status, ChangesStatus::Ready);
    assert_eq!(entry.files.len(), 3);
    let modified = entry
        .files
        .iter()
        .find(|change| change.working.name() == "notes.md")
        .expect("the modified file");
    let before = modified.before.as_ref().expect("a tracked before side");
    assert_eq!(
        raw_ref(before).expect("decodes").1,
        "hihost-git:/one",
        "the before ref carries the host's content uri"
    );
    assert_eq!((modified.added, modified.removed), (Some(2), Some(1)));
    let added = entry
        .files
        .iter()
        .find(|change| change.working.name() == "added.md")
        .expect("the added file");
    assert!(added.before.is_none(), "an add has no old text");

    assert!(changes.base_lookup("/tmp/repo/src/notes.md").is_some());
    assert!(changes.base_lookup("/tmp/repo/gone.md").is_some());
    assert!(
        changes.base_lookup("/tmp/repo/added.md").is_none(),
        "no before, no ref"
    );
    assert_eq!(
        changes.folder_set(&folder).expect("the set").generation(),
        1,
        "the landing bumped the set's generation"
    );
}

#[test]
fn the_fold_mirrors_the_official_reducers() {
    let (mut changes, folder) = mirror();
    adopt_wire(
        &mut changes,
        &folder,
        &ready(vec![wire_file("a.md", Some("r1"), false, (1, 1))]),
    );

    fold_wire(
        &mut changes,
        &folder,
        &[StateAction::ChangesetContentChanged(Box::new(
            ChangesetContentChangedAction {
                files: vec![
                    wire_file("b.md", Some("r2"), false, (2, 2)),
                    wire_file("c.md", None, false, (1, 0)),
                ],
                operations: None,
            },
        ))],
    );
    let entry = changes.folder_set(&folder).unwrap();
    assert_eq!(entry.files.len(), 2);
    assert_eq!(entry.status, ChangesStatus::Ready);
    assert!(
        changes.base_lookup("/tmp/repo/a.md").is_none(),
        "the replaced file's ref is gone"
    );
    assert!(changes.base_lookup("/tmp/repo/b.md").is_some());

    fold_wire(
        &mut changes,
        &folder,
        &[StateAction::ChangesetFileSet(ChangesetFileSetAction {
            file: wire_file("b.md", Some("r3"), false, (9, 9)),
        })],
    );
    let entry = changes.folder_set(&folder).unwrap();
    assert_eq!(entry.files.len(), 2, "an upsert replaces, never duplicates");
    let b = entry
        .files
        .iter()
        .find(|change| change.working.name() == "b.md")
        .unwrap();
    assert_eq!(b.added, Some(9));
    fold_wire(
        &mut changes,
        &folder,
        &[StateAction::ChangesetFileRemoved(
            ChangesetFileRemovedAction {
                file_id: "file:///tmp/repo/c.md".to_owned(),
            },
        )],
    );
    assert_eq!(changes.folder_set(&folder).unwrap().files.len(), 1);

    fold_wire(
        &mut changes,
        &folder,
        &[StateAction::ChangesetStatusChanged(
            ChangesetStatusChangedAction {
                status: ChangesetStatus::Computing,
                error: None,
            },
        )],
    );
    assert_eq!(
        changes.folder_set(&folder).unwrap().status,
        ChangesStatus::Computing
    );
    fold_wire(
        &mut changes,
        &folder,
        &[StateAction::ChangesetCleared(ChangesetClearedAction {})],
    );
    let entry = changes.folder_set(&folder).unwrap();
    assert!(entry.files.is_empty());
    assert!(
        changes.base_lookup("/tmp/repo/b.md").is_none(),
        "cleared files clear their refs"
    );
}

#[test]
fn a_failed_subscribe_reports_on_the_row() {
    let (mut changes, folder) = mirror();
    changes.adopt_error(&folder, "not a repository".to_owned());
    let entry = changes.folder_set(&folder).unwrap();
    assert_eq!(
        entry.status,
        ChangesStatus::Error("not a repository".to_owned())
    );
    let mut items = rpds::HashTrieMapSync::new_sync();
    let node = folder_node(
        &folder,
        Some(entry),
        &mut items,
        (gfx::Color::GREEN, gfx::Color::RED),
        gfx::Color::WHITE,
    );
    assert_eq!(
        rows_of(&node),
        vec![
            (0, "repo".to_owned(), false),
            (1, "not a repository".to_owned(), false),
        ]
    );
}

fn rows_of(node: &ForestNode<ResourceLocation>) -> Vec<(u8, String, bool)> {
    fn walk(node: &ForestNode<ResourceLocation>, depth: u8, out: &mut Vec<(u8, String, bool)>) {
        out.push((depth, node.label.clone(), node.pick));
        for child in &node.children {
            walk(child, depth + 1, out);
        }
    }
    let mut out = Vec::new();
    walk(node, 0, &mut out);
    out
}

#[test]
fn a_refresh_over_a_standing_list_marks_the_root_row() {
    let (mut changes, folder) = mirror();
    adopt_wire(
        &mut changes,
        &folder,
        &ready(vec![wire_file("top.md", Some("r0"), false, (1, 0))]),
    );
    let trail = |changes: &Changes| {
        let mut items = rpds::HashTrieMapSync::new_sync();
        let node = folder_node(
            &folder,
            changes.folder_set(&folder),
            &mut items,
            (gfx::Color::GREEN, gfx::Color::RED),
            gfx::Color::WHITE,
        );
        (
            node.trail,
            node.children
                .iter()
                .map(|child| child.label.clone())
                .collect::<Vec<_>>(),
        )
    };
    assert_eq!(trail(&changes), (Vec::new(), vec!["top.md".to_owned()]));

    let status = |status| {
        StateAction::ChangesetStatusChanged(ahp_types::actions::ChangesetStatusChangedAction {
            status,
            error: None,
        })
    };
    fold_wire(&mut changes, &folder, &[status(ChangesetStatus::Computing)]);
    assert_eq!(
        trail(&changes),
        (
            vec![("refreshing…".to_owned(), gfx::Color::WHITE)],
            vec!["top.md".to_owned()]
        ),
        "the files stay and the root row shows the refresh"
    );

    fold_wire(&mut changes, &folder, &[status(ChangesetStatus::Ready)]);
    assert_eq!(trail(&changes), (Vec::new(), vec!["top.md".to_owned()]));
}

#[test]
fn the_tree_nests_dirs_first_and_compacts_chains() {
    let (mut changes, folder) = mirror();
    adopt_wire(
        &mut changes,
        &folder,
        &ready(vec![
            wire_file("top.md", Some("r0"), false, (1, 0)),
            wire_file("src/deep/inner/one.md", Some("r1"), false, (2, 1)),
            wire_file("src/deep/inner/two.md", None, false, (4, 0)),
            wire_file("docs/guide.md", Some("r2"), false, (0, 3)),
        ]),
    );
    let entry = changes.folder_set(&folder).unwrap();
    let mut items = rpds::HashTrieMapSync::new_sync();
    let node = folder_node(
        &folder,
        Some(entry),
        &mut items,
        (gfx::Color::GREEN, gfx::Color::RED),
        gfx::Color::WHITE,
    );
    assert_eq!(
        rows_of(&node),
        vec![
            (0, "repo".to_owned(), false),
            (1, "docs".to_owned(), false),
            (2, "guide.md".to_owned(), true),
            (1, "src/deep/inner".to_owned(), false),
            (2, "one.md".to_owned(), true),
            (2, "two.md".to_owned(), true),
            (1, "top.md".to_owned(), true),
        ]
    );
}

#[test]
fn activation_pairs_carry_the_exact_locations() {
    let (mut changes, folder) = mirror();
    adopt_wire(
        &mut changes,
        &folder,
        &ready(vec![
            wire_file("mod.md", Some("hihost-git:/base"), false, (1, 1)),
            wire_file("new.md", None, false, (2, 0)),
        ]),
    );
    let entry = changes.folder_set(&folder).unwrap();
    let mut items = rpds::HashTrieMapSync::new_sync();
    let _ = folder_node(
        &folder,
        Some(entry),
        &mut items,
        (gfx::Color::GREEN, gfx::Color::RED),
        gfx::Color::WHITE,
    );
    let key = |name: &str| {
        ResourceLocation::new(
            ResourceType::document(),
            Authority::new("local"),
            vec!["tmp".to_owned(), "repo".to_owned(), name.to_owned()],
        )
    };
    match items.get(&key("mod.md")) {
        Some(RowItem::Open {
            reveal: Some(new), ..
        }) => {
            assert_eq!(new, &key("mod.md"), "the new side IS the working copy");
        }
        other => panic!("expected a paired file row, got {:?}", other.is_some()),
    }

    // The PAIR itself now rides the canvas feed — the same entries,
    // normalized the way activation consumes them.
    let mut store = imba::store::Store::new();
    store.put_entity(changes_id(), changes);
    let (_, listing) = canvas::diff_canvas::canvas_files(
        &store,
        changes_id(),
        &changesview::hichanges::CanvasSource::WorkingCopy {
            folder: folder.clone(),
        },
    );
    let canvas::diff_canvas::CanvasListing::Ready(files) = listing else {
        panic!("a ready listing");
    };
    let by_key = |name: &str| {
        files
            .iter()
            .find(|file| file.new == key(name))
            .expect("a listed file")
    };
    assert_eq!(
        raw_ref(&by_key("mod.md").old).expect("a before ref").1,
        "hihost-git:/base"
    );
    assert_eq!(
        by_key("new.md").old.authority().as_str(),
        EMPTY_AUTHORITY,
        "an add's old side is the empty authority"
    );
}

#[test]
fn a_later_snapshot_supersedes_earlier_file_mutations_in_the_batch() {
    let (mut changes, folder) = mirror();
    // Three full snapshots and an interleaved upsert in ONE batch —
    // only the last snapshot (and what follows it) may cost a
    // conversion or a fold.
    let batch = vec![
        StateAction::ChangesetContentChanged(Box::new(ChangesetContentChangedAction {
            files: vec![wire_file("stale-one.md", None, false, (1, 0))],
            operations: None,
        })),
        StateAction::ChangesetFileSet(ChangesetFileSetAction {
            file: wire_file("stale-upsert.md", None, false, (1, 0)),
        }),
        StateAction::ChangesetContentChanged(Box::new(ChangesetContentChangedAction {
            files: vec![wire_file("stale-two.md", None, false, (1, 0))],
            operations: None,
        })),
        StateAction::ChangesetStatusChanged(ChangesetStatusChangedAction {
            status: ChangesetStatus::Ready,
            error: None,
        }),
        StateAction::ChangesetContentChanged(Box::new(ChangesetContentChangedAction {
            files: vec![wire_file("final.md", None, false, (2, 0))],
            operations: None,
        })),
        StateAction::ChangesetFileSet(ChangesetFileSetAction {
            file: wire_file("after.md", None, false, (3, 0)),
        }),
    ];
    let digested = digest_actions(&FileUris, &folder, &batch);
    let contents = digested
        .iter()
        .filter(|action| matches!(action, ChangeAction::Content(_)))
        .count();
    assert_eq!(contents, 1, "superseded snapshots never convert");
    changes.fold(&folder, digested);
    let entry = changes.folder_set(&folder).unwrap();
    assert_eq!(entry.status, ChangesStatus::Ready, "statuses all apply");
    let mut names: Vec<&str> = entry.files.iter().map(|file| file.working.name()).collect();
    names.sort_unstable();
    assert_eq!(
        names,
        vec!["after.md", "final.md"],
        "the last snapshot plus the mutations after it"
    );
}

#[test]
fn a_changeset_channel_follows_received_actions_and_reconciles() {
    use ahp_changes::changes::{ChangesWire, FolderSetOfferFunction, FolderWire};
    use ahp_wire::channels::{self, OfferFunction};

    let mut store = imba::store::Store::new();
    let ui = imba::ui::UiCtx::dont_use_too_slow();
    let wire_id: imba::store::Id<ChangesWire> = imba::store::Id::mint();
    let history_wire: imba::store::Id<ahp_changes::history::HistoryWire> = imba::store::Id::mint();
    let host = ahp_wire::client::HostId::LOCAL;
    let channel = ahp_wire::client::ChannelUri::new("hihost-changes://tmp/repo");
    store.put_entity(changes_id(), wired());
    store.put_entity(
        wire_id,
        ChangesWire::wired(
            changes_id(),
            history_wire,
            Some(Arc::new(FileUris)),
            Arc::new(|_, _, _, _| {}),
        ),
    );
    ChangesWire::seed_folder_for_tests(
        &mut store,
        wire_id,
        (host, ahp_wire::client::inert()),
        folder(),
        FolderWire {
            channel: Some(channel.clone()),
        },
    );
    changesview::hichanges::Changes::ensure_working_set(&mut store, changes_id(), &folder());
    let names = |store: &imba::store::Store| -> Vec<String> {
        let mut names: Vec<String> = changesview::hichanges::Changes::of(store, changes_id())
            .unwrap()
            .folder_set(&folder())
            .unwrap()
            .files
            .iter()
            .map(|file| file.working.name().to_owned())
            .collect();
        names.sort_unstable();
        names
    };
    let function = FolderSetOfferFunction {
        wire: wire_id,
        folder: folder(),
        uris: Arc::new(FileUris),
    };
    let fx = || imba::effect::Batch::new();

    // The first reconcile of the channel is the host's state: the
    // set is built from it.
    let subscribed = wire_state(&ready(vec![wire_file("one.md", None, false, (1, 0))]));
    channels::subscribed_on(&mut store, host, &channel, subscribed.clone());
    function.reconcile(
        &mut store,
        &ui,
        &mut fx().effects(),
        &channels::testing::first_reconcile(subscribed),
    );
    assert_eq!(names(&store), ["one.md"]);

    // Actions that the host applied fold in, in order.
    let offer = channels::host_applies::<ahp_state::changeset::ChangesetState>(
        &mut store,
        host,
        &channel,
        [
            StateAction::ChangesetFileSet(ChangesetFileSetAction {
                file: wire_file("late.md", None, false, (1, 0)),
            }),
            StateAction::ChangesetStatusChanged(ChangesetStatusChangedAction {
                status: ChangesetStatus::Computing,
                error: None,
            }),
        ],
    )
    .expect("the record");
    function.offer(&mut store, &ui, &mut fx().effects(), &offer);
    assert_eq!(names(&store), ["late.md", "one.md"]);
    assert_eq!(
        changesview::hichanges::Changes::of(&store, changes_id())
            .unwrap()
            .folder_set(&folder())
            .unwrap()
            .status,
        ChangesStatus::Computing
    );

    // A reconnect answered with the host's state: the actions that
    // led to it are lost, and the set is what the state says.
    let reconcile = channels::host_replaces_state::<ahp_state::changeset::ChangesetState>(
        &mut store,
        host,
        &channel,
        wire_state(&ready(vec![wire_file("only.md", None, false, (2, 0))])),
    )
    .expect("the record");
    function.reconcile(&mut store, &ui, &mut fx().effects(), &reconcile);
    assert_eq!(names(&store), ["only.md"]);
    assert_eq!(
        changesview::hichanges::Changes::of(&store, changes_id())
            .unwrap()
            .folder_set(&folder())
            .unwrap()
            .status,
        ChangesStatus::Ready
    );
}

/// PERF REGRESSION (docs/perf-issue.md §2): a poll batch carrying
/// SEVERAL full snapshots of a skia-sized changeset must digest at
/// the cost of ONE — the superseded ones are dropped before any wire
/// `Value` is parsed. Before the coalesce (and with `entry_of`
/// deep-cloning every payload) a backlogged batch cost O(snapshots ×
/// files × payload): the multi-second drawer freezes.
#[test]
fn digesting_a_backlogged_skia_sized_batch_costs_one_snapshot() {
    let files = 1500usize;
    // The wire payloads carry arbitrary host JSON — give each side
    // real bulk so a hidden deep-clone would surface in the ratio.
    let bulk: Vec<String> = (0..40).map(|n| format!("hunk payload line {n}")).collect();
    let snapshot = |salt: usize| -> StateAction {
        let files = (0..files)
            .map(|n| {
                let abs = format!("/tmp/repo/src/file{n}.md");
                ChangesetFile {
                    id: format!("file://{abs}"),
                    edit: FileEdit {
                        before: Some(json!({
                            "uri": format!("file://{abs}"),
                            "content": {"uri": format!("hihost-git:/r{salt}")},
                            "bulk": bulk,
                        })),
                        after: Some(json!({"uri": format!("file://{abs}"), "bulk": bulk})),
                        diff: Some(json!({"added": salt as i64, "removed": 1, "bulk": bulk})),
                    },
                    reviewed: None,
                    meta: None,
                }
            })
            .collect();
        StateAction::ChangesetContentChanged(Box::new(ChangesetContentChangedAction {
            files,
            operations: None,
        }))
    };

    let (mut changes, folder) = mirror();
    let median_ms = |actions: &[StateAction], folder: &ResourceLocation| -> f64 {
        let mut times = Vec::new();
        for _ in 0..5 {
            let started = std::time::Instant::now();
            let digested = digest_actions(&FileUris, folder, actions);
            times.push(started.elapsed().as_secs_f64() * 1000.0);
            assert_eq!(
                digested
                    .iter()
                    .filter(|action| matches!(action, ChangeAction::Content(_)))
                    .count(),
                1,
                "one surviving snapshot per batch"
            );
        }
        times.sort_by(|a, b| a.partial_cmp(b).unwrap());
        times[times.len() / 2]
    };

    let lone = [snapshot(7)];
    let backlog: Vec<StateAction> = (0..8).map(snapshot).collect();
    let one = median_ms(&lone, &folder);
    let eight = median_ms(&backlog, &folder);
    eprintln!(
        "[perf] digest median over {files} files: 1 snapshot {one:.2}ms, 8 snapshots {eight:.2}ms"
    );
    assert!(
        eight < (one * 3.0).max(2.0),
        "superseded snapshots must never convert: 1x {one:.2}ms vs 8x {eight:.2}ms"
    );

    // And the UI-thread share — the fold of finished entries — stays
    // a fraction of the digestion it was freed from.
    let digested = digest_actions(&FileUris, &folder, &backlog);
    let started = std::time::Instant::now();
    changes.fold(&folder, digested);
    let fold_ms = started.elapsed().as_secs_f64() * 1000.0;
    eprintln!("[perf] fold median over {files} files: {fold_ms:.2}ms");
    assert_eq!(changes.folder_set(&folder).unwrap().files.len(), files);
}
