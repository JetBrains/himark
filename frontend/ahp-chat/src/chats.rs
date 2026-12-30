// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use gfx::Pt;
use imba::store::Store;
use imba::ui::UiCtx;

use crate::chat::{ChatPanel, ChatPanelCommand, ChatViewId};
use ahp_wire::client::{ChatUri, SessionUri};

/// The conversations of ONE session — a collection reached by its
/// `Id<Chats>` and nothing else (docs/entities.md). The id is wired
/// into every record and pane at the mint, carried by the session row
/// and the navigation place, and stamped on every feed landing: no
/// road consults the catalog to find a chat, so a command gathered for
/// another session cannot file a record anywhere but home.
#[derive(Clone)]
pub struct Chats {
    /// The recents the composer's `@` completion lists — wired at the
    /// session mint (docs/entities.md law 4).
    recents: imba::store::Id<recents::RecentLocations>,

    /// The catalog consults the chat needs, wired at the ceremony —
    /// the chat sits below the catalog and holds only these roads.
    catalog: Catalog,

    chats: rpds::HashTrieMapSync<ChatUri, ChatPanel>,
}

/// The catalog's answers to the chat, as ceremony-wired closures:
/// the host's uri map and agents, a session's channel digest and
/// folders, and the latest-turn note. The one place that knows the
/// catalog builds these (law 4).
#[derive(Clone)]
pub struct Catalog {
    pub uris: std::sync::Arc<
        dyn Fn(
                &Store,
                ahp_wire::client::HostId,
            ) -> Option<std::sync::Arc<dyn ahp_wire::client::ResourceUriMap>>
            + Send
            + Sync,
    >,
    pub agents: std::sync::Arc<
        dyn Fn(&Store, ahp_wire::client::HostId) -> Vec<ahp_types::state::AgentInfo> + Send + Sync,
    >,
    pub channel: std::sync::Arc<
        dyn Fn(&Store, &ahp_wire::SessionId) -> Option<ahp_wire::client::SessionChannel>
            + Send
            + Sync,
    >,
    pub note_turn:
        std::sync::Arc<dyn Fn(&mut Store, ahp_wire::client::HostId, &ChatUri, &str) + Send + Sync>,
    pub folders: std::sync::Arc<
        dyn Fn(&Store, &ahp_wire::SessionId) -> Vec<editor::location::ResourceLocation>
            + Send
            + Sync,
    >,
    /// What the composer may offer for the session's folder: whether
    /// the session is still newborn, and the host's recent folders.
    pub folder_picks: std::sync::Arc<
        dyn Fn(&Store, &ahp_wire::SessionId) -> crate::session_toolbar::FolderPicks + Send + Sync,
    >,
    /// The SESSION's title as the catalog carries it — what the pane
    /// is named by. The chat's own title is its birth title and never
    /// moves (the host retitles the session on the first prompt, not
    /// the chat); `None` while the catalog has no summary yet.
    pub session_title:
        std::sync::Arc<dyn Fn(&Store, &ahp_wire::SessionId) -> Option<String> + Send + Sync>,
}

impl Catalog {
    /// A catalog that answers nothing — the stand-in wherever no
    /// ceremony wired the real one (unit tests, a collection minted
    /// bare).
    pub fn noop() -> Self {
        Catalog {
            uris: std::sync::Arc::new(|_, _| None),
            agents: std::sync::Arc::new(|_, _| Vec::new()),
            channel: std::sync::Arc::new(|_, _| None),
            note_turn: std::sync::Arc::new(|_, _, _, _| {}),
            folders: std::sync::Arc::new(|_, _| Vec::new()),
            folder_picks: std::sync::Arc::new(|_, _| Default::default()),
            session_title: std::sync::Arc::new(|_, _| None),
        }
    }
}

impl Chats {
    /// A collection wired to its sibling — minted by the session
    /// ceremony, and by tests that stand one up alone.
    pub fn wired(recents: imba::store::Id<recents::RecentLocations>, catalog: Catalog) -> Self {
        Self {
            recents,
            catalog,
            chats: rpds::HashTrieMapSync::new_sync(),
        }
    }

    /// The ceremony-wired catalog roads — the panels reach them
    /// through their collection.
    pub fn catalog(store: &Store, chats: imba::store::Id<Chats>) -> Option<Catalog> {
        Some(store.entity(chats)?.catalog.clone())
    }

    pub fn recents(&self) -> imba::store::Id<recents::RecentLocations> {
        self.recents
    }

    /// TEST SUPPORT: no production caller outside this crate.
    #[doc(hidden)]
    pub fn chat_ref<'a>(
        store: &'a Store,
        chats: imba::store::Id<Chats>,
        chat: &ChatUri,
    ) -> Option<&'a ChatPanel> {
        store.entity(chats)?.chats.get(chat)
    }

    pub fn chat(store: &Store, chats: imba::store::Id<Chats>, chat: &ChatUri) -> Option<ChatPanel> {
        Self::chat_ref(store, chats, chat).cloned()
    }

    pub fn holds(&self, chat: &ChatUri) -> bool {
        self.chats.contains_key(chat)
    }

    pub(crate) fn uris(&self) -> Vec<ChatUri> {
        self.chats.keys().cloned().collect()
    }

    pub fn is_empty(&self) -> bool {
        self.chats.is_empty()
    }

    /// File a record back BY ID — the panel carries its collection
    /// (wired at mint), so a write-back cannot land in the session a
    /// command happened to be gathered for.
    pub fn put(store: &mut Store, chats: imba::store::Id<Chats>, chat: ChatUri, panel: ChatPanel) {
        let Some(mut rows) = store.entity(chats).cloned() else {
            return;
        };
        rows.chats.insert_mut(chat, panel);
        store.put_entity(chats, rows);
    }

    pub fn open(
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        chats: imba::store::Id<Chats>,
        server: ahp_wire::client::HostId,
        session: SessionUri,
        chat: ChatUri,
    ) -> Box<dyn hikit::panel::DynPanelView> {
        Self::open_with(store, ui, chats, server, session, chat, None)
    }

    /// Open a chat INTO its collection: the caller holds the id (the
    /// window's session at session entry); the record is minted here if
    /// the collection does not hold it yet.
    /// Ensure the chat RECORD exists — the model half of opening;
    /// every pane flavor mints over it.
    pub fn ensure_chat(
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        chats: imba::store::Id<Chats>,
        server: ahp_wire::client::HostId,
        session: SessionUri,
        chat: ChatUri,
        initial_prompt: Option<String>,
    ) {
        let known = Self::chat_ref(store, chats, &chat).is_some();
        if !known {
            eprintln!("[higent] minting a chat record: {chat}");
            let catalog = Self::catalog(store, chats).unwrap_or_else(Catalog::noop);
            let mut panel = ChatPanel::new(
                store,
                ui,
                server,
                session.clone(),
                chats,
                chat.clone(),
                catalog,
            );
            if let Some(prompt) = initial_prompt {
                panel = panel.with_initial_prompt(prompt);
            }
            Self::put(store, chats, chat.clone(), panel);
        }
    }

    pub fn open_with(
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        chats: imba::store::Id<Chats>,
        server: ahp_wire::client::HostId,
        session: SessionUri,
        chat: ChatUri,
        initial_prompt: Option<String>,
    ) -> Box<dyn hikit::panel::DynPanelView> {
        Self::ensure_chat(
            store,
            ui,
            chats,
            server,
            session,
            chat.clone(),
            initial_prompt,
        );
        Box::new(ChatPane::new(chats, chat))
    }

    /// Every chat of one collection.
    pub fn list(store: &Store, chats: imba::store::Id<Chats>) -> Vec<ChatUri> {
        store.entity(chats).map(Chats::uris).unwrap_or_default()
    }
}

/// What the chats collection answers to, behind its `At` address
/// (docs/entities.md law 5): the panel road — feed landings and model
/// performs, keyed by the collection's PRIVATE uri.
#[derive(Clone)]
pub enum ChatsCommand {
    Panel(ChatUri, ChatPanelCommand),
}

impl std::fmt::Display for ChatsCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ChatsCommand::Panel(_, command) => command.fmt(out),
        }
    }
}

impl imba::store::Entity for Chats {
    type Command = ChatsCommand;

    fn perform(
        &mut self,
        _id: imba::store::Id<Self>,
        command: ChatsCommand,
        store: &mut Store,
        ui: &imba::ui::UiCtx,
        fx: &mut imba::effect::Effects<'_, ChatsCommand>,
    ) {
        match command {
            ChatsCommand::Panel(chat, command) => {
                let Some(mut panel) = self.chats.get(&chat).cloned() else {
                    return;
                };
                let scope = chat.clone();
                fx.scope(
                    move |command: ChatPanelCommand| ChatsCommand::Panel(scope.clone(), command),
                    |fx| panel.perform_model(store, ui, command, fx),
                );
                self.chats.insert_mut(chat, panel);
            }
        }
    }

    fn destroy(&mut self, _store: &mut Store) {
        // The records are the collection's PRIVATE schema — nothing to
        // retract.
    }
}

/// Boot a chat's feed by id, pane or no pane: liveness never depends
/// on the chat being laid out — a hidden or not-yet-shown chat still
/// connects and streams (the window merely chooses what to paint).
pub struct BootChat {
    pub chats: imba::store::Id<Chats>,
    pub chat: ChatUri,
}

impl imba::command::DynamicCommand for BootChat {
    fn id(&self) -> &'static str {
        "agent.chat-boot"
    }
    fn name(&self) -> String {
        "Boot Chat".to_owned()
    }
    fn perform(&self, store: &mut Store, _ui: &imba::ui::UiCtx, _fx: &mut imba::command::Fx<'_>) {
        let Some(mut panel) = Chats::chat(store, self.chats, &self.chat) else {
            return;
        };
        let boots = panel.boot_feed();
        Chats::put(store, self.chats, self.chat.clone(), panel);
        if boots {
            imba::command::Requests::push(
                store,
                std::sync::Arc::new(EnsureChatFeed {
                    chats: self.chats,
                    chat: self.chat.clone(),
                }),
            );
        }
    }
}

pub(crate) struct EnsureChatFeed {
    pub chats: imba::store::Id<Chats>,
    pub chat: ChatUri,
}

impl imba::command::DynamicCommand for EnsureChatFeed {
    fn id(&self) -> &'static str {
        "agent.chat-subscribe"
    }
    fn name(&self) -> String {
        "Subscribe Chat".to_owned()
    }
    fn perform(&self, store: &mut Store, _ui: &imba::ui::UiCtx, fx: &mut imba::command::Fx<'_>) {
        let chats = self.chats;
        let Some(mut panel) = Chats::chat(store, chats, &self.chat) else {
            return;
        };
        let host = panel.server();
        if ahp_wire::client::Servers::client(store, host).is_none() {
            panel.mark_failed("unregistered server".to_owned());
            Chats::put(store, chats, self.chat.clone(), panel);
            return;
        }
        Chats::put(store, chats, self.chat.clone(), panel);
        eprintln!("[higent] chat feed SUBSCRIBES anew: {}", self.chat);
        ahp_wire::channels::subscribe::<ahp_state::chat::ChatState>(
            store,
            fx,
            host,
            &self.chat.as_channel(),
            std::sync::Arc::new(ChatOfferFunction {
                chats,
                chat: self.chat.clone(),
            }),
        );
    }
}

/// The offer function of a chat channel. The panel is held by its
/// collection, so each message reaches it as an addressed command.
/// Follow-ups are performed next and in push order: the panel takes
/// the messages in the order the record took them.
struct ChatOfferFunction {
    chats: imba::store::Id<Chats>,
    chat: ChatUri,
}

impl ChatOfferFunction {
    fn to_panel(&self, fx: &mut imba::command::Fx<'_>, command: ChatPanelCommand) {
        fx.follow_up(imba::command::Verb::at(
            self.chats,
            ChatsCommand::Panel(self.chat.clone(), command),
        ));
    }
}

impl ahp_wire::channels::OfferFunction<ahp_state::chat::ChatState> for ChatOfferFunction {
    fn offer(
        &self,
        _store: &mut Store,
        _ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
        offer: &ahp_wire::channels::Offer<ahp_state::chat::ChatState>,
    ) {
        self.to_panel(fx, ChatPanelCommand::Offer(std::sync::Arc::new(offer.clone())));
    }

    fn reconcile(
        &self,
        _store: &mut Store,
        _ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
        reconcile: &ahp_wire::channels::Reconcile<ahp_state::chat::ChatState>,
    ) {
        self.to_panel(
            fx,
            ChatPanelCommand::Reconcile(std::sync::Arc::new(reconcile.clone())),
        );
    }

    fn closed(
        &self,
        _store: &mut Store,
        _ui: &imba::ui::UiCtx,
        fx: &mut imba::command::Fx<'_>,
        reason: &str,
    ) {
        self.to_panel(fx, ChatPanelCommand::Closed(reason.to_owned()));
    }
}

/// The WHOLE chat pane — the workbench flavor: the transcript in
/// its scroller over the composer band, one widget. Shares the
/// claim/perform/park road (`PaneSeat`) with the native shell's
/// part flavors (TranscriptPane, ComposerPane).
#[derive(Clone)]
pub struct ChatPane {
    seat: PaneSeat,
}

impl ChatPane {
    /// Storeless by design (session rows mint with `&Store`): the mount
    /// is CLAIMED from the model on the pane's first command
    /// (`claim_view`), which adopts the parked one when there is one.
    pub fn new(chats: imba::store::Id<Chats>, chat: ChatUri) -> Self {
        Self {
            seat: PaneSeat::new(chats, chat),
        }
    }

    pub fn chat(&self) -> &ChatUri {
        &self.seat.chat
    }

    /// The collection this pane addresses.
    pub fn chats(&self) -> imba::store::Id<Chats> {
        self.seat.chats
    }

    /// Land the keyboard in the composer. A fresh view already starts
    /// there; an adopted one keeps its last area (a transcript click
    /// sticks), so fronting the chat resets it explicitly.
    pub fn focus_composer(&self, store: &mut Store) {
        let Some(view) = self.seat.view else {
            return;
        };
        let Some(mut panel) = Chats::chat(store, self.seat.chats, &self.seat.chat) else {
            return;
        };
        panel.focus_view(view, crate::chat::ChatArea::Composer);
        Chats::put(store, self.seat.chats, self.seat.chat.clone(), panel);
    }

    /// Test probes for the ⌘I regression: which area the pane's view
    /// focuses, and a way to park it on the transcript first.
    #[doc(hidden)]
    pub fn focus_area(&self, store: &Store) -> Option<crate::chat::ChatArea> {
        let view = self.seat.view?;
        Chats::chat_ref(store, self.seat.chats, &self.seat.chat)?.focus_area_view(view)
    }

    #[doc(hidden)]
    pub fn set_focus_area(&self, store: &mut Store, area: crate::chat::ChatArea) {
        let Some(view) = self.seat.view else {
            return;
        };
        let Some(mut panel) = Chats::chat(store, self.seat.chats, &self.seat.chat) else {
            return;
        };
        panel.focus_view(view, area);
        Chats::put(store, self.seat.chats, self.seat.chat.clone(), panel);
    }

    /// The pane goes but the MOUNT stays — parked and still fed, so the
    /// walk back re-displays it instead of rebuilding every cell's
    /// document. The chat itself is session truth either way.
    fn park(&mut self, store: &mut Store) {
        self.seat.park(store);
    }
}

impl imba::View for ChatPane {
    type Command = ChatPanelCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, ChatPanelCommand> {
        self.seat.focus_data(store, ui)
    }

    fn destroy(&mut self, store: &mut Store, _fx: &mut imba::effect::Effects<'_, Self::Command>) {
        self.park(store);
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        self.seat.perform(store, ui, command, fx);
    }

    fn display<'a>(
        &'a self,
        arena: &'a imba::arena::Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        {
            match self.seat.view.and_then(|view| {
                crate::chats::Chats::chat_ref(store, self.seat.chats, &self.seat.chat)
                    .and_then(|panel| panel.display_view(arena, store, ui, view))
            }) {
                Some(shown) => imba::layout::LayoutBox::new(arena, shown),
                // No view record yet: the shared boot leaf.
                None => imba::layout::LayoutBox::new(arena, crate::chats::PaneSeat::boot()),
            }
        }
    }
}

/// The chat pane's navigation identity: the collection and the chat.
/// A recorded place is what makes leaving a chat WALKABLE — without
/// one, a navigation away pushes nothing and back has nowhere to
/// return.
#[derive(Clone, PartialEq)]
pub struct ChatPlace {
    pub chats: imba::store::Id<Chats>,
    pub chat: ChatUri,
}

impl hikit::navigation::Place for ChatPlace {}

/// The walk-back road: re-mint the reference pane off the session row.
/// A dismantled chat has no home to walk back to.
pub struct ChatNavigator;

impl hikit::navigation::Navigator for ChatNavigator {
    type Place = ChatPlace;

    fn navigate(
        &self,
        store: &mut Store,
        _ui: &UiCtx,
        place: &ChatPlace,
        _fx: &mut imba::command::Fx<'_>,
    ) -> Option<Box<dyn hikit::panel::DynPanelView>> {
        // The ChatRow arm of the shell's row mint, inlined: the pane
        // is minted off the id; a dismantled chat has no home.
        store
            .entity(place.chats)
            .filter(|rows| rows.holds(&place.chat))
            .map(|_| {
                Box::new(ChatPane::new(place.chats, place.chat.clone()))
                    as Box<dyn hikit::panel::DynPanelView>
            })
    }
}

impl hikit::panel::PanelView for ChatPane {
    type Place = ChatPlace;

    fn pane_row(&self) -> Option<hikit::pane_row::PaneRow> {
        Some(hikit::pane_row::PaneRow::new(crate::chats::ChatRow(
            self.seat.chats,
            self.seat.chat.clone(),
        )))
    }

    fn navigation_location(&self, _store: &Store) -> Option<ChatPlace> {
        Some(ChatPlace {
            chats: self.seat.chats,
            chat: self.seat.chat.clone(),
        })
    }

    fn navigate_to(
        &mut self,
        _store: &mut Store,
        place: &ChatPlace,
        _fx: &mut imba::command::Fx<'_>,
    ) -> bool {
        place.chats == self.seat.chats && place.chat == self.seat.chat
    }

    fn title(&self, store: &Store) -> String {
        pane_title(store, self.seat.chats, &self.seat.chat)
    }

    fn subtitle(&self, store: &Store) -> Option<String> {
        Chats::chat_ref(store, self.seat.chats, &self.seat.chat)
            .and_then(|panel| panel.folder_name())
    }

    fn collapsed_height(&self, store: &Store, nominal_height: Pt) -> Option<Pt> {
        Chats::chat_ref(store, self.seat.chats, &self.seat.chat)
            .map(|panel| panel.footer_height(store, nominal_height))
    }

    // Closing the PANE must not end the CONVERSATION: the pane is a
    // reference view; the chat is session truth in `Chats`, its feed
    // keeps landing turns, and ⌘I / the widget drawer / back all
    // re-mint the pane from it. The chat dies with its session, not
    // with a workbench slot. (The remove here was the sheet era's
    // lifecycle — it made reopening impossible.)
    //
    // The MOUNT does end here: closed is closed, and a mount nobody
    // shows must not keep laying every part that streams in.
    fn dismantle(&mut self, store: &mut Store) {
        self.seat.dismantle(store);
    }

    /// Walked away from, or displaced by another panel — not closed:
    /// the instance goes, the laid mount stays parked for the walk back.
    fn displaced(&mut self, store: &mut Store) {
        self.park(store);
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[derive(Clone, PartialEq)]
pub struct ChatRow(
    pub imba::store::Id<crate::chats::Chats>,
    pub ahp_wire::client::ChatUri,
);

impl hikit::pane_row::Row for ChatRow {}

/// The shared SEAT of every chat pane flavor — the collection, the
/// chat, and the claimed mount. The flavors (whole, transcript,
/// composer band) differ only in what they DISPLAY; claiming,
/// performing, parking and closing are one road.
#[derive(Clone)]
pub(crate) struct PaneSeat {
    pub(crate) chats: imba::store::Id<Chats>,
    pub(crate) chat: ChatUri,
    pub(crate) view: Option<ChatViewId>,
}

impl PaneSeat {
    pub(crate) fn new(chats: imba::store::Id<Chats>, chat: ChatUri) -> Self {
        Self {
            chats,
            chat,
            view: None,
        }
    }

    pub(crate) fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: ChatPanelCommand,
        fx: &mut imba::effect::Effects<'_, ChatPanelCommand>,
    ) {
        let Some(mut panel) = Chats::chat(store, self.chats, &self.chat) else {
            return;
        };
        let view = match self.view {
            Some(view) => view,
            None => {
                let view = panel.claim_view(store, ui, fx);
                self.view = Some(view);
                view
            }
        };
        panel.perform_in_view(store, ui, view, command, fx);
        Chats::put(store, self.chats, self.chat.clone(), panel);
    }

    pub(crate) fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, ChatPanelCommand> {
        match (self.view, Chats::chat_ref(store, self.chats, &self.chat)) {
            (Some(view), Some(panel)) => panel.focus_data_view(store, ui, view),
            _ => imba::focus::FocusData::default(),
        }
    }

    /// The pane goes but the MOUNT stays — parked and still fed.
    pub(crate) fn park(&mut self, store: &mut Store) {
        let Some(view) = self.view.take() else {
            return;
        };
        let Some(mut panel) = Chats::chat(store, self.chats, &self.chat) else {
            return;
        };
        panel.park_view(view);
        Chats::put(store, self.chats, self.chat.clone(), panel);
    }

    /// Closed for real: the mount goes; the chat stays session truth.
    pub(crate) fn dismantle(&mut self, store: &mut Store) {
        let Some(view) = self.view.take() else {
            return;
        };
        let Some(mut panel) = Chats::chat(store, self.chats, &self.chat) else {
            return;
        };
        panel.close_view(store, view);
        Chats::put(store, self.chats, self.chat.clone(), panel);
    }

    pub(crate) fn title(&self, store: &Store) -> String {
        pane_title(store, self.chats, &self.chat)
    }

    /// No view record yet (panes mint storeless): a blank frame
    /// whose paint asks for Boot — the perform road builds the
    /// view and subscribes. It fills the room it is given; under an
    /// unbounded height (the measure ask) it is 100 tall.
    pub(crate) fn boot<'a>(
    ) -> impl imba::layout::Layout<'a, ChatPanelCommand> + imba::layout::LayoutValue + 'a {
        use imba::layout::LayoutExt as _;
        imba::layout::Fill::<ChatPanelCommand>::new()
            .on_event(
                |_arena: &imba::arena::Arena, event: &imba::event::Event<'_>, _size| match event {
                    imba::event::Event::Paint { .. } => {
                        imba::event::EventResult::command(crate::chat::ChatPanelCommand::Boot)
                    }
                    _ => imba::event::EventResult::Ignored,
                },
            )
            .min_height(Pt(50.0))
    }
}

/// A chat pane's name: the SESSION's title as the catalog carries it
/// (the host retitles the session on its first prompt), falling back
/// to the chat's own title — its birth title — while the catalog has
/// none, and to a plain word with no record at all.
pub(crate) fn pane_title(store: &Store, chats: imba::store::Id<Chats>, chat: &ChatUri) -> String {
    let Some(panel) = Chats::chat_ref(store, chats, chat) else {
        return "Agent Chat".to_owned();
    };
    Chats::catalog(store, chats)
        .and_then(|catalog| (catalog.session_title)(store, &panel.session_id()))
        .filter(|title| !title.trim().is_empty())
        .unwrap_or_else(|| panel.title_text())
}
