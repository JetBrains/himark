// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! Views a script builds and shows (docs/scripting-ui.md). A view is
//! a persistent value: a script builds and changes it on the worker
//! and the UI thread shows it. An event for one of the script's
//! callbacks is noted in the store by the view that received it and
//! sent to the run by the place that shows the view.

use std::collections::HashMap;
use std::sync::{Arc, Mutex};

use editor::before_inlay::BeforeCommand;
use editor::document::Document;
use editor::editor_view::{EditorCommand, EditorView};
use editor::env::Themes;
use gfx::{Pt, Size};
use imba::arena::Arena;
use imba::constraints::Constraints;
use imba::dyn_view::{DynCommand, DynView};
use imba::effect::Effects;
use imba::event::{Event, EventResult};
use imba::layout::{Column, Layout, LayoutExt, LayoutValue, Row};
use imba::store::Store;
use imba::thunk_ext::ThunkExt as _;
use imba::ui::UiCtx;
use imba::View;
use imba::Widget;

/// A view a script can hold: a `View` that is cloned cheaply, crosses
/// threads, and names the members a script reads and replaces.
pub trait ScriptView: Send + Sync + 'static {
    /// The name the view was built under.
    fn kind(&self) -> &'static str;

    fn clone_view(&self) -> Box<dyn ScriptView>;

    fn view(&self) -> &dyn DynView;

    fn view_mut(&mut self) -> &mut dyn DynView;

    fn get(&self, key: &str) -> Option<Member>;

    /// A copy of the view with one member replaced.
    fn with(
        &self,
        key: &str,
        value: Member,
        cx: &BuildContext<'_>,
    ) -> Result<Arc<dyn ScriptView>, String>;

    /// Whether `command` is the view's own upkeep (a new width, the
    /// result of an effect) and not the user's doing: performing it
    /// moves no focus.
    fn passive(&self, _command: &DynCommand) -> bool {
        false
    }
}

/// What a view is built with on the worker: the effect handler's
/// store and `UiCtx` (`editor::env::BackgroundLayout`), and the theme.
pub struct BuildContext<'a> {
    pub store: &'a Store,
    pub ui: &'a UiCtx,
    pub theme: &'a editor::theme::Theme,
}

/// A member of a view, or an argument it is built from.
#[derive(Clone)]
pub enum Member {
    Json(serde_json::Value),
    View(Arc<dyn ScriptView>),
    Views(rpds::VectorSync<Arc<dyn ScriptView>>),
    /// The id of a callback of the script.
    Handler(u32),
}

impl Member {
    fn text(self, key: &str) -> Result<Arc<str>, String> {
        match self {
            Member::Json(serde_json::Value::String(text)) => Ok(text.into()),
            _ => Err(format!("`{key}` is a string")),
        }
    }

    fn view(self, key: &str) -> Result<Arc<dyn ScriptView>, String> {
        match self {
            Member::View(view) => Ok(view),
            _ => Err(format!("`{key}` is a view")),
        }
    }

    fn views(self, key: &str) -> Result<rpds::VectorSync<Arc<dyn ScriptView>>, String> {
        match self {
            Member::Views(views) => Ok(views),
            Member::Json(serde_json::Value::Array(items)) if items.is_empty() => {
                Ok(rpds::VectorSync::new_sync())
            }
            _ => Err(format!("`{key}` is a list of views")),
        }
    }

    fn handler(self, key: &str) -> Result<Option<u32>, String> {
        match self {
            Member::Handler(id) => Ok(Some(id)),
            Member::Json(serde_json::Value::Null) => Ok(None),
            _ => Err(format!("`{key}` is a function")),
        }
    }
}

/// A view as a script's value: what `Value::Opaque` holds.
pub struct ViewHandle(pub Arc<dyn ScriptView>);

pub fn view_value(view: Arc<dyn ScriptView>) -> hisnapshot::Value {
    hisnapshot::Value::opaque(ViewHandle(view))
}

fn member_value(member: Member) -> hisnapshot::Value {
    match member {
        Member::Json(value) => hisnapshot::Value::Json(value),
        Member::View(view) => view_value(view),
        Member::Views(views) => hisnapshot::Value::node(hisnapshot::Items(
            views.iter().cloned().map(view_value).collect(),
        )),
        Member::Handler(_) => hisnapshot::Value::Json(serde_json::Value::Null),
    }
}

/// The arguments of a view function: a JSON object whose values may
/// refer to views passed with the call (`{"$view": index}`) and to
/// callbacks (`{"$handler": id}`).
pub struct Arguments {
    members: serde_json::Map<String, serde_json::Value>,
    views: Vec<Arc<dyn ScriptView>>,
}

impl Arguments {
    fn new(argument: serde_json::Value, passed: &[crate::run::Attachment]) -> Result<Self, String> {
        let views = passed
            .iter()
            .map(|value| {
                value
                    .downcast_ref::<ViewHandle>()
                    .map(|handle| Arc::clone(&handle.0))
                    .ok_or_else(|| "a value passed to a view function is not a view".to_owned())
            })
            .collect::<Result<_, _>>()?;
        match argument {
            serde_json::Value::Object(members) => Ok(Self { members, views }),
            serde_json::Value::Null => Ok(Self {
                members: Default::default(),
                views,
            }),
            _ => Err("the arguments of a view are an object".to_owned()),
        }
    }

    fn member(&self, value: &serde_json::Value) -> Result<Member, String> {
        let passed = |value: &serde_json::Value| {
            let index = value.get("$view")?.as_u64()?;
            Some(self.views.get(index as usize).cloned())
        };
        if let Some(view) = passed(value) {
            return view
                .map(Member::View)
                .ok_or_else(|| "a view was not passed with the call".to_owned());
        }
        if let Some(id) = value.get("$handler").and_then(serde_json::Value::as_u64) {
            return Ok(Member::Handler(id as u32));
        }
        if let Some(items) = value.as_array().filter(|items| {
            !items.is_empty() && items.iter().all(|item| item.get("$view").is_some())
        }) {
            return items
                .iter()
                .map(|item| passed(item).flatten())
                .collect::<Option<rpds::VectorSync<_>>>()
                .map(Member::Views)
                .ok_or_else(|| "a view was not passed with the call".to_owned());
        }
        Ok(Member::Json(value.clone()))
    }

    /// The member under `key`; absent is JSON `null`.
    pub fn take(&self, key: &str) -> Result<Member, String> {
        match self.members.get(key) {
            Some(value) => self.member(value),
            None => Ok(Member::Json(serde_json::Value::Null)),
        }
    }

    pub fn has(&self, key: &str) -> bool {
        self.members.contains_key(key)
    }
}

/// Builds a view of one kind from its arguments.
pub type Constructor = fn(&Arguments, &BuildContext<'_>) -> Result<Arc<dyn ScriptView>, String>;

/// The kinds of view a script can build, by name. Plugins add theirs
/// with [`ViewKinds::register`].
#[derive(Clone)]
pub struct ViewKinds(Arc<Mutex<HashMap<&'static str, Constructor>>>);

impl Default for ViewKinds {
    fn default() -> Self {
        let kinds = Self(Arc::default());
        kinds.register("text", TextView::build);
        kinds.register("column", StackView::column);
        kinds.register("row", StackView::row);
        kinds.register("pad", PadView::build);
        kinds.register("button", ButtonView::build);
        kinds.register("editor", ScriptEditor::build);
        kinds
    }
}

impl ViewKinds {
    pub fn register(&self, name: &'static str, constructor: Constructor) {
        self.0.lock().expect("view kinds").insert(name, constructor);
    }

    /// One synchronous view function of a script, on the worker:
    /// `build` a view, `get` a member, or make a copy `with` a
    /// member replaced.
    pub fn call(
        &self,
        cx: &BuildContext<'_>,
        name: &str,
        argument: serde_json::Value,
        passed: Vec<crate::run::Attachment>,
    ) -> crate::run::UiResult {
        let arguments = Arguments::new(argument, &passed)?;
        let subject = || {
            arguments
                .views
                .first()
                .cloned()
                .ok_or_else(|| format!("{name} takes a view"))
        };
        let key = || arguments.take("key")?.text("key");
        match name {
            "build" => {
                let kind = arguments.take("kind")?.text("kind")?;
                let constructor = self
                    .0
                    .lock()
                    .expect("view kinds")
                    .get(&*kind)
                    .copied()
                    .ok_or_else(|| format!("no view is called {kind:?}"))?;
                constructor(&arguments, cx).map(view_value)
            }
            "kind" => Ok(hisnapshot::Value::json(subject()?.kind())),
            "get" => Ok(subject()?
                .get(&key()?)
                .map(member_value)
                .unwrap_or(hisnapshot::Value::Json(serde_json::Value::Null))),
            "with" => {
                let key = key()?;
                subject()?
                    .with(&key, arguments.take("value")?, cx)
                    .map(view_value)
            }
            other => Err(format!("no such view function: {other}")),
        }
    }
}

// ---------------------------------------------------------------------
// Events for callbacks.

/// The events the views noted while a command was performed: a
/// handler's id and the event's data. The place that shows the view
/// drains them after the command and sends them to the run.
#[derive(Clone, Default)]
pub struct CallbackEvents(Vec<(u32, serde_json::Value)>);

impl CallbackEvents {
    pub fn push(store: &mut Store, handler: u32, payload: serde_json::Value) {
        store.update::<CallbackEvents>(|events| events.0.push((handler, payload)));
    }

    pub fn drain(store: &mut Store) -> Vec<(u32, serde_json::Value)> {
        match store.get::<CallbackEvents>() {
            Some(events) if !events.0.is_empty() => {
                let events = events.0.clone();
                store.put(CallbackEvents::default());
                events
            }
            _ => Vec::new(),
        }
    }
}

// ---------------------------------------------------------------------
// Places.

/// The view a run shows, and the revision of that view: a new one
/// for every change of the view on the UI thread and every view a
/// script committed.
#[derive(Clone)]
pub struct Place {
    /// The run that shows the view.
    pub serial: u64,
    pub view: Arc<dyn ScriptView>,
    pub revision: u64,
}

fn next_revision() -> u64 {
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
    NEXT.fetch_add(1, std::sync::atomic::Ordering::Relaxed)
}

/// The shown views, by script name.
#[derive(Clone, Default)]
pub struct ScriptPlaces(rpds::HashTrieMapSync<String, Place>);

impl ScriptPlaces {
    pub fn of(store: &Store, name: &str) -> Option<Place> {
        store.get::<ScriptPlaces>()?.0.get(name).cloned()
    }

    pub fn revision(store: &Store, name: &str) -> Option<u64> {
        Some(store.get::<ScriptPlaces>()?.0.get(name)?.revision)
    }

    fn put(store: &mut Store, name: &str, place: Place) {
        store.update::<ScriptPlaces>(|places| {
            places.0.insert_mut(name.to_owned(), place);
        });
    }

    /// A new run of `name` starts: it shows nothing yet.
    pub fn clear(store: &mut Store, name: &str) {
        if Self::of(store, name).is_some() {
            store.update::<ScriptPlaces>(|places| {
                places.0.remove_mut(name);
            });
        }
    }

    /// Show `view` as the view of run `serial`. Returns the revision.
    pub fn show(store: &mut Store, name: &str, serial: u64, view: Arc<dyn ScriptView>) -> u64 {
        let revision = next_revision();
        Self::put(
            store,
            name,
            Place {
                serial,
                view,
                revision,
            },
        );
        revision
    }

    /// Accept a callback's result computed from the view at
    /// `revision`: `Ok` when that view is still the one shown, and
    /// then `view`, if any, replaces it. `Err` carries the place as
    /// it is now; `None` when the run shows nothing.
    pub fn commit(
        store: &mut Store,
        name: &str,
        serial: u64,
        revision: u64,
        view: Option<Arc<dyn ScriptView>>,
    ) -> Result<(), Option<Place>> {
        let place = Self::of(store, name).filter(|place| place.serial == serial);
        match place {
            Some(place) if place.revision == revision => {
                if let Some(view) = view {
                    Self::show(store, name, serial, view);
                }
                Ok(())
            }
            other => Err(other),
        }
    }

    /// Perform a command of the shown view. Returns the place after
    /// it and the events the views noted for callbacks.
    pub fn perform(
        store: &mut Store,
        ui: &UiCtx,
        name: &str,
        command: DynCommand,
        fx: &mut Effects<'_, DynCommand>,
    ) -> Option<(Place, Vec<(u32, serde_json::Value)>)> {
        let place = Self::of(store, name)?;
        let mut view = place.view.clone_view();
        view.view_mut().perform_dyn(store, ui, command, fx);
        let place = Place {
            view: Arc::from(view),
            revision: next_revision(),
            ..place
        };
        Self::put(store, name, place.clone());
        Some((place, CallbackEvents::drain(store)))
    }
}

// ---------------------------------------------------------------------
// The stock views.

/// The layout of a child view, with its commands wrapped.
pub(crate) fn child_layout<'a, Command: 'a>(
    child: &'a dyn ScriptView,
    arena: &'a Arena,
    store: &'a Store,
    ui: &'a UiCtx,
    wrap: impl Fn(DynCommand) -> Command + Clone + 'a,
) -> impl Layout<'a, Command> + LayoutValue + 'a {
    child.view().display_dyn(arena, store, ui).map_layout(wrap)
}

fn spacing(member: Member, key: &str) -> Result<Pt, String> {
    use hikit::ui::space;
    match member {
        Member::Json(serde_json::Value::Null) => Ok(space::M),
        Member::Json(serde_json::Value::String(name)) => match name.as_str() {
            "none" => Ok(Pt::ZERO),
            "xs" => Ok(space::XS),
            "s" => Ok(space::S),
            "m" => Ok(space::M),
            "l" => Ok(space::L),
            "xl" => Ok(space::XL),
            _ => Err(format!("`{key}` is one of none, xs, s, m, l, xl")),
        },
        _ => Err(format!("`{key}` is one of none, xs, s, m, l, xl")),
    }
}

fn spacing_name(value: Pt) -> &'static str {
    use hikit::ui::space;
    match value {
        v if v == Pt::ZERO => "none",
        v if v == space::XS => "xs",
        v if v == space::S => "s",
        v if v == space::L => "l",
        v if v == space::XL => "xl",
        _ => "m",
    }
}

macro_rules! script_view {
    ($view:ty, $kind:literal) => {
        fn kind(&self) -> &'static str {
            $kind
        }

        fn clone_view(&self) -> Box<dyn ScriptView> {
            Box::new(self.clone())
        }

        fn view(&self) -> &dyn DynView {
            self
        }

        fn view_mut(&mut self) -> &mut dyn DynView {
            self
        }
    };
}

/// A line of text in one of the client's text styles.
#[derive(Clone)]
pub struct TextView {
    text: Arc<str>,
    style: TextStyleName,
}

#[derive(Clone, Copy, PartialEq)]
enum TextStyleName {
    Reading,
    Label,
    Caption,
    Caps,
    Heading,
    Title,
    Code,
}

impl TextStyleName {
    const ALL: [(&'static str, TextStyleName); 7] = [
        ("reading", TextStyleName::Reading),
        ("label", TextStyleName::Label),
        ("caption", TextStyleName::Caption),
        ("caps", TextStyleName::Caps),
        ("heading", TextStyleName::Heading),
        ("title", TextStyleName::Title),
        ("code", TextStyleName::Code),
    ];

    fn of(member: Member) -> Result<Self, String> {
        match member {
            Member::Json(serde_json::Value::Null) => Ok(TextStyleName::Reading),
            Member::Json(serde_json::Value::String(name)) => Self::ALL
                .iter()
                .find(|(known, _)| *known == name)
                .map(|(_, style)| *style)
                .ok_or_else(|| format!("no text style is called {name:?}")),
            _ => Err("`style` is a string".to_owned()),
        }
    }

    fn name(self) -> &'static str {
        Self::ALL
            .iter()
            .find(|(_, style)| *style == self)
            .map_or("reading", |(name, _)| name)
    }

    fn style(self, store: &Store, ui: &UiCtx) -> hikit::ui::TextStyle {
        match self {
            TextStyleName::Reading => hikit::ui::reading(store, ui),
            TextStyleName::Label => hikit::ui::label(store, ui),
            TextStyleName::Caption => hikit::ui::caption(store, ui),
            TextStyleName::Caps => hikit::ui::caps(store, ui),
            TextStyleName::Heading => hikit::ui::heading(store, ui),
            TextStyleName::Title => hikit::ui::title(store, ui),
            TextStyleName::Code => hikit::ui::margin(store, ui),
        }
    }
}

impl TextView {
    fn build(arguments: &Arguments, _cx: &BuildContext<'_>) -> Result<Arc<dyn ScriptView>, String> {
        Ok(Arc::new(TextView {
            text: arguments.take("text")?.text("text")?,
            style: TextStyleName::of(arguments.take("style")?)?,
        }))
    }
}

impl View for TextView {
    type Command = std::convert::Infallible;

    fn perform(
        &mut self,
        _store: &mut Store,
        _ui: &UiCtx,
        command: Self::Command,
        _fx: &mut Effects<'_, Self::Command>,
    ) {
        match command {}
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl Layout<'a, Self::Command> + LayoutValue + 'a {
        hikit::ui::text(&self.style.style(store, ui), &*self.text)
    }
}

impl ScriptView for TextView {
    script_view!(TextView, "text");

    fn get(&self, key: &str) -> Option<Member> {
        match key {
            "text" => Some(Member::Json((&*self.text).into())),
            "style" => Some(Member::Json(self.style.name().into())),
            _ => None,
        }
    }

    fn with(
        &self,
        key: &str,
        value: Member,
        _cx: &BuildContext<'_>,
    ) -> Result<Arc<dyn ScriptView>, String> {
        let mut next = self.clone();
        match key {
            "text" => next.text = value.text(key)?,
            "style" => next.style = TextStyleName::of(value)?,
            _ => return Err(format!("a text has no `{key}`")),
        }
        Ok(Arc::new(next))
    }
}

/// A command of the child at an index.
#[derive(Clone)]
pub struct ChildCommand(usize, DynCommand);

impl std::fmt::Display for ChildCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(out, "child {}: {}", self.0, self.1)
    }
}

/// Children in a column or a row.
#[derive(Clone)]
pub struct StackView {
    horizontal: bool,
    children: rpds::VectorSync<Arc<dyn ScriptView>>,
    gap: Pt,
    /// The child the user last acted on: the keyboard goes to it.
    focused: Option<usize>,
}

impl StackView {
    fn build(horizontal: bool, arguments: &Arguments) -> Result<Arc<dyn ScriptView>, String> {
        Ok(Arc::new(StackView {
            horizontal,
            children: arguments.take("children")?.views("children")?,
            gap: spacing(arguments.take("gap")?, "gap")?,
            focused: None,
        }))
    }

    fn column(
        arguments: &Arguments,
        _cx: &BuildContext<'_>,
    ) -> Result<Arc<dyn ScriptView>, String> {
        Self::build(false, arguments)
    }

    fn row(arguments: &Arguments, _cx: &BuildContext<'_>) -> Result<Arc<dyn ScriptView>, String> {
        Self::build(true, arguments)
    }
}

impl View for StackView {
    type Command = ChildCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, Self::Command> {
        let focused = self
            .focused
            .and_then(|index| Some((index, self.children.get(index)?)));
        match focused {
            Some((index, child)) => child
                .view()
                .focus_data_dyn(store, ui)
                .map(move |command| ChildCommand(index, command)),
            None => Default::default(),
        }
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        ChildCommand(index, command): Self::Command,
        fx: &mut Effects<'_, Self::Command>,
    ) {
        let Some(child) = self.children.get(index) else {
            return;
        };
        if !child.passive(&command) {
            self.focused = Some(index);
        }
        let mut child = child.clone_view();
        fx.scope(
            move |command| ChildCommand(index, command),
            |fx| child.view_mut().perform_dyn(store, ui, command, fx),
        );
        self.children.set_mut(index, Arc::from(child));
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl Layout<'a, Self::Command> + LayoutValue + 'a {
        let children = self.children.iter().enumerate().map(move |(index, child)| {
            child_layout(&**child, arena, store, ui, move |command| {
                ChildCommand(index, command)
            })
        });
        let horizontal = self.horizontal;
        let gap = self.gap;
        // One erased layout for both axes.
        match horizontal {
            true => imba::layout::LayoutBox::new(
                arena,
                children.fold(Row::new(arena).gap(gap), |row, child| row.child(child)),
            ),
            false => imba::layout::LayoutBox::new(
                arena,
                children.fold(Column::new(arena).gap(gap), |column, child| {
                    column.child(child)
                }),
            ),
        }
    }
}

impl ScriptView for StackView {
    fn kind(&self) -> &'static str {
        match self.horizontal {
            true => "row",
            false => "column",
        }
    }

    fn clone_view(&self) -> Box<dyn ScriptView> {
        Box::new(self.clone())
    }

    fn view(&self) -> &dyn DynView {
        self
    }

    fn view_mut(&mut self) -> &mut dyn DynView {
        self
    }

    fn passive(&self, command: &DynCommand) -> bool {
        command
            .downcast_ref::<ChildCommand>()
            .and_then(|ChildCommand(index, command)| {
                Some(self.children.get(*index)?.passive(command))
            })
            .unwrap_or(false)
    }

    fn get(&self, key: &str) -> Option<Member> {
        match key {
            "children" => Some(Member::Views(self.children.clone())),
            "gap" => Some(Member::Json(spacing_name(self.gap).into())),
            _ => None,
        }
    }

    fn with(
        &self,
        key: &str,
        value: Member,
        _cx: &BuildContext<'_>,
    ) -> Result<Arc<dyn ScriptView>, String> {
        let mut next = self.clone();
        match key {
            "children" => {
                next.children = value.views(key)?;
                next.focused = None;
            }
            "gap" => next.gap = spacing(value, key)?,
            _ => return Err(format!("a {} has no `{key}`", self.kind())),
        }
        Ok(Arc::new(next))
    }
}

/// A child with space around it.
#[derive(Clone)]
pub struct PadView {
    child: Arc<dyn ScriptView>,
    space: Pt,
}

impl PadView {
    fn build(arguments: &Arguments, _cx: &BuildContext<'_>) -> Result<Arc<dyn ScriptView>, String> {
        Ok(Arc::new(PadView {
            child: arguments.take("child")?.view("child")?,
            space: spacing(arguments.take("space")?, "space")?,
        }))
    }
}

impl View for PadView {
    type Command = DynCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, Self::Command> {
        self.child.view().focus_data_dyn(store, ui)
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut Effects<'_, Self::Command>,
    ) {
        let mut child = self.child.clone_view();
        child.view_mut().perform_dyn(store, ui, command, fx);
        self.child = Arc::from(child);
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl Layout<'a, Self::Command> + LayoutValue + 'a {
        child_layout(&*self.child, arena, store, ui, |command| command).pad(self.space)
    }
}

impl ScriptView for PadView {
    script_view!(PadView, "pad");

    fn passive(&self, command: &DynCommand) -> bool {
        self.child.passive(command)
    }

    fn get(&self, key: &str) -> Option<Member> {
        match key {
            "child" => Some(Member::View(Arc::clone(&self.child))),
            "space" => Some(Member::Json(spacing_name(self.space).into())),
            _ => None,
        }
    }

    fn with(
        &self,
        key: &str,
        value: Member,
        _cx: &BuildContext<'_>,
    ) -> Result<Arc<dyn ScriptView>, String> {
        let mut next = self.clone();
        match key {
            "child" => next.child = value.view(key)?,
            "space" => next.space = spacing(value, key)?,
            _ => return Err(format!("a pad has no `{key}`")),
        }
        Ok(Arc::new(next))
    }
}

/// A button. A press is an event for the `onClick` callback.
#[derive(Clone)]
pub struct ButtonView {
    label: Arc<str>,
    primary: bool,
    on_click: Option<u32>,
}

#[derive(Clone)]
pub struct Pressed;

impl std::fmt::Display for Pressed {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        out.write_str("script button pressed")
    }
}

impl ButtonView {
    fn build(arguments: &Arguments, _cx: &BuildContext<'_>) -> Result<Arc<dyn ScriptView>, String> {
        Ok(Arc::new(ButtonView {
            label: arguments.take("label")?.text("label")?,
            primary: matches!(
                arguments.take("primary")?,
                Member::Json(serde_json::Value::Bool(true))
            ),
            on_click: arguments.take("onClick")?.handler("onClick")?,
        }))
    }
}

impl View for ButtonView {
    type Command = Pressed;

    fn perform(
        &mut self,
        store: &mut Store,
        _ui: &UiCtx,
        Pressed: Self::Command,
        _fx: &mut Effects<'_, Self::Command>,
    ) {
        if let Some(handler) = self.on_click {
            CallbackEvents::push(store, handler, serde_json::json!({ "label": &*self.label }));
        }
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl Layout<'a, Self::Command> + LayoutValue + 'a {
        let role = match self.primary {
            true => hikit::ui::ButtonRole::Primary,
            false => hikit::ui::ButtonRole::Ghost,
        };
        hikit::ui::button(arena, store, ui, role, &*self.label, || Pressed)
    }
}

impl ScriptView for ButtonView {
    script_view!(ButtonView, "button");

    fn get(&self, key: &str) -> Option<Member> {
        match key {
            "label" => Some(Member::Json((&*self.label).into())),
            "primary" => Some(Member::Json(self.primary.into())),
            _ => None,
        }
    }

    fn with(
        &self,
        key: &str,
        value: Member,
        _cx: &BuildContext<'_>,
    ) -> Result<Arc<dyn ScriptView>, String> {
        let mut next = self.clone();
        match key {
            "label" => next.label = value.text(key)?,
            "primary" => {
                next.primary = matches!(value, Member::Json(serde_json::Value::Bool(true)))
            }
            "onClick" => next.on_click = value.handler(key)?,
            _ => return Err(format!("a button has no `{key}`")),
        }
        Ok(Arc::new(next))
    }
}

/// A text editor over a document of its own. The view holds the
/// document: what the user types is in the view a callback is called
/// with.
#[derive(Clone)]
pub struct ScriptEditor {
    view: EditorView,
}

#[derive(Clone)]
pub enum ScriptEditorCommand {
    Editor(EditorCommand),
    /// Wrap the text at a new width.
    Resize(Pt),
}

impl std::fmt::Display for ScriptEditorCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScriptEditorCommand::Editor(command) => command.fmt(out),
            ScriptEditorCommand::Resize(_) => out.write_str("script editor resize"),
        }
    }
}

impl ScriptEditor {
    /// The width an editor is laid at before its first paint tells
    /// the width it has.
    const FIRST_WIDTH: Pt = Pt(200.0);

    fn of_text(text: &str, width: Pt, cx: &BuildContext<'_>) -> Self {
        let text = text.replace("\r\n", "\n").replace('\r', "\n");
        let document = Document::new(
            text::text::Text::from_string_exact(text),
            editor::markup::Markup::new(),
        );
        let mut view = EditorView::complete(document, width, cx.store, cx.ui, cx.theme);
        view.blur();
        Self { view }
    }

    fn build(arguments: &Arguments, cx: &BuildContext<'_>) -> Result<Arc<dyn ScriptView>, String> {
        let text = match arguments.has("text") {
            true => arguments.take("text")?.text("text")?,
            false => "".into(),
        };
        Ok(Arc::new(Self::of_text(&text, Self::FIRST_WIDTH, cx)))
    }

    pub fn text(&self) -> String {
        let text = self.view.document.text();
        text.view().substring(0..text.byte_count() as u32)
    }
}

impl View for ScriptEditor {
    type Command = ScriptEditorCommand;

    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, Self::Command> {
        self.view
            .focus_data(store, ui)
            .map(ScriptEditorCommand::Editor)
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut Effects<'_, Self::Command>,
    ) {
        match command {
            ScriptEditorCommand::Editor(command) => {
                if !BeforeCommand::passive_editor(&command) {
                    self.view.focus_text();
                }
                fx.scope(ScriptEditorCommand::Editor, |fx| {
                    View::perform(&mut self.view, store, ui, command, fx)
                });
            }
            ScriptEditorCommand::Resize(width) => {
                let theme = Themes::of(store);
                fx.scope(ScriptEditorCommand::Editor, |fx| {
                    self.view
                        .document
                        .resize(self.view.editor, width, 0, store, ui, &theme, fx)
                });
            }
        }
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl Layout<'a, Self::Command> + LayoutValue + 'a {
        ScriptEditorLayout {
            this: self,
            store,
            ui,
        }
    }
}

/// The editor at the offered width and its own height; its paint asks for a resize while the editor is laid at another width.
struct ScriptEditorLayout<'a> {
    this: &'a ScriptEditor,
    store: &'a imba::store::Store,
    ui: &'a imba::ui::UiCtx,
}

impl<'a> imba::layout::LayoutValue for ScriptEditorLayout<'a> {}

impl<'a> ScriptEditorLayout<'a> {
    fn lay(
        &self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <ScriptEditor as imba::View>::Command> + 'a {
        let ScriptEditorLayout { this, store, ui } = *self;
        let width = constraints.max.width;
        let resize = ((this.view.layout_width() - width).abs() > Pt(0.5)).then_some(width);
        this.view
            .display(arena, store, ui)
            .layout(
                arena,
                Constraints {
                    min: Size::new(width, Pt::ZERO),
                    max: Size::new(width, Pt::MAX),
                },
            )
            .map(ScriptEditorCommand::Editor)
            .wrap(move |inner| ResizeOnPaint { inner, resize })
    }
}

impl<'a> imba::layout::Layout<'a, <ScriptEditor as imba::View>::Command>
    for ScriptEditorLayout<'a>
{
    type Thunk = imba::ThunkBox<'a, <ScriptEditor as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <ScriptEditor as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

/// Answers a paint with `ScriptEditorCommand::Resize` while the
/// editor is laid at another width than it is given.
struct ResizeOnPaint<Inner> {
    inner: Inner,
    resize: Option<Pt>,
}

impl<'a, Inner: Widget<'a, ScriptEditorCommand>> Widget<'a, ScriptEditorCommand>
    for ResizeOnPaint<Inner>
{
    fn size(&self) -> Size {
        self.inner.size()
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, ScriptEditorCommand>> {
        self.inner.overlays()
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: gfx::Rect,
    ) -> EventResult<ScriptEditorCommand> {
        let result = self.inner.handle_event(arena, event, viewport);
        match (event, self.resize) {
            (Event::Paint { .. }, Some(width)) => {
                result.merge(EventResult::command(ScriptEditorCommand::Resize(width)))
            }
            _ => result,
        }
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, ScriptEditorCommand>
    where
        'a: 'w,
    {
        self.inner.layout_data(target)
    }
}

impl ScriptView for ScriptEditor {
    script_view!(ScriptEditor, "editor");

    fn passive(&self, command: &DynCommand) -> bool {
        match command.downcast_ref::<ScriptEditorCommand>() {
            Some(ScriptEditorCommand::Editor(command)) => BeforeCommand::passive_editor(command),
            Some(ScriptEditorCommand::Resize(_)) => true,
            None => false,
        }
    }

    fn get(&self, key: &str) -> Option<Member> {
        match key {
            "text" => Some(Member::Json(self.text().into())),
            "focused" => Some(Member::Json(
                (self.view.focus() != editor::editor_view::EditorFocus::None).into(),
            )),
            _ => None,
        }
    }

    fn with(
        &self,
        key: &str,
        value: Member,
        cx: &BuildContext<'_>,
    ) -> Result<Arc<dyn ScriptView>, String> {
        match key {
            "text" => Ok(Arc::new(Self::of_text(
                &value.text(key)?,
                self.view.layout_width(),
                cx,
            ))),
            _ => Err(format!("an editor has no `{key}`")),
        }
    }
}
