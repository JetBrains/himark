// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

use std::ops::Range;
use std::sync::Arc;

use editor::enrich::Enricher;
use editor::enrich::EnricherId;
use editor::enrich::Enrichers;
use editor::enrich::Enrichment;
use editor::markup::Inlay;
use editor::markup::InlayMode;
use editor::reparse::SyntaxLanguage;
use editor::reparse::SyntaxLanguages;
use editor::reparse::SyntaxTree;
use gfx::{Canvas, Pt, Rect, Size};
use imba::{arena::Arena, store::Store, svg::SvgView, thunk_ext::ThunkExt, ui::UiCtx, View};
use text::text::Text;

pub fn register(registry: &mut SyntaxLanguages) {
    registry.register(&["mermaid", "mmd"], Arc::new(MermaidLanguage));
}

pub fn register_enricher(enrichers: &mut Enrichers) {
    enrichers.register(Arc::new(MermaidEnricher));
}

const MERMAID_NAMES: [&str; 2] = ["mermaid", "mmd"];

pub struct MermaidEnricher;

impl Enricher for MermaidEnricher {
    fn id(&self) -> EnricherId {
        EnricherId("mermaid")
    }

    fn derive<'a>(
        &'a self,
        input: &'a editor::enrich::EnrichInput,
        _cx: &'a editor::enrich::EnrichCx<'a>,
    ) -> editor::enrich::EnrichFuture<'a> {
        let mut builder = editor::markup::Markup::builder();

        let mut changed: Vec<Range<u32>> = Vec::new();
        let byte_count = input.text.byte_count().min(u32::MAX as usize) as u32;
        let mut subjects: Vec<Range<u32>> = Vec::new();
        if MERMAID_NAMES.contains(&input.syntax.language.as_str()) {
            if byte_count > 0 {
                subjects.push(0..byte_count);
            }
        } else {
            for range in &input.changed {
                for (key, marker) in input.syntax.markup.syntax_in(range.clone()) {
                    let mermaid = input
                        .syntax
                        .markup
                        .syntax(key)
                        .is_some_and(|child| MERMAID_NAMES.contains(&child.language.as_str()));
                    if mermaid && marker.start < marker.end && !subjects.contains(&marker) {
                        subjects.push(marker);
                    }
                }
            }
        }
        for range in &input.changed {
            if !input.previous.all_inlays_in(range.clone()).is_empty() && !changed.contains(range) {
                changed.push(range.clone());
            }
        }
        let mut view = input.text.view();
        for subject in subjects {
            let source = view.byte_string(subject.start as usize, subject.end as usize);
            builder.push_inlay(
                subject.clone(),
                Inlay::new(InlayMode::Under, MermaidView::render(&source)),
            );
            if !changed.contains(&subject) {
                changed.push(subject);
            }
        }
        changed.sort_by_key(|range| range.start);
        editor::enrich::ready(Enrichment {
            replacement: builder,
            changed,
        })
    }
}

struct MermaidLanguage;

struct MermaidParse;

impl SyntaxTree for MermaidParse {
    fn clone_tree(&self) -> Box<dyn SyntaxTree> {
        Box::new(MermaidParse)
    }

    fn edit(
        &mut self,
        _operation: &operation::operation::Operation,
        _view: &mut text::text_view::TextView,
        _base: u32,
    ) {
    }

    fn changed_since(&self, _old: &dyn SyntaxTree) -> Option<Vec<Range<u32>>> {
        Some(Vec::new())
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

impl SyntaxLanguage for MermaidLanguage {
    fn parse(
        &self,
        _text: &Text,
        _range: Range<u32>,
        _old: Option<&dyn SyntaxTree>,
    ) -> Option<Box<dyn SyntaxTree>> {
        Some(Box::new(MermaidParse))
    }

    fn markup_for_changes(
        &self,
        _text: &Text,
        _range: Range<u32>,
        _tree: &dyn SyntaxTree,
        _changed: &[Range<u32>],
        _replacement: &mut editor::markup::MarkupBuilder,
        _invalidated: &mut Vec<Range<u32>>,
        _theme: &editor::theme::Theme,
    ) {
    }
}

/// TEST SUPPORT: no production caller outside this crate.
#[derive(Clone)]
#[doc(hidden)]
pub struct MermaidView {
    outcome: Outcome,
}

#[derive(Clone)]
enum Outcome {
    Diagram(SvgView),

    Error(Arc<str>),
}

#[cfg(test)]
static RENDER_LOG: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

const ERROR_STRIP_HEIGHT: Pt = Pt(12.0);
const DIAGRAM_PAD: Pt = Pt(4.0);

impl MermaidView {
    pub fn render(source: &str) -> Self {
        #[cfg(test)]
        RENDER_LOG
            .lock()
            .expect("render log")
            .push(source.to_owned());

        let renderer = merman::svg::HeadlessRenderer::new()
            .with_svg_pipeline(merman::svg::SvgPipeline::resvg_safe());
        let outcome = match renderer.render_svg_sync(source) {
            Ok(Some(svg)) => {
                // One SVG user unit is one point.
                let intrinsic =
                    SvgView::intrinsic_size(&svg).unwrap_or(Size::new(Pt(320.0), Pt(180.0)));
                Outcome::Diagram(SvgView::new(svg, intrinsic))
            }
            Ok(None) => Outcome::Error("mermaid: unrecognized diagram type".into()),
            Err(error) => Outcome::Error(format!("mermaid: {error}").into()),
        };
        Self { outcome }
    }

    #[cfg(test)]
    pub(crate) fn is_diagram(&self) -> bool {
        matches!(self.outcome, Outcome::Diagram(_))
    }

    pub fn svg(&self) -> Option<&str> {
        match &self.outcome {
            Outcome::Diagram(svg) => Some(svg.svg()),
            Outcome::Error(_) => None,
        }
    }

    fn scaled(&self, width: Pt) -> Size {
        match &self.outcome {
            Outcome::Diagram(svg) => {
                let drawn = svg.scaled((width - DIAGRAM_PAD * 2.0).max(Pt(30.0)));
                Size::new(
                    drawn.width + DIAGRAM_PAD * 2.0,
                    drawn.height + DIAGRAM_PAD * 2.0,
                )
            }
            Outcome::Error(_) => Size::new(width.max(Pt(30.0)), ERROR_STRIP_HEIGHT),
        }
    }

    fn paint(&self, ui: &UiCtx, canvas: &Canvas<'_>, grid: gfx::Grid, rect: Rect) {
        match &self.outcome {
            Outcome::Diagram(svg) => {
                let inner = Rect::from_xywh(
                    rect.left + DIAGRAM_PAD,
                    rect.top + DIAGRAM_PAD,
                    (rect.width() - DIAGRAM_PAD * 2.0).max(Pt(0.5)),
                    (rect.height() - DIAGRAM_PAD * 2.0).max(Pt(0.5)),
                );
                svg.paint(canvas, grid, inner);
            }
            Outcome::Error(message) => {
                let font = hikit::fonts::ui_text_font(ui, Pt(6.0));
                imba::layout::TextShaper::of(ui).draw(
                    canvas,
                    grid,
                    &font,
                    message.as_ref(),
                    gfx::Color::from_argb(0xA0, 0x80, 0x80, 0x80),
                    Pt::ZERO,
                    rect.left + DIAGRAM_PAD,
                    rect.top + ERROR_STRIP_HEIGHT * 0.5 + Pt(2.0),
                );
            }
        }
    }
}

#[derive(Clone)]
pub enum MermaidCommand {}

impl std::fmt::Display for MermaidCommand {
    fn fmt(&self, _out: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match *self {}
    }
}

impl View for MermaidView {
    type Command = MermaidCommand;
    fn perform(
        &mut self,
        _store: &mut Store,
        _ui: &UiCtx,
        command: Self::Command,
        _fx: &mut imba::effect::Effects<'_, Self::Command>,
    ) {
        match command {}
    }

    fn display<'a>(
        &'a self,
        _arena: &'a Arena,
        _store: &'a Store,
        ui: &'a UiCtx,
    ) -> impl imba::layout::Layout<'a, Self::Command> + imba::layout::LayoutValue + 'a {
        MermaidViewLayout { this: self, ui }
    }
}

/// What [`MermaidView`] displays: its layout at the offered constraints.
struct MermaidViewLayout<'a> {
    this: &'a MermaidView,
    ui: &'a imba::ui::UiCtx,
}

impl<'a> imba::layout::LayoutValue for MermaidViewLayout<'a> {}

impl<'a> MermaidViewLayout<'a> {
    fn lay(
        &self,
        _arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> impl imba::Thunk<'a, <MermaidView as imba::View>::Command> + 'a {
        let MermaidViewLayout { this, ui } = *self;
        let size = this.scaled(constraints.max.width);
        imba::leaf::leaf(size.width, size.height)
            .paint_instead(move |_, canvas, grid, rect| this.paint(ui, canvas, grid, rect))
    }
}

impl<'a> imba::layout::Layout<'a, <MermaidView as imba::View>::Command> for MermaidViewLayout<'a> {
    type Thunk = imba::ThunkBox<'a, <MermaidView as imba::View>::Command>;

    fn measure(
        &'a self,
        arena: &'a imba::arena::Arena,
        constraints: imba::constraints::Constraints,
    ) -> imba::ThunkBox<'a, <MermaidView as imba::View>::Command> {
        imba::ThunkBox::new(arena, self.lay(arena, constraints))
    }
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod render_cost_probe;

#[cfg(test)]
mod bounded_tail_probe;

#[cfg(test)]
mod svg_shape_probe;

#[cfg(test)]
mod diagram_pixels;

#[cfg(test)]
mod incremental_renders;
