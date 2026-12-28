// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! A script in a document (docs/scripting-api.md, "How a script is
//! written"): in markdown, a fenced block whose info string carries
//! `himark:<name>` as its second word; a `.himark.js` document is one
//! script, whole, named by its path. The enricher gives a script two
//! inlays — a header above it with the script's name and a run
//! button, and the run record under it.

use std::ops::Range;
use std::sync::Arc;

use editor::enrich::{EnrichCx, EnrichFuture, EnrichInput, Enricher, EnricherId, Enrichment};
use editor::env::Themes;
use editor::location::ResourceLocation;
use editor::markup::{Inlay, InlayCommand, InlayEditing, InlayMode, Markup};
use editor::theme::InkChrome;
use gfx::{Pt, Rect, Size};
use himark::commands::AppRequests;
use hisitter::TsTree;
use imba::arena::Arena;
use imba::command::Requests;
use imba::event::{Event, EventResult};
use imba::layout::{Column, CrossAlign, Fill, Layout, LayoutExt as _, LayoutValue, Row};
use imba::store::Store;
use imba::theme::Key;
use imba::thunk_ext::ThunkExt as _;
use imba::ui::UiCtx;
use imba::{PresentableCommand, View, Widget};
use text::text::Text;
use text::text_view::TextView;

use crate::plugin::{Script, ScriptRecord, ScriptRuns, StartScript, StopScript};

/// The scheme of the info string's second word that names a script.
const SCHEME: &str = "himark:";

impl ScriptChrome {
    pub const KEY: Key<ScriptChrome> = Key::new("script");
}

/// The metrics of a script fence's header and run record, in
/// points. The colors and the type come from the shared
/// `ink` and `type_ramp` parts.
#[derive(Clone, serde::Deserialize)]
#[serde(default)]
pub struct ScriptChrome {
    /// The space left and right of the header row and of the record.
    pub pad_x: Pt,
    /// The space above and below the header row and the record.
    pub pad_y: Pt,
    /// The space between the name and the button in the header.
    pub header_gap: Pt,
    /// The space between two lines of the record.
    pub gap: Pt,
    /// The thickness of the rule under the fence.
    pub rule: Pt,
    /// How many of the last log lines the record shows.
    pub log_lines: usize,
    /// How many of the first lines of the result, and of the error,
    /// the record shows.
    pub result_lines: usize,
    /// How many characters of one line the record shows.
    pub line_chars: usize,
}

impl Default for ScriptChrome {
    fn default() -> Self {
        Self {
            pad_x: Pt(8.0),
            pad_y: Pt(4.0),
            header_gap: Pt(12.0),
            gap: Pt(2.0),
            rule: Pt(1.0),
            log_lines: 12,
            result_lines: 24,
            line_chars: 240,
        }
    }
}

/// A script in a document: the whole block (the range both inlays
/// stand on), the name, and the range of the source. A fenced block
/// in markdown, or the whole of a `.himark.js` document.
struct ScriptFence {
    block: Range<u32>,
    name: Arc<str>,
    content: Range<u32>,
}

/// The script's name in a fence's info string: the second word
/// without its `himark:` scheme. The first word stays the language.
fn script_name(info: &str) -> Option<&str> {
    info.split_whitespace()
        .nth(1)
        .and_then(|word| word.strip_prefix(SCHEME))
        .filter(|name| !name.is_empty())
}

fn children<'tree>(
    node: tree_sitter::Node<'tree>,
) -> impl Iterator<Item = tree_sitter::Node<'tree>> {
    (0..node.child_count()).filter_map(move |index| node.child(index as u32))
}

/// A closed fence with a script name. An open fence (a chat answer
/// still streaming its block) is not a script yet: its source is
/// incomplete.
fn script_fence(
    view: &mut TextView,
    node: tree_sitter::Node<'_>,
    byte_count: u32,
) -> Option<ScriptFence> {
    let clamped = |byte: usize| (byte as u32).min(byte_count);
    let info = children(node).find(|child| child.kind() == "info_string")?;
    let info = view.substring(clamped(info.start_byte())..clamped(info.end_byte()));
    let name = script_name(&info)?;
    let close = children(node)
        .filter(|child| child.kind() == "fenced_code_block_delimiter")
        .nth(1)?;
    let content = children(node)
        .find(|child| child.kind() == "code_fence_content")
        .map_or(
            clamped(close.start_byte())..clamped(close.start_byte()),
            |content| clamped(content.start_byte())..clamped(content.end_byte()),
        );
    Some(ScriptFence {
        block: clamped(node.start_byte())..clamped(close.end_byte()),
        name: name.into(),
        content,
    })
}

/// The script a `.himark.js` document is: all of its text, under the
/// name `script.run` starts it with. An empty document is no script.
fn document_script(input: &EnrichInput) -> Option<ScriptFence> {
    let name = crate::plugin::document_script_name(input.base.as_ref()?)?;
    let byte_count = input.text.byte_count().min(u32::MAX as usize) as u32;
    (byte_count > 0).then(|| ScriptFence {
        block: 0..byte_count,
        name: name.into(),
        content: 0..byte_count,
    })
}

/// The scripts the changed ranges touch, in document order: the
/// document itself when it is a script, else its script fences.
fn script_fences(input: &EnrichInput) -> Vec<ScriptFence> {
    let is_script = |base| crate::plugin::document_script_name(base).is_some();
    if input.base.as_ref().is_some_and(is_script) {
        // Any change is a change of the one script.
        return match input.changed.is_empty() {
            true => Vec::new(),
            false => document_script(input).into_iter().collect(),
        };
    }
    let Some(tree) = input.syntax.tree.as_deref().and_then(TsTree::of) else {
        return Vec::new();
    };
    let byte_count = input.text.byte_count().min(u32::MAX as usize) as u32;
    let touched = |node: &tree_sitter::Node<'_>| {
        input.changed.iter().any(|range| {
            node.start_byte() as u32 <= range.end && range.start <= node.end_byte() as u32
        })
    };
    let mut view = input.text.view();
    let mut fences = Vec::new();
    let mut stack = vec![tree.root_node()];
    while let Some(node) = stack.pop() {
        match node.kind() {
            "fenced_code_block" => fences.extend(script_fence(&mut view, node, byte_count)),
            _ => stack.extend(children(node).filter(touched)),
        }
    }
    fences.sort_by_key(|fence| fence.block.start);
    fences
}

pub struct ScriptFenceEnricher;

impl Enricher for ScriptFenceEnricher {
    fn id(&self) -> EnricherId {
        EnricherId("script-fence")
    }

    fn derive<'a>(&'a self, input: &'a EnrichInput, _cx: &'a EnrichCx<'a>) -> EnrichFuture<'a> {
        editor::enrich::ready(derive(input))
    }
}

fn derive(input: &EnrichInput) -> Enrichment {
    let fences = script_fences(input);
    // A changed range that held inlays is replaced even when no
    // script is left in it: a fence that lost its name loses them.
    let emptied = input
        .changed
        .iter()
        .filter(|range| !input.previous.all_inlays_in((*range).clone()).is_empty())
        .cloned();
    let mut changed: Vec<Range<u32>> = emptied
        .chain(fences.iter().map(|fence| fence.block.clone()))
        .collect();
    changed.sort_by_key(|range| (range.start, range.end));
    changed.dedup();
    let mut replacement = Markup::builder();
    for fence in fences {
        replacement.push_inlay(
            fence.block.clone(),
            Inlay::new(
                InlayMode::Above,
                ScriptHeader {
                    name: fence.name.clone(),
                    text: input.text.clone(),
                    content: fence.content,
                    base: input.base.clone(),
                },
            ),
        );
        replacement.push_inlay(
            fence.block,
            Inlay::editing(
                InlayMode::Under,
                ScriptRecordView {
                    name: fence.name,
                    displayed: None,
                    shown: None,
                },
            ),
        );
    }
    Enrichment {
        replacement,
        changed,
    }
}

// ---------------------------------------------------------------------
// The header: the script's name and the run button.

/// The header above a script fence. It holds the text the enricher
/// read and the range of the source in it, so a run launches the
/// script as it stood at the last enrichment.
#[derive(Clone)]
pub struct ScriptHeader {
    name: Arc<str>,
    text: Text,
    content: Range<u32>,
    /// The location of the document that holds the fence; `None` for
    /// a document without one.
    base: Option<ResourceLocation>,
}

#[derive(Clone, Debug)]
pub enum HeaderCommand {
    Run,
    Stop,
}

impl std::fmt::Display for HeaderCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HeaderCommand::Run => out.write_str("script run"),
            HeaderCommand::Stop => out.write_str("script stop"),
        }
    }
}

impl ScriptHeader {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The script this fence holds. A document without a location is
    /// a chat cell: `enrich_sync` hands its enrichers no base, and
    /// the launch resolves such a script's paths in the session of
    /// the window it is run in.
    pub fn script(&self) -> Script {
        Script {
            name: self.name.to_string(),
            source: self.text.view().substring(self.content.clone()),
            base: self.base.clone(),
        }
    }

    fn running(&self, store: &Store) -> bool {
        ScriptRuns::of(store, &self.name).is_some_and(|record| record.running)
    }

    /// What the button does now, read from `ScriptRuns`.
    fn action(&self, store: &Store) -> HeaderCommand {
        match self.running(store) {
            true => HeaderCommand::Stop,
            false => HeaderCommand::Run,
        }
    }
}

impl View for ScriptHeader {
    type Command = HeaderCommand;

    fn perform(
        &mut self,
        store: &mut Store,
        _ui: &UiCtx,
        command: Self::Command,
        _fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        // A launch goes through `AppRequests`: the shell performs it
        // again with the bindings of the window the press came from,
        // and the run keeps that window. A stop needs no window.
        match command {
            HeaderCommand::Run => AppRequests::push(store, Arc::new(StartScript(self.script()))),
            HeaderCommand::Stop => {
                Requests::push(store, Arc::new(StopScript(self.name.to_string())))
            }
        }
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl Layout<'a, Self::Command> + LayoutValue + 'a {
        let chrome = Themes::of(store).part(ScriptChrome::KEY);
        let action = self.action(store);
        let label = match action {
            HeaderCommand::Run => "RUN",
            HeaderCommand::Stop => "STOP",
        };
        // The row hugs its content: an inlay is laid at the editor's
        // whole width from the start of its line, so a row filling
        // that width runs past the right edge on an indented line.
        Row::new(arena)
            .align_items(CrossAlign::Center)
            .gap(chrome.header_gap)
            .child(hikit::ui::text(
                &hikit::ui::row_strong(store, ui),
                &*self.name,
            ))
            .child(hikit::ui::button(
                arena,
                store,
                ui,
                hikit::ui::ButtonRole::Ghost,
                label,
                move || action.clone(),
            ))
            .pad_xy(chrome.pad_x, chrome.pad_y)
    }

    /// With the header focused, the palette offers the button's
    /// action under the script's name.
    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        _ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, Self::Command> {
        let action = self.action(store);
        let (id, name) = match action {
            HeaderCommand::Run => ("script.run", format!("Run {}", self.name)),
            HeaderCommand::Stop => ("script.stop", format!("Stop {}", self.name)),
        };
        imba::focus::FocusData::of_commands(vec![PresentableCommand::new(id, name, action)])
    }
}

// ---------------------------------------------------------------------
// The run record under the fence.

/// What tells two states of a record apart without reading its log:
/// a run only appends log lines until it ends.
#[derive(Clone, PartialEq)]
struct RecordVersion {
    serial: u64,
    running: bool,
    logged: usize,
    answered: bool,
    error: Option<Arc<str>>,
}

impl RecordVersion {
    fn of(record: &ScriptRecord) -> Self {
        Self {
            serial: record.serial,
            running: record.running,
            logged: record.logged,
            answered: record.result.is_some(),
            error: record.error.clone(),
        }
    }
}

#[derive(Clone, Copy, PartialEq, Debug)]
enum LineKind {
    Running,
    Done,
    Failed,
    Error,
    Note,
    Log,
    Result,
}

#[derive(Clone)]
struct Line {
    kind: LineKind,
    text: Arc<str>,
}

impl Line {
    fn new(kind: LineKind, text: impl Into<Arc<str>>) -> Self {
        Self {
            kind,
            text: text.into(),
        }
    }
}

/// The record as the view shows it: the lines, cut to the theme's
/// caps when the record was read, and the version of that record.
#[derive(Clone)]
struct DisplayedRecord {
    version: RecordVersion,
    lines: Arc<[Line]>,
}

/// One line of the record, cut at `limit` characters.
fn clipped(line: &str, limit: usize) -> String {
    match line.char_indices().nth(limit) {
        Some((at, _)) => format!("{}…", &line[..at]),
        None => line.to_owned(),
    }
}

/// The first `limit` lines of a text, and a note when it has more.
fn head(text: &str, kind: LineKind, what: &str, chrome: &ScriptChrome) -> Vec<Line> {
    let cut = text.lines().nth(chrome.result_lines).map(|_| {
        Line::new(
            LineKind::Note,
            format!("{what} cut at {} lines", chrome.result_lines),
        )
    });
    text.lines()
        .take(chrome.result_lines)
        .map(|line| Line::new(kind, clipped(line, chrome.line_chars)))
        .chain(cut)
        .collect()
}

/// The last `log_lines` lines of the log, under a note with the true
/// count when some are left out. Reads the log from its end, so the
/// cost does not grow with the log.
fn tail(log: &rpds::VectorSync<Arc<str>>, logged: usize, chrome: &ScriptChrome) -> Vec<Line> {
    let first = log.len().saturating_sub(chrome.log_lines);
    let mut lines: Vec<Line> = (first..log.len())
        .rev()
        .filter_map(|index| log.get(index))
        .flat_map(|entry| entry.lines().rev())
        .take(chrome.log_lines)
        .map(|line| Line::new(LineKind::Log, clipped(line, chrome.line_chars)))
        .collect();
    lines.reverse();
    let note = (logged > lines.len()).then(|| {
        Line::new(
            LineKind::Note,
            format!(
                "{} log entries, the last {} lines shown",
                logged,
                lines.len()
            ),
        )
    });
    note.into_iter().chain(lines).collect()
}

impl DisplayedRecord {
    fn of(record: &ScriptRecord, chrome: &ScriptChrome) -> Self {
        let status = match (record.running, &record.error) {
            (true, _) => Line::new(LineKind::Running, "RUNNING"),
            (false, Some(_)) => Line::new(LineKind::Failed, "FAILED"),
            (false, None) => Line::new(LineKind::Done, "DONE"),
        };
        let error = record
            .error
            .iter()
            .flat_map(|error| head(error, LineKind::Error, "error", chrome));
        let result = record
            .result
            .iter()
            .flat_map(|result| head(result, LineKind::Result, "result", chrome));
        Self {
            version: RecordVersion::of(record),
            lines: std::iter::once(status)
                .chain(error)
                .chain(tail(&record.log, record.logged, chrome))
                .chain(result)
                .collect(),
        }
    }
}

/// The run record under a script fence: a rule, and under it the
/// status, the log and the result of the script's last run.
///
/// The view shows the record it last read (`displayed`), not the store's:
/// the height of an inlay is measured wherever its line is laid,
/// also on a background thread whose store holds no `ScriptRuns`, so
/// the height has to be a function of the view. While `ScriptRuns`
/// holds a different record, each paint answers `Refresh`; the
/// command reads the record, and the editor lays the line again
/// (`Document::perform_inlay`).
#[derive(Clone)]
pub struct ScriptRecordView {
    name: Arc<str>,
    displayed: Option<DisplayedRecord>,
    /// The view the run shows (`ui.show`), as last read from
    /// `ScriptPlaces`; laid out under the record.
    shown: Option<crate::ui::Place>,
}

#[derive(Clone)]
pub enum RecordCommand {
    /// Read the record from `ScriptRuns` and the view from
    /// `ScriptPlaces`.
    Refresh,
    /// A command of the shown view.
    View(imba::dyn_view::DynCommand),
}

impl std::fmt::Display for RecordCommand {
    fn fmt(&self, out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RecordCommand::Refresh => out.write_str("script record refresh"),
            RecordCommand::View(command) => write!(out, "script view: {command}"),
        }
    }
}

impl ScriptRecordView {
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The lines the view shows, top to bottom; empty without a record.
    pub fn lines(&self) -> Vec<&str> {
        self.displayed_lines().map(|line| &*line.text).collect()
    }

    fn displayed_lines(&self) -> impl Iterator<Item = &Line> {
        self.displayed
            .iter()
            .flat_map(|displayed| displayed.lines.iter())
    }

    /// Whether `ScriptRuns` holds another record than the one displayed.
    fn stale(&self, store: &Store) -> bool {
        ScriptRuns::of(store, &self.name)
            .as_ref()
            .map(RecordVersion::of)
            != self
                .displayed
                .as_ref()
                .map(|displayed| displayed.version.clone())
            || crate::ui::ScriptPlaces::revision(store, &self.name)
                != self.shown.as_ref().map(|place| place.revision)
    }
}

impl View for ScriptRecordView {
    type Command = RecordCommand;

    /// The keyboard goes to the shown view.
    fn focus_data<'w>(
        &'w self,
        store: &'w Store,
        ui: &'w UiCtx,
    ) -> imba::focus::FocusData<'w, Self::Command> {
        match &self.shown {
            Some(place) => place
                .view
                .view()
                .focus_data_dyn(store, ui)
                .map(RecordCommand::View),
            None => Default::default(),
        }
    }

    fn perform(
        &mut self,
        store: &mut Store,
        ui: &UiCtx,
        command: Self::Command,
        fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        match command {
            RecordCommand::Refresh => {
                let chrome = Themes::of(store).part(ScriptChrome::KEY);
                self.displayed = ScriptRuns::of(store, &self.name)
                    .map(|record| DisplayedRecord::of(&record, &chrome));
                self.shown = crate::ui::ScriptPlaces::of(store, &self.name);
            }
            RecordCommand::View(command) => {
                let performed = fx.scope(RecordCommand::View, |fx| {
                    crate::ui::ScriptPlaces::perform(store, ui, &self.name, command, fx)
                });
                let Some((place, events)) = performed else {
                    return;
                };
                // Each event goes to the run with the view as it is
                // shown after the command.
                for (handler, payload) in events {
                    crate::plugin::RunningScripts::send(
                        store,
                        &self.name,
                        place.serial,
                        crate::run::ScriptEvent {
                            handler,
                            payload,
                            view: crate::ui::view_value(Arc::clone(&place.view)),
                            revision: place.revision,
                        },
                    );
                }
                self.shown = Some(place);
            }
        }
    }

    fn display<'a>(
        &'a self,
        arena: &'a Arena,
        store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl Layout<'a, Self::Command> + LayoutValue + 'a {
        let theme = Themes::of(store);
        let chrome = theme.part(ScriptChrome::KEY);
        let ink = theme.part(InkChrome::KEY);
        let status = hikit::ui::caps(store, ui);
        let mono = hikit::ui::margin(store, ui);
        let note = hikit::ui::caption(store, ui);
        let styled = |line: &Line| match line.kind {
            LineKind::Running => status.clone().colored(ink.live.0),
            LineKind::Done => status.clone().colored(ink.added.0),
            LineKind::Failed => status.clone().colored(ink.removed.0),
            LineKind::Error => mono.clone().colored(ink.removed.0),
            LineKind::Note => note.clone(),
            LineKind::Log => mono.clone(),
            LineKind::Result => mono.clone().colored(ink.ink_2.0),
        };
        let rule = Fill::<RecordCommand>::new()
            .height(chrome.rule)
            .backdrop(hikit::ui::ground(ink.rule.0));
        let lines = self
            .displayed_lines()
            .fold(Column::new(arena).gap(chrome.gap), |column, line| {
                column.child(hikit::ui::text(&styled(line), &*line.text))
            });
        let record = match self.displayed {
            Some(_) => Column::new(arena)
                .child(rule)
                .child(lines.pad_xy(chrome.pad_x, chrome.pad_y)),
            None => Column::new(arena).child(rule),
        };
        let record = match &self.shown {
            Some(place) => record.child(
                crate::ui::child_layout(&*place.view, arena, store, ui, RecordCommand::View)
                    .pad_xy(chrome.pad_x, chrome.pad_y),
            ),
            None => record,
        };
        let stale = self.stale(store);
        record.wrap_widget(move |inner| RefreshOnPaint { inner, stale })
    }
}

impl InlayEditing for ScriptRecordView {
    fn take_edit(&mut self) -> Option<operation::operation::Operation> {
        None
    }

    fn set_range(&mut self, _range: Range<u32>) {}

    /// A fence that kept its name keeps the record it shows across a
    /// new enrichment.
    fn adopt_from(
        &mut self,
        previous: &Self,
        _store: &Store,
        _ui: &UiCtx,
        _theme: &editor::theme::Theme,
    ) -> bool {
        let same = self.name == previous.name;
        if same {
            self.displayed = previous.displayed.clone();
            self.shown = previous.shown.clone();
        }
        same
    }

    /// A refresh is the view following the store, and the shown
    /// view has upkeep of its own; neither takes focus.
    fn passive(&self, command: &InlayCommand) -> bool {
        match command.downcast_ref::<RecordCommand>() {
            Some(RecordCommand::Refresh) => true,
            Some(RecordCommand::View(command)) => self
                .shown
                .as_ref()
                .is_some_and(|place| place.view.passive(command)),
            None => false,
        }
    }
}

/// Answers a paint with `RecordCommand::Refresh` while the view
/// shows another record than the store holds.
struct RefreshOnPaint<Inner> {
    inner: Inner,
    stale: bool,
}

impl<'a, Inner: Widget<'a, RecordCommand>> Widget<'a, RecordCommand> for RefreshOnPaint<Inner> {
    fn size(&self) -> Size {
        self.inner.size()
    }

    fn overlays(&mut self) -> Vec<imba::overlay::Overlay<'a, RecordCommand>> {
        self.inner.overlays()
    }

    fn handle_event(
        &self,
        arena: &Arena,
        event: &Event<'_>,
        viewport: Rect,
    ) -> EventResult<RecordCommand> {
        let result = self.inner.handle_event(arena, event, viewport);
        match (event, self.stale) {
            (Event::Paint { .. }, true) => {
                result.merge(EventResult::command(RecordCommand::Refresh))
            }
            _ => result,
        }
    }

    fn layout_data<'w>(
        &'w mut self,
        target: imba::focus::SeatKey,
    ) -> imba::focus::LayoutData<'w, RecordCommand>
    where
        'a: 'w,
    {
        self.inner.layout_data(target)
    }
}
