// Copyright © 2026 JetBrains s.r.o.
// SPDX-License-Identifier: Apache-2.0

//! THE text shaper: the paragraph as a VALUE.
//!
//! `parley::Layout` is plain data — runs, lines, glyphs, styles in
//! vectors, `Clone`, `Send + Sync` by construction. Everything
//! SkParagraph answered through thread-affine C++ with unguarded
//! lazy caches, this answers as queries over an immutable value:
//! caret geometry without FFI, selection rects without a lock, a
//! layout that crosses threads like the store does.
//!
//! Skia keeps the half it is good at: glyph RASTERIZATION — the
//! layout's runs are baked to `SkTextBlob`s at shape time and ride
//! the atlas road.
//!
//! Fonts arrive through [`register_font`]: shells and the editor
//! hand in their embedded faces once; every shaping thread syncs
//! the registry lazily. On platforms with a system backend the
//! fontique collection enumerates installed fonts as well.

use std::cell::RefCell;

pub use parley::BaseDirection;
pub use parley::OverflowWrap;
use std::collections::HashMap;
use std::ops::Range;

use gfx::{Pt, Px};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use parley::{Alignment, AlignmentOptions, FontContext, LayoutContext, PositionedLayoutItem};

/// RGBA — parley's default brush shape; converts to `skia::Color`.
type Brush = [u8; 4];

/// The PROOF this road exists for: the layout is a value that
/// crosses threads.
const _: () = {
    const fn assert_send_sync<T: Send + Sync>() {}
    assert_send_sync::<parley::Layout<Brush>>();
    assert_send_sync::<ParleyLine>();
};

// ─── the font registry ───

/// THE FONT WORLD: one database, shared by every thread that lays
/// text out. Fontique's two stores both have a shared mode — the
/// collection so "any changes are visible to all clones", the
/// source cache so "only one copy of font data is loaded into
/// memory in multi-threaded scenarios" (fontique's words) — so a
/// clone costs an `Arc` bump where a fresh one costs a scan of
/// every font file on the machine.
///
/// It is a VALUE the edge creates and hands to each `UiCtx`
/// (`ui.set(world.clone())`), not a global: a ctx without one
/// builds its own, which is what a bare test wants and what the
/// app must never do.
#[derive(Clone)]
pub struct FontWorld(Arc<WorldInner>);

struct WorldInner {
    /// The template every shaper clones from. Registrations land
    /// here and reach existing clones through the shared store.
    template: Mutex<FontContext>,
    /// Bumped by every registration; a shaper re-adopts the template
    /// when its own mark falls behind.
    generation: AtomicU64,
    /// The first registered family — the fallback when a chain
    /// resolves to nothing.
    fallback: Mutex<Option<String>>,
}

type TypefaceKey = (u64, u32, Vec<(u32, i32)>);

impl Default for FontWorld {
    fn default() -> Self {
        Self::new()
    }
}

impl FontWorld {
    /// Builds the database. Costs a system font scan (~90ms in
    /// release); do it once, at boot, and clone the handle.
    pub fn new() -> Self {
        let mut fonts = FontContext {
            collection: parley::fontique::Collection::new(parley::fontique::CollectionOptions {
                shared: true,
                ..Default::default()
            }),
            source_cache: parley::fontique::SourceCache::new(
                parley::fontique::SourceCacheOptions { shared: true },
            ),
        };
        seed_symbol_fallbacks(&mut fonts.collection);
        Self(Arc::new(WorldInner {
            template: Mutex::new(fonts),
            generation: AtomicU64::new(1),
            fallback: Mutex::new(None),
        }))
    }

    /// Takes a face into the world for every thread at once. The
    /// shared store carries it to clones already in hand.
    pub fn register(&self, bytes: &'static [u8]) {
        let blob = parley::fontique::Blob::new(Arc::new(bytes));
        let mut template = self.0.template.lock().expect("the font world");
        let registered = template.collection.register_fonts(blob, None);
        // A registered face also serves as a fallback for the scripts
        // the app writes in. Fontique's own fallback lists come from
        // the system; a platform with no system fonts (the web) has
        // none, and a run its family does not cover shaped to boxes
        // with a covering face sitting in the world. Appended, so a
        // system list still answers first.
        for script in [*b"Latn", *b"Zyyy", *b"Cyrl", *b"Grek"] {
            template.collection.append_fallbacks(
                parley::fontique::Script::from_bytes(script),
                registered.iter().map(|(id, _)| *id),
            );
        }
        let mut fallback = self.0.fallback.lock().expect("the world's fallback");
        if fallback.is_none() {
            if let Some((id, _)) = registered.first() {
                *fallback = template.collection.family_name(*id).map(str::to_string);
            }
        }
        self.0.generation.fetch_add(1, Ordering::Release);
    }

    fn context(&self) -> FontContext {
        let template = self.0.template.lock().expect("the font world");
        FontContext {
            collection: template.collection.clone(),
            source_cache: template.source_cache.clone(),
        }
    }

    fn fallback_family(&self) -> Option<String> {
        self.0
            .fallback
            .lock()
            .expect("the world's fallback")
            .clone()
    }

    /// How many faces the process has interned. Test support.
    #[doc(hidden)]
    pub fn bridged_for_test(&self) -> usize {
        gfx::face_count()
    }
}

/// Fontique's fallback is keyed by SCRIPT SAMPLE text, so the keycap
/// and technical symbols (⌘ ⌃ ⌥ ⇧ ⌫ ⎋ — script Common, inheriting
/// the surrounding run's script) never reach the faces that carry
/// them. Appending the symbol faces to the common scripts' fallback
/// lists lets per-cluster coverage matching find them. Seeded once,
/// when a world is born.
#[allow(unused_variables)]
fn seed_symbol_fallbacks(collection: &mut parley::fontique::Collection) {
    #[cfg(target_vendor = "apple")]
    {
        let ids: Vec<parley::fontique::FamilyId> = ["Apple Symbols", "Menlo"]
            .iter()
            .filter_map(|name| collection.family_by_name(name).map(|info| info.id()))
            .collect();
        if ids.is_empty() {
            return;
        }
        for script in [*b"Latn", *b"Zyyy", *b"Cyrl", *b"Grek"] {
            collection.append_fallbacks(
                parley::fontique::Script::from_bytes(script),
                ids.iter().copied(),
            );
        }
    }
}

/// One style run over the text, in utf8 offsets of the shaped text.
#[derive(Clone)]
pub struct SpanStyle {
    pub start: usize,
    pub color: gfx::Color,
    pub bold: bool,
    pub italic: bool,
    /// `None` inherits the line's base size.
    pub size: Option<Pt>,
    /// A family-chain OVERRIDE for this span (inline code switching
    /// to mono mid-line); `None` inherits.
    pub families: Option<Vec<String>>,
    /// Line-height multiple override (font-size relative, the old
    /// skparagraph `height` semantics); `None` inherits.
    pub line_height: Option<f32>,
    /// A weight on the CSS scale (100..900) — a variable family
    /// instances its `wght` axis to it, a static family picks the
    /// nearest cut; `None` inherits the family's regular (or BOLD
    /// when `bold`).
    pub weight: Option<f32>,
    /// A width as a CSS percentage (50..200, 100 normal) — the
    /// `wdth` axis; `None` inherits.
    pub width: Option<f32>,
}

impl SpanStyle {
    pub fn at(mut self, start: usize) -> Self {
        self.start = start;
        self
    }

    pub fn plain(color: gfx::Color) -> Self {
        Self {
            start: 0,
            color,
            bold: false,
            italic: false,
            size: None,
            families: None,
            line_height: None,
            weight: None,
            width: None,
        }
    }
}

/// An inline BOX reserved in the flow — the inlay road: the shaper
/// leaves a hole of the given size, the widget paints into it.
#[derive(Clone)]
pub struct InlineBoxSpec {
    /// utf8 offset in the shaped text where the box sits.
    pub index: usize,
    pub width: Pt,
    pub height: Pt,
    pub align: BoxAlign,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum BoxAlign {
    Top,
    Middle,
    Bottom,
}

/// An ink decoration over a byte range: underline, strikethrough,
/// or the diagnostics SQUIGGLE (which wins the lane when present).
#[derive(Clone)]
pub struct DecorationSpec {
    pub range: Range<usize>,
    pub underline: bool,
    pub strikethrough: bool,
    pub squiggle: Option<gfx::Color>,
    pub color: gfx::Color,
}

/// Everything one shape call can carry.
pub struct ShapeSpec<'a> {
    pub text: &'a str,
    pub families: &'a [&'a str],
    pub size: Pt,
    /// A multiple of the size.
    pub line_height: Option<f32>,
    pub letter_spacing: Pt,
    /// `None` = never wrap (one visual line per hard break);
    /// `Some(width)` wraps like a paragraph.
    pub max_width: Option<Pt>,
    pub spans: &'a [SpanStyle],
    pub boxes: &'a [InlineBoxSpec],
    pub decorations: &'a [DecorationSpec],
    /// The paragraph's base direction. `Auto` reads it off the first
    /// strong character of `text`; a caller shaping a TAIL of a
    /// paragraph passes the whole paragraph's, or the tail's rows
    /// would lay under the other direction and measure differently.
    pub base_direction: BaseDirection,
    /// What a word wider than `max_width` does: `Normal` leaves it
    /// whole, past the width; `Anywhere` and `BreakWord` break
    /// inside it.
    pub overflow_wrap: OverflowWrap,
}

impl<'a> ShapeSpec<'a> {
    pub fn new(text: &'a str, families: &'a [&'a str], size: Pt) -> Self {
        Self {
            text,
            families,
            size,
            line_height: None,
            letter_spacing: Pt::ZERO,
            max_width: None,
            spans: &[],
            boxes: &[],
            decorations: &[],
            base_direction: BaseDirection::Auto,
            overflow_wrap: OverflowWrap::Normal,
        }
    }
}

/// One visual line of the layout, in shaped-text utf8 offsets.
#[derive(Clone)]
pub struct ShapedRow {
    pub text_range: Range<usize>,
    pub baseline: Pt,
    pub top: Pt,
    pub bottom: Pt,
    pub advance: Pt,
    /// The row's extent less hanging whitespace — the measure the
    /// layout's `width()` is the maximum of over its rows.
    pub width: Pt,
}

/// A decoration baked to paintable geometry at shape time.
#[derive(Clone)]
enum InkKind {
    Rule,
    Squiggle,
}

#[derive(Clone)]
struct Ink {
    rect: gfx::Rect,
    color: gfx::Color,
    kind: InkKind,
}

/// One shaped line (or paragraph) as a Send value.
pub struct ParleyLine {
    layout: parley::Layout<Brush>,
    /// Built ONCE at shape time: stable blob identity is what keeps
    /// Graphite's atlas sub-run cache warm — rebuilding per paint
    /// minted new blob ids every frame and re-recorded the same
    /// quads.
    blobs: Vec<(gfx::TextBlob, gfx::Color)>,
    /// Positioned inline boxes, by spec order.
    boxes: Vec<(u64, gfx::Rect)>,
    /// Decoration geometry, precomputed — paint stays a value walk.
    ink: Vec<Ink>,
}

/// What a line is shaped FROM — everything but the width. Shaping
/// is width-independent (only line BREAKING reads the width), which
/// is the whole reason this key exists: a window resize re-breaks,
/// it does not re-shape.
#[derive(PartialEq, Eq, Hash)]
struct ShapeKey {
    text: Box<str>,
    style: u64,
}

impl ShapeKey {
    fn of(spec: &ShapeSpec<'_>) -> Self {
        use std::hash::{Hash, Hasher};
        let mut hasher = std::collections::hash_map::DefaultHasher::new();
        spec.families.hash(&mut hasher);
        spec.size.0.to_bits().hash(&mut hasher);
        spec.line_height.map(f32::to_bits).hash(&mut hasher);
        spec.letter_spacing.0.to_bits().hash(&mut hasher);
        match spec.base_direction {
            BaseDirection::Auto => 0u8,
            BaseDirection::Ltr => 1u8,
            BaseDirection::Rtl => 2u8,
        }
        .hash(&mut hasher);
        (spec.overflow_wrap as u8).hash(&mut hasher);
        for span in spec.spans {
            span.start.hash(&mut hasher);
            brush_of(span.color).hash(&mut hasher);
            span.bold.hash(&mut hasher);
            span.italic.hash(&mut hasher);
            span.size.map(|size| size.0.to_bits()).hash(&mut hasher);
            span.families.hash(&mut hasher);
            span.line_height.map(f32::to_bits).hash(&mut hasher);
            span.weight.map(f32::to_bits).hash(&mut hasher);
            span.width.map(f32::to_bits).hash(&mut hasher);
        }
        for inline_box in spec.boxes {
            inline_box.index.hash(&mut hasher);
            inline_box.width.0.to_bits().hash(&mut hasher);
            inline_box.height.0.to_bits().hash(&mut hasher);
            (inline_box.align as u8).hash(&mut hasher);
        }
        Self {
            text: spec.text.into(),
            style: hasher.finish(),
        }
    }
}

/// Past this many shaped lines the memo drops whole: a window's
/// worth of text is a few hundred, and a cleared memo costs one
/// frame of re-shaping, not a leak for the life of the process.
const SHAPED_MEMO: usize = 1024;

/// THE SHAPER of one UI context: the thread's view of the font
/// world, its layout scratch, its memo, its platform manager. It
/// lives in the `UiCtx` that owns the thread — `Shaper::of(ui)` —
/// because that is where this codebase keeps per-thread machinery,
/// and because a static would outlive the ctx it serves and hide
/// the sharing the edge is supposed to decide.
pub struct Shaper {
    world: FontWorld,
    inner: RefCell<ShaperState>,
}

struct ShaperState {
    fonts: FontContext,
    layouts: LayoutContext<Brush>,
    /// Which generation of the world this view has adopted.
    synced: u64,
    /// The first registered family — the deterministic fallback
    /// when a chain resolves to nothing.
    fallback_family: Option<String>,
    /// fvar axis defaults per blob — parsed from the bytes ONCE,
    /// not per run per shape.
    axes: HashMap<(u64, u32), Vec<(u32, f32)>>,
    /// Shaped lines BEFORE line breaking, keyed by everything but
    /// the width. A resize re-breaks a clone (under a microsecond)
    /// instead of re-shaping (ten); skparagraph kept exactly this
    /// memo, and losing it is what made a window drag crawl.
    shaped: HashMap<ShapeKey, parley::Layout<Brush>>,
    /// The same instances as backend-agnostic face ids — what a
    /// non-skia painter resolves its own face handle by.
    faces: HashMap<TypefaceKey, gfx::FaceId>,
    /// How many lines this context has shaped — the meter for "how
    /// much text does one frame lay out?", which no profile answers
    /// directly.
    shapes: u64,
}

impl Shaper {
    /// The shaper this context lays text out with. The world comes
    /// from the ctx when the edge put one there; a ctx without one
    /// (a bare test) builds its own and pays for its own scan.
    pub fn of(ui: &crate::ui::UiCtx) -> std::rc::Rc<Shaper> {
        ui.env(|| {
            let world = ui
                .get::<FontWorld>()
                .cloned()
                .unwrap_or_else(FontWorld::new);
            std::rc::Rc::new(Shaper::in_world(world))
        })
        .clone()
    }

    /// A shaper over a world handed in directly — for the edge that
    /// owns the world, and for tests.
    pub fn in_world(world: FontWorld) -> Self {
        let fonts = world.context();
        let fallback_family = world.fallback_family();
        let synced = world.0.generation.load(Ordering::Acquire);
        Self {
            world,
            inner: RefCell::new(ShaperState {
                fonts,
                layouts: LayoutContext::new(),
                synced,
                fallback_family,
                shaped: HashMap::new(),
                axes: HashMap::new(),
                faces: HashMap::new(),
                shapes: 0,
            }),
        }
    }

    pub fn world(&self) -> &FontWorld {
        &self.world
    }

    /// TEST SUPPORT: how many shaped lines the memo holds.
    #[doc(hidden)]
    pub fn memo_len_for_test(&self) -> usize {
        self.inner.borrow().shaped.len()
    }

    /// How many lines this context has shaped. The meter a bench
    /// reads to ask "how much text did that frame lay out?".
    pub fn shapes_so_far(&self) -> u64 {
        self.inner.borrow().shapes
    }
}

impl ShaperState {
    /// Catch up with [`register_font`] — additive, cheap when
    /// nothing changed, and never a second font world.
    fn sync(&mut self, world: &FontWorld) {
        let generation = world.0.generation.load(Ordering::Acquire);
        if generation == self.synced {
            return;
        }
        // Adopt the world as it now stands: an `Arc` bump apiece,
        // and this context sees every registered family.
        self.fonts = world.context();
        self.fallback_family = world.fallback_family();
        // A new face can change what a line resolves to, so every
        // shaped line the memo holds is suspect.
        self.shaped.clear();
        self.synced = generation;
    }

    fn position(
        &mut self,
        font: &parley::FontData,
        variations: &[(skrifa::Tag, f32)],
    ) -> Vec<(u32, f32)> {
        let tag_of = |tag: &skrifa::Tag| u32::from_be_bytes(tag.to_be_bytes());
        let defaults = self
            .axes
            .entry((font.data.id(), font.index))
            .or_insert_with(|| {
                use skrifa::MetadataProvider;
                skrifa::FontRef::from_index(font.data.as_ref(), font.index)
                    .map(|face| {
                        face.axes()
                            .iter()
                            .map(|axis| (tag_of(&axis.tag()), axis.default_value()))
                            .collect()
                    })
                    .unwrap_or_default()
            });
        let mut coords = defaults.clone();
        for (tag, value) in variations {
            let tag = tag_of(tag);
            match coords.iter_mut().find(|(candidate, _)| *candidate == tag) {
                Some(slot) => slot.1 = *value,
                None => coords.push((tag, *value)),
            }
        }
        coords
    }

    /// The backend-agnostic face id for the instance parley shaped —
    /// interned in gfx once per (font, coords), bytes and family
    /// name riding along for a name-resolving backend.
    fn face_id(
        &mut self,
        font: &parley::FontData,
        variations: &[(skrifa::Tag, f32)],
    ) -> gfx::FaceId {
        let position = self.position(font, variations);
        let coords: Vec<(u32, i32)> = position
            .iter()
            .map(|(tag, value)| (*tag, value.to_bits() as i32))
            .collect();
        let key = (font.data.id(), font.index, coords);
        if let Some(hit) = self.faces.get(&key) {
            return *hit;
        }
        let id = gfx::register_face(gfx::FaceEntry {
            data: std::sync::Arc::new(font.data.clone()),
            index: font.index,
            coords: position,
            family: family_name_of(font),
        });
        self.faces.insert(key, id);
        id
    }

    /// The face parley shaped, as the app's own handle — bytes plus
    /// the variation position. TEST SUPPORT's door to metadata.
    fn gfx_typeface(
        &mut self,
        font: &parley::FontData,
        variations: &[(skrifa::Tag, f32)],
    ) -> Option<gfx::Typeface> {
        let position = self.position(font, variations);
        let base = gfx::Typeface::from_data(std::sync::Arc::new(font.data.clone()), font.index)?;
        Some(match position.is_empty() {
            true => base,
            false => base.with_coords(position),
        })
    }
}

impl Shaper {
    /// Shape one styled text: uniform family + size, colored spans.
    pub fn shape(&self, text: &str, family: &str, size: Pt, spans: &[SpanStyle]) -> ParleyLine {
        self.shape_with_families(text, &[family], size, None, spans)
    }

    /// Shape against a FAMILY CHAIN with CSS semantics: the first
    /// name the collection resolves wins; generics ("monospace")
    /// resolve through fontique's generic map; an unresolvable
    /// chain falls to the first registered face — never to a silent
    /// proportional default.
    pub fn shape_with_families(
        &self,
        text: &str,
        families: &[&str],
        size: Pt,
        line_height: Option<f32>,
        spans: &[SpanStyle],
    ) -> ParleyLine {
        let mut spec = ShapeSpec::new(text, families, size);
        spec.line_height = line_height;
        spec.spans = spans;
        self.shape_spec(&spec)
    }

    /// The full road: spans, inline boxes, decorations, wrapping.
    pub fn shape_spec(&self, spec: &ShapeSpec<'_>) -> ParleyLine {
        // The distance between tab stops: `TAB_SIZE` spaces of the
        // line's own face. Measured before the state is borrowed.
        let tab_stop = spec.text.contains('\t').then(|| {
            let space = self.shape_spec(&ShapeSpec {
                text: " ",
                max_width: None,
                spans: &[],
                boxes: &[],
                decorations: &[],
                ..*spec
            });
            space.width().0 * TAB_SIZE
        });
        {
            let ctx = &mut *self.inner.borrow_mut();
            ctx.shapes += 1;
            ctx.sync(&self.world);
            // The memo answers with the SHAPED line; only the break
            // reads the width.
            let key = ShapeKey::of(spec);
            if let Some(shaped) = ctx.shaped.get(&key) {
                let mut layout = shaped.clone();
                layout.break_all_lines(spec.max_width.map(|width| width.0));
                layout.align(Alignment::Start, AlignmentOptions::default());
                let blobs = build_blobs(&self.world, ctx, &layout, spec.text);
                let boxes = collect_boxes(&layout);
                let ink = build_ink(&layout, spec.decorations);
                return ParleyLine {
                    layout,
                    blobs,
                    boxes,
                    ink,
                };
            }
            let family = resolve_family(&mut ctx.fonts.collection, spec.families)
                .or_else(|| ctx.fallback_family.clone());
            let span_families: Vec<Option<String>> = spec
                .spans
                .iter()
                .map(|span| {
                    let names: Vec<&str> =
                        span.families.as_ref()?.iter().map(String::as_str).collect();
                    resolve_family(&mut ctx.fonts.collection, &names)
                })
                .collect();
            // A line with tabs is shaped twice: the first shape says
            // where each tab stands, the second gives each tab the
            // room to its next stop.
            let mut tab_room: Vec<(Range<usize>, f32)> = Vec::new();
            let shaped: parley::Layout<Brush> = loop {
                let mut builder = ctx
                    .layouts
                    .ranged_builder(&mut ctx.fonts, spec.text, 1.0, true);
                builder.set_base_direction(spec.base_direction);
                if let Some(family) = &family {
                    builder.push_default(parley::StyleProperty::FontFamily(
                        parley::FontFamily::named(family),
                    ));
                }
                builder.push_default(parley::StyleProperty::FontSize(spec.size.0));
                if spec.letter_spacing != Pt::ZERO {
                    builder
                        .push_default(parley::StyleProperty::LetterSpacing(spec.letter_spacing.0));
                }
                if spec.overflow_wrap != OverflowWrap::Normal {
                    builder.push_default(parley::StyleProperty::OverflowWrap(spec.overflow_wrap));
                }
                if let Some(height) = spec.line_height {
                    builder.push_default(parley::StyleProperty::LineHeight(
                        parley::LineHeight::FontSizeRelative(height),
                    ));
                }
                for (index, span) in spec.spans.iter().enumerate() {
                    let end = spec
                        .spans
                        .get(index + 1)
                        .map(|next| next.start)
                        .unwrap_or(spec.text.len());
                    if span.start >= end {
                        continue;
                    }
                    let range = span.start..end;
                    builder.push(
                        parley::StyleProperty::Brush(brush_of(span.color)),
                        range.clone(),
                    );
                    if let Some(size) = span.size {
                        builder.push(parley::StyleProperty::FontSize(size.0), range.clone());
                    }
                    if let Some(family) = &span_families[index] {
                        builder.push(
                            parley::StyleProperty::FontFamily(parley::FontFamily::named(family)),
                            range.clone(),
                        );
                    }
                    if let Some(height) = span.line_height {
                        builder.push(
                            parley::StyleProperty::LineHeight(
                                parley::LineHeight::FontSizeRelative(height),
                            ),
                            range.clone(),
                        );
                    }
                    match span.weight {
                        Some(weight) => builder.push(
                            parley::StyleProperty::FontWeight(parley::FontWeight::new(weight)),
                            range.clone(),
                        ),
                        None if span.bold => builder.push(
                            parley::StyleProperty::FontWeight(parley::FontWeight::BOLD),
                            range.clone(),
                        ),
                        None => {}
                    }
                    if let Some(width) = span.width {
                        builder.push(
                            parley::StyleProperty::FontWidth(parley::FontWidth::from_percentage(
                                width,
                            )),
                            range.clone(),
                        );
                    }
                    if span.italic {
                        builder.push(
                            parley::StyleProperty::FontStyle(parley::FontStyle::Italic),
                            range,
                        );
                    }
                }
                for (number, inline_box) in spec.boxes.iter().enumerate() {
                    builder.push_inline_box(parley::InlineBox {
                        id: number as u64,
                        kind: parley::InlineBoxKind::InFlow,
                        index: inline_box.index,
                        width: inline_box.width.0,
                        height: inline_box.height.0,
                        baseline: None,
                        vertical_align: match inline_box.align {
                            BoxAlign::Top => parley::VerticalAlign {
                                alignment: parley::AlignmentBaseline::TextTop,
                                ..parley::VerticalAlign::BASELINE
                            },
                            BoxAlign::Middle => parley::VerticalAlign {
                                alignment: parley::AlignmentBaseline::Middle,
                                ..parley::VerticalAlign::BASELINE
                            },
                            BoxAlign::Bottom => parley::VerticalAlign::BASELINE,
                        },
                    });
                }
                for (range, room) in &tab_room {
                    builder.push(
                        parley::StyleProperty::LetterSpacing(spec.letter_spacing.0 + room),
                        range.clone(),
                    );
                }
                let shaped: parley::Layout<Brush> = builder.build(spec.text);
                match tab_stop {
                    Some(stop) if tab_room.is_empty() && stop > 0.0 => {
                        tab_room = tab_rooms(&shaped, spec.text, stop);
                        if tab_room.is_empty() {
                            break shaped;
                        }
                    }
                    _ => break shaped,
                }
            };
            if ctx.shaped.len() >= SHAPED_MEMO {
                ctx.shaped.clear();
            }
            let mut layout = shaped.clone();
            ctx.shaped.insert(key, shaped);
            layout.break_all_lines(spec.max_width.map(|width| width.0));
            layout.align(Alignment::Start, AlignmentOptions::default());
            let blobs = build_blobs(&self.world, ctx, &layout, spec.text);
            let boxes = collect_boxes(&layout);
            let ink = build_ink(&layout, spec.decorations);
            ParleyLine {
                layout,
                blobs,
                boxes,
                ink,
            }
        }
    }

    /// Shape a label as a PARAGRAPH: lines break at `max_width`
    /// (`None` breaks at hard newlines only) and every line box is
    /// `line_height` pixels tall; `overflow_wrap` says what a word
    /// wider than `max_width` does. The face arguments are
    /// `ellipsized`'s.
    #[allow(clippy::too_many_arguments)]
    pub fn paragraph(
        &self,
        text: &str,
        families: &[&str],
        size: Pt,
        letter_spacing: Pt,
        color: gfx::Color,
        bold: bool,
        weight: Option<f32>,
        width: Option<f32>,
        line_height: Pt,
        max_width: Option<Pt>,
        overflow_wrap: OverflowWrap,
    ) -> ParleyLine {
        let spans = [SpanStyle {
            bold,
            weight,
            width,
            ..SpanStyle::plain(color)
        }];
        let mut spec = ShapeSpec::new(text, families, size);
        spec.letter_spacing = letter_spacing;
        spec.line_height = Some(line_height / size.max(Pt(0.5)));
        spec.max_width = max_width;
        spec.overflow_wrap = overflow_wrap;
        spec.spans = &spans;
        self.shape_spec(&spec)
    }

    /// Shape a single-line label, ellipsizing with "…" when wider
    /// than `clip` — the chrome label road. `weight`/`width` name the
    /// variable axes a chrome face instances (the typographic ramp);
    /// `bold` is the static-cut fallback.
    pub fn ellipsized(
        &self,
        text: &str,
        families: &[&str],
        size: Pt,
        letter_spacing: Pt,
        color: gfx::Color,
        bold: bool,
        weight: Option<f32>,
        width: Option<f32>,
        clip: Option<Pt>,
    ) -> ParleyLine {
        let span = SpanStyle {
            bold,
            weight,
            width,
            ..SpanStyle::plain(color)
        };
        let shape = |text: &str| {
            let mut spec = ShapeSpec::new(text, families, size);
            spec.letter_spacing = letter_spacing;
            let spans = [span.clone()];
            spec.spans = &spans;
            self.shape_spec(&spec)
        };
        let whole = shape(text);
        let Some(clip) = clip else { return whole };
        if whole.width() <= clip {
            return whole;
        }
        let ellipsis = shape("…");
        let budget = (clip - ellipsis.width()).max(Pt::ZERO);
        let mut cut = whole.byte_at_point(budget, Pt::ZERO).min(text.len());
        while cut > 0 && !text.is_char_boundary(cut) {
            cut -= 1;
        }
        loop {
            let trimmed = shape(&format!("{}…", &text[..cut]));
            if trimmed.width() <= clip || cut == 0 {
                return trimmed;
            }
            cut -= 1;
            while cut > 0 && !text.is_char_boundary(cut) {
                cut -= 1;
            }
        }
    }
}

/// A shaped line answers for itself: every query below reads the
/// layout it already holds, with no context and no lock.
impl ParleyLine {
    pub fn width(&self) -> Pt {
        Pt(self.layout.width())
    }

    pub fn height(&self) -> Pt {
        Pt(self.layout.height())
    }

    /// The height up to the last row that CARRIES TEXT: a trailing
    /// newline mints an empty final row, and the full layout height
    /// counts it — a single visual row would report two rows' worth
    /// and starve every below-the-text computation (the wash gap).
    pub fn content_height(&self) -> Pt {
        let mut bottom = None;
        for line in self.layout.lines() {
            let range = line.text_range();
            if range.start < range.end || bottom.is_none() {
                bottom = Some(line.metrics().block_max_coord);
            }
        }
        Pt(bottom.unwrap_or_else(|| self.layout.height()))
    }

    pub fn first_baseline(&self) -> Option<Pt> {
        self.layout.first_baseline().map(Pt)
    }

    /// The visual rows, in shaped-text utf8 offsets.
    pub fn rows(&self) -> Vec<ShapedRow> {
        self.layout
            .lines()
            .map(|line| {
                let metrics = line.metrics();
                ShapedRow {
                    text_range: line.text_range(),
                    baseline: Pt(metrics.baseline),
                    top: Pt(metrics.block_min_coord),
                    bottom: Pt(metrics.block_max_coord),
                    advance: Pt(metrics.advance),
                    width: Pt(
                        metrics.inline_min_coord + metrics.advance + metrics.indent.max(0.0)
                            - metrics.hanging_advance,
                    ),
                }
            })
            .collect()
    }

    /// Positioned inline boxes, as (spec index, rect).
    pub fn boxes(&self) -> impl Iterator<Item = (usize, gfx::Rect)> + '_ {
        self.boxes.iter().map(|(id, rect)| (*id as usize, *rect))
    }

    /// The caret's x for a utf8 byte offset.
    pub fn caret_x(&self, byte: usize) -> Pt {
        let cursor =
            parley::Cursor::from_byte_index(&self.layout, byte, parley::Affinity::Downstream);
        Pt(cursor.geometry(&self.layout, 1.0).x0 as f32)
    }

    /// The caret's full geometry: (x, top, height) — the strong
    /// caret rect, spanning the row's LINE BOX (the old road's
    /// height-override semantics scaled tight rects to the line
    /// box, and the approved caret height is that one; "the caret
    /// is slightly short" has been filed before).
    pub fn caret_geometry(&self, byte: usize) -> (Pt, Pt, Pt) {
        let cursor =
            parley::Cursor::from_byte_index(&self.layout, byte, parley::Affinity::Downstream);
        let rect = cursor.geometry(&self.layout, 1.0);
        (
            Pt(rect.x0 as f32),
            Pt(rect.y0 as f32),
            Pt((rect.y1 - rect.y0) as f32),
        )
    }

    /// The content band at a byte: row baseline minus the anchor
    /// run's ascent to baseline plus its descent.
    fn content_vertical(&self, byte: usize) -> Option<(Pt, Pt)> {
        let rows = self.layout.len();
        for (index, line) in self.layout.lines().enumerate() {
            let range = line.text_range();
            let is_last = index + 1 == rows;
            if byte > range.end || (byte == range.end && !is_last) {
                continue;
            }
            let baseline = line.metrics().baseline;
            let mut best: Option<(Pt, Pt)> = None;
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue;
                };
                let run_range = run.run().text_range();
                let hits = run_range.start <= byte && byte <= run_range.end;
                if hits || best.is_none() {
                    let metrics = run.run().font_metrics();
                    let band = (
                        Pt(baseline - metrics.ascent),
                        Pt(baseline + metrics.descent),
                    );
                    best = Some(band);
                    if hits {
                        break;
                    }
                }
            }
            return best;
        }
        None
    }

    /// Selection rects with CONTENT-height verticals — the tight
    /// band road (inline code chips hugging their glyphs).
    pub fn content_rects(&self, range: Range<usize>) -> Vec<gfx::Rect> {
        let (top, bottom) = match self.content_vertical(range.start) {
            Some(band) => band,
            None => return self.rects(range),
        };
        self.rects(range)
            .into_iter()
            .map(|rect| gfx::Rect::from_ltrb(rect.left, top, rect.right, bottom))
            .collect()
    }

    /// The caret boundary nearest a point — editor-grade click
    /// semantics, answered by the SAME layout the glyphs were
    /// painted from. When the layout is a single row (the editor's
    /// pre-split lines), pass `clamp_first_row = true`: a trailing
    /// newline mints an empty second line, and a probe half a pixel
    /// past the row's bottom edge would answer TEXT END.
    pub fn byte_at_point(&self, x: Pt, y: Pt) -> usize {
        self.hit(x.0, y.0, true)
    }

    /// Hit against the whole (possibly wrapped) layout.
    pub fn byte_at_point_multiline(&self, x: Pt, y: Pt) -> usize {
        self.hit(x.0, y.0, false)
    }

    fn hit(&self, x: f32, y: f32, clamp_content: bool) -> usize {
        let y = match (
            clamp_content,
            self.layout.get(0).map(|line| *line.metrics()),
        ) {
            (true, Some(first)) => {
                // Into the CONTENT rows: below the last text-bearing
                // row lies only the phantom row a trailing newline
                // mints, and a hit there answers TEXT END.
                let bottom = self.content_height().0;
                y.clamp(
                    first.block_min_coord,
                    (bottom - 0.01).max(first.block_min_coord),
                )
            }
            _ => y,
        };
        parley::Cursor::from_point(&self.layout, x, y).index()
    }

    /// Selection rects for a byte range.
    pub fn rects(&self, range: Range<usize>) -> Vec<gfx::Rect> {
        let selection = parley::Selection::new(
            parley::Cursor::from_byte_index(
                &self.layout,
                range.start,
                parley::Affinity::Downstream,
            ),
            parley::Cursor::from_byte_index(&self.layout, range.end, parley::Affinity::Upstream),
        );
        selection
            .geometry(&self.layout)
            .into_iter()
            .map(|(bounds, _)| {
                gfx::Rect::new(
                    Pt(bounds.x0 as f32),
                    Pt(bounds.y0 as f32),
                    Pt(bounds.x1 as f32),
                    Pt(bounds.y1 as f32),
                )
            })
            .collect()
    }

    /// The runs as blobs for the atlas road — built once at shape
    /// time, so every paint hands Graphite the SAME blob objects
    /// and the atlas sub-run cache keys hold across frames.
    pub fn blobs(&self) -> &[(gfx::TextBlob, gfx::Color)] {
        &self.blobs
    }

    /// Paint glyphs and decorations with the layout's top-left at
    /// `origin`. The line was shaped in points: its glyphs are drawn
    /// from the origin's pixel, under a scale of the grid's density,
    /// so what is painted is what was measured.
    pub fn paint(&self, canvas: &gfx::Canvas<'_>, grid: gfx::Grid, origin: (Pt, Pt)) {
        let mut paint = gfx::Paint::default();
        paint.set_anti_alias(true);
        let scale = grid.density.0;
        canvas.save();
        canvas.translate(grid.x(origin.0), grid.y(origin.1));
        canvas.scale(scale, scale);
        for (blob, color) in &self.blobs {
            paint.set_color(*color);
            // Under the scale the canvas's unit is the point.
            canvas.draw_text_blob(blob, gfx::Point::new(Px::ZERO, Px::ZERO), &paint);
        }
        canvas.restore();
        for ink in &self.ink {
            paint.set_color(ink.color);
            let rect = grid.rect(ink.rect.with_offset(origin));
            match ink.kind {
                InkKind::Rule => {
                    canvas.draw_rect(rect, &paint);
                }
                InkKind::Squiggle => {
                    let mut path = gfx::PathBuilder::new();
                    let amplitude = rect.height();
                    let step = amplitude * 2.0;
                    let mut x = rect.left;
                    let mid = rect.center_y();
                    path.move_to((x, mid + amplitude / 2.0));
                    let mut up = true;
                    while x < rect.right {
                        let next = (x + step).min(rect.right);
                        let peak = if up {
                            mid - amplitude / 2.0
                        } else {
                            mid + amplitude / 2.0
                        };
                        path.quad_to(((x + next) / 2.0, peak), (next, mid));
                        up = !up;
                        x = next;
                    }
                    let path = path.snapshot();
                    let mut stroke = gfx::Paint::default();
                    stroke.set_anti_alias(true);
                    stroke.set_style(gfx::PaintStyle::Stroke);
                    stroke.set_stroke_width((amplitude / 2.0).max(Px(1.0)));
                    stroke.set_color(ink.color);
                    canvas.draw_path(&path, &stroke);
                }
            }
        }
    }
}

impl Shaper {
    /// TEST SUPPORT for the bold diagnosis: per run, the serving
    /// face's postscript name, the embolden flag, and the face skia
    /// bridged to.
    #[doc(hidden)]
    pub fn face_report_for_test(&self, line: &ParleyLine) -> Vec<(Option<String>, bool, String)> {
        let ctx = &mut *self.inner.borrow_mut();
        let mut out = Vec::new();
        for row in line.layout.lines() {
            for item in row.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue;
                };
                let label = ctx
                    .gfx_typeface(run.run().font(), run.run().synthesis().variation_settings())
                    .map(|typeface| {
                        format!("face={} wght={}", typeface.family_name(), typeface.weight())
                    })
                    .unwrap_or_else(|| "NONE".into());
                out.push((
                    postscript_name_of(run.run().font()),
                    run.run().synthesis().embolden(),
                    label,
                ));
            }
        }
        out
    }

    /// TEST SUPPORT for the fallback watch: the families that served
    /// this line, plus notdef counts.
    #[doc(hidden)]
    pub fn coverage_for_test(&self, line: &ParleyLine) -> (Vec<String>, usize, usize) {
        let ctx = &mut *self.inner.borrow_mut();
        let mut families = Vec::new();
        let mut notdefs = 0usize;
        let mut total = 0usize;
        for row in line.layout.lines() {
            for item in row.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue;
                };
                let family = match ctx
                    .gfx_typeface(run.run().font(), run.run().synthesis().variation_settings())
                {
                    Some(typeface) => typeface.family_name(),
                    None => format!(
                        "UNRASTERIZABLE({} bytes, index {})",
                        run.run().font().data.as_ref().len(),
                        run.run().font().index
                    ),
                };
                if !families.contains(&family) {
                    families.push(family);
                }
                for glyph in run.positioned_glyphs() {
                    total += 1;
                    if glyph.id == 0 {
                        notdefs += 1;
                    }
                }
            }
        }
        (families, notdefs, total)
    }

    /// TEST SUPPORT: advances of the bridged skia faces per run —
    /// the variable-font parity meter.
    #[doc(hidden)]
    pub fn bridge_advances_for_test(
        &self,
        line: &ParleyLine,
    ) -> Vec<(Option<String>, Vec<(u32, f32)>, f32, f32)> {
        let ctx = &mut *self.inner.borrow_mut();
        let mut out = Vec::new();
        for row in line.layout.lines() {
            for item in row.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue;
                };
                let synthesis = run.run().synthesis();
                let vars: Vec<(u32, f32)> = synthesis
                    .variation_settings()
                    .iter()
                    .map(|(tag, value)| (u32::from_be_bytes(tag.to_be_bytes()), *value))
                    .collect();
                let Some(typeface) =
                    ctx.gfx_typeface(run.run().font(), synthesis.variation_settings())
                else {
                    continue;
                };
                let name = Some(typeface.family_name());
                let font = gfx::Font::new(typeface, Pt(run.run().font_size()));
                let glyphs: Vec<parley::Glyph> = run.positioned_glyphs().collect();
                let ids: Vec<u16> = glyphs.iter().map(|glyph| glyph.id as u16).collect();
                let widths = font.glyph_widths(&ids);
                let ours: f32 = glyphs.iter().map(|glyph| glyph.advance).sum();
                let theirs: f32 = widths.iter().sum();
                out.push((name, vars, ours, theirs));
            }
        }
        out
    }

    /// TEST SUPPORT: how many faces this context has bridged, and
    /// how many the world holds for everyone.
    #[doc(hidden)]
    pub fn bridge_sizes_for_test(&self) -> (usize, usize) {
        let ctx = self.inner.borrow();
        (ctx.faces.len(), self.world.bridged_for_test())
    }
}

fn collect_boxes(layout: &parley::Layout<Brush>) -> Vec<(u64, gfx::Rect)> {
    let mut out = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::InlineBox(positioned) = item else {
                continue;
            };
            out.push((
                positioned.id,
                gfx::Rect::from_xywh(
                    Pt(positioned.x),
                    Pt(positioned.y),
                    Pt(positioned.width),
                    Pt(positioned.height),
                ),
            ));
        }
    }
    out.sort_by_key(|(id, _)| *id);
    out
}

/// Decorations → paintable geometry: horizontal extents from the
/// selection geometry of the range, vertical from the anchor run's
/// own scaled metrics (underline/strikethrough offset and size).
fn build_ink(layout: &parley::Layout<Brush>, decorations: &[DecorationSpec]) -> Vec<Ink> {
    if decorations.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for spec in decorations {
        if spec.range.start >= spec.range.end {
            continue;
        }
        let selection = parley::Selection::new(
            parley::Cursor::from_byte_index(layout, spec.range.start, parley::Affinity::Downstream),
            parley::Cursor::from_byte_index(layout, spec.range.end, parley::Affinity::Upstream),
        );
        for (bounds, line_index) in selection.geometry(layout) {
            let Some(line) = layout.get(line_index) else {
                continue;
            };
            let baseline = line.metrics().baseline;
            let left = bounds.x0 as f32;
            let right = bounds.x1 as f32;
            if right - left < 0.01 {
                continue;
            }
            // The anchor run on THIS line names the metrics.
            let mut metrics = None;
            for item in line.items() {
                let PositionedLayoutItem::GlyphRun(run) = item else {
                    continue;
                };
                let range = run.run().text_range();
                if range.start < spec.range.end && spec.range.start < range.end {
                    metrics = Some(*run.run().font_metrics());
                    break;
                }
            }
            let Some(metrics) = metrics else { continue };
            if let Some(color) = spec.squiggle {
                let thickness = metrics.underline_size.max(1.0) * 2.0;
                let y = baseline + metrics.underline_offset.abs().max(1.0);
                out.push(Ink {
                    rect: gfx::Rect::from_ltrb(
                        Pt(left),
                        Pt(y - thickness / 2.0),
                        Pt(right),
                        Pt(y + thickness / 2.0),
                    ),
                    color,
                    kind: InkKind::Squiggle,
                });
            } else if spec.underline {
                let thickness = metrics.underline_size.max(1.0);
                let y = baseline + metrics.underline_offset.abs().max(1.0);
                out.push(Ink {
                    rect: gfx::Rect::from_ltrb(Pt(left), Pt(y), Pt(right), Pt(y + thickness)),
                    color: spec.color,
                    kind: InkKind::Rule,
                });
            }
            if spec.strikethrough {
                let thickness = metrics.strikethrough_size.max(1.0);
                let y = baseline - metrics.strikethrough_offset.abs();
                out.push(Ink {
                    rect: gfx::Rect::from_ltrb(Pt(left), Pt(y), Pt(right), Pt(y + thickness)),
                    color: spec.color,
                    kind: InkKind::Rule,
                });
            }
        }
    }
    out
}

/// Runs → SkTextBlobs, once per shape. The run's SYNTHESIS travels
/// whole: faux bold/skew as font flags, and VARIATION coordinates
/// into the typeface itself, so skia rasterizes the instance
/// fontique shaped.
/// A tab stop stands every `TAB_SIZE` spaces.
const TAB_SIZE: f32 = 4.0;

/// The room each tab of `text` needs after its own glyph to end at
/// the next tab stop, by the byte range of the tab. `layout` is the
/// line shaped without that room. A stop is counted from the start of
/// the line that the tab stands in.
fn tab_rooms(layout: &parley::Layout<Brush>, text: &str, stop: f32) -> Vec<(Range<usize>, f32)> {
    let mut unbroken = layout.clone();
    unbroken.break_all_lines(None);
    let mut rooms = Vec::new();
    for line in unbroken.lines() {
        // How far the tabs before this point moved the line.
        let mut moved = 0.0;
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(run) = item else {
                continue;
            };
            // A right-to-left run reads against its offsets: its
            // tabs keep the advance of the glyph.
            if run.run().is_rtl() {
                continue;
            }
            let mut x = run.offset();
            for cluster in run.run().clusters() {
                let range = cluster.text_range();
                let advance = cluster.advance();
                if text.get(range.clone()) == Some("\t") {
                    let at = x + moved;
                    let next = ((at / stop).floor() + 1.0) * stop;
                    // Negative when the face's own advance for the
                    // tab is longer than the way to the stop.
                    let room = next - at - advance;
                    moved += room;
                    rooms.push((range, room));
                }
                x += advance;
            }
        }
    }
    rooms
}

fn build_blobs(
    world: &FontWorld,
    ctx: &mut ShaperState,
    layout: &parley::Layout<Brush>,
    text: &str,
) -> Vec<(gfx::TextBlob, gfx::Color)> {
    let has_tabs = text.contains('\t');
    let mut out = Vec::new();
    for line in layout.lines() {
        for item in line.items() {
            let PositionedLayoutItem::GlyphRun(run) = item else {
                continue;
            };
            let mut glyphs: Vec<parley::Glyph> = run.positioned_glyphs().collect();
            if has_tabs {
                // A tab is room, not ink: the face has no glyph for it
                // and would draw its missing-glyph box.
                let mut tabs = Vec::new();
                for cluster in run.run().visual_clusters() {
                    let is_tab = text.get(cluster.text_range()) == Some("\t");
                    tabs.extend(cluster.glyphs().map(|_| is_tab));
                }
                if tabs.len() == glyphs.len() {
                    let mut tabs = tabs.into_iter();
                    glyphs.retain(|_| !tabs.next().unwrap_or(false));
                }
            }
            if glyphs.is_empty() {
                continue;
            }
            let synthesis = run.run().synthesis();
            let size = run.run().font_size();
            let embolden = synthesis.embolden();
            let skew_x = synthesis
                .skew()
                .map_or(0.0, |degrees| -degrees.to_radians().tan());

            let glyph_run = gfx::GlyphRun {
                face: ctx.face_id(run.run().font(), synthesis.variation_settings()),
                size,
                embolden,
                skew_x,
                glyphs: glyphs
                    .iter()
                    .map(|glyph| (glyph.id as u16, gfx::Point::new(Px(glyph.x), Px(glyph.y))))
                    .collect(),
            };

            let [r, g, b, a] = run.style().brush;
            out.push((
                gfx::TextBlob::new(vec![glyph_run]),
                gfx::Color::from_argb(a, r, g, b),
            ));
        }
    }
    out
}

/// The face's preferred family name, read from the name table —
/// typographic family first (the unstyled name CoreText matches),
/// plain family as the fallback.
fn family_name_of(font: &parley::FontData) -> Option<String> {
    use skrifa::MetadataProvider;
    let collection = skrifa::FontRef::from_index(font.data.as_ref(), font.index).ok()?;
    for id in [
        skrifa::string::StringId::TYPOGRAPHIC_FAMILY_NAME,
        skrifa::string::StringId::FAMILY_NAME,
    ] {
        let strings = collection.localized_strings(id);
        if let Some(name) = strings.english_or_first() {
            let text: String = name.chars().collect();
            if !text.is_empty() {
                return Some(text);
            }
        }
    }
    None
}

fn postscript_name_of(font: &parley::FontData) -> Option<String> {
    use skrifa::MetadataProvider;
    let face = skrifa::FontRef::from_index(font.data.as_ref(), font.index).ok()?;
    let strings = face.localized_strings(skrifa::string::StringId::POSTSCRIPT_NAME);
    let name: String = strings.english_or_first()?.chars().collect();
    (!name.is_empty()).then_some(name)
}

fn glyph_count_of(font: &parley::FontData) -> Option<u32> {
    use skrifa::raw::TableProvider;
    let face = skrifa::FontRef::from_index(font.data.as_ref(), font.index).ok()?;
    Some(face.maxp().ok()?.num_glyphs() as u32)
}

fn resolve_family(collection: &mut parley::fontique::Collection, names: &[&str]) -> Option<String> {
    names.iter().find_map(|name| {
        if let Some(generic) = generic_of(name) {
            let id = collection.generic_families(generic).next()?;
            return collection.family_name(id).map(str::to_string);
        }
        collection
            .family_by_name(name)
            .map(|info| info.name().to_string())
    })
}

fn generic_of(name: &str) -> Option<parley::fontique::GenericFamily> {
    use parley::fontique::GenericFamily;
    Some(match name {
        "monospace" => GenericFamily::Monospace,
        "sans-serif" => GenericFamily::SansSerif,
        "serif" => GenericFamily::Serif,
        "system-ui" => GenericFamily::SystemUi,
        // Apple's HIDDEN families: CoreText never enumerates them,
        // but the CSS system generics resolve to exactly these
        // faces — skia special-cased the names, fontique needs the
        // translation.
        "SF Pro Text" | "SF Pro Display" | "SF Pro" | "-apple-system" => GenericFamily::SystemUi,
        "SF Mono" => GenericFamily::UiMonospace,
        _ => return None,
    })
}

fn brush_of(color: gfx::Color) -> Brush {
    [color.r(), color.g(), color.b(), color.a()]
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOTO: &[u8] = include_bytes!("../../editor/assets/NotoSans-Regular.ttf");

    fn world() -> FontWorld {
        let world = FontWorld::new();
        world.register(NOTO);
        world
    }

    fn plain() -> [SpanStyle; 1] {
        [SpanStyle::plain(gfx::Color::BLACK)]
    }

    /// THE THREAD LAW: a world is built once and SHARED. Every
    /// thread that shaped used to scan the system fonts and load
    /// its own copy of every face, and — the blobs being its own —
    /// miss the typeface bridge for every face it met, paying
    /// CoreText for a family walk and a variation copy apiece. A
    /// window resize wakes three layout workers at once; it froze.
    #[test]
    fn threads_share_one_world_and_one_bridge() {
        let world = world();
        // The sharing property, stated concurrency-immune: every
        // worker's line resolves to the SAME face ids the warm shape
        // answered — nobody mints a private copy. (Counting the
        // process-global registry here raced every other test.)
        let shape = |world: &FontWorld| -> Vec<gfx::FaceId> {
            let shaper = Shaper::in_world(world.clone());
            let line = shaper.shape(
                "the workers meet the same faces",
                "Noto Sans",
                Pt(14.0),
                &plain(),
            );
            assert!(!line.blobs().is_empty(), "the line reaches the blob road");
            let mut faces: Vec<gfx::FaceId> = line
                .blobs()
                .iter()
                .flat_map(|(blob, _)| blob.runs().iter().map(|run| run.face))
                .collect();
            faces.sort_by_key(|face| face.0);
            faces.dedup();
            faces
        };

        let warm = shape(&world);
        assert!(!warm.is_empty(), "the bridge answered at least one face");

        let workers: Vec<_> = (0..3)
            .map(|_| {
                let world = world.clone();
                let shape = shape;
                std::thread::spawn(move || {
                    let started = std::time::Instant::now();
                    let faces = shape(&world);
                    (faces, started.elapsed())
                })
            })
            .collect();
        for (worker, handle) in workers.into_iter().enumerate() {
            let (faces, took) = handle.join().expect("worker");
            eprintln!("[threads] worker {worker} shaped in {took:?}");
            assert_eq!(
                faces, warm,
                "worker {worker} minted its own faces — the world is not shared"
            );
        }
    }

    /// THE RESIZE LAW: shaping is width-independent, so a width
    /// change must RE-BREAK, never re-shape. (skparagraph kept this
    /// memo internally; without it a window drag re-shaped every
    /// visible line at every pixel.)
    #[test]
    fn a_width_change_re_breaks_without_re_shaping() {
        let shaper = Shaper::in_world(world());
        let text = "a line with enough words in it to wrap more than once when narrowed";
        let at = |width: Pt| {
            let mut spec = ShapeSpec::new(text, &["Noto Sans"], Pt(14.0));
            let spans = plain();
            spec.spans = &spans;
            spec.max_width = Some(width);
            shaper.shape_spec(&spec)
        };

        let wide = at(Pt(600.0));
        let memo = shaper.memo_len_for_test();
        let narrow = at(Pt(220.0));
        assert_eq!(
            shaper.memo_len_for_test(),
            memo,
            "a width change minted a new shaping — the memo keys on the width"
        );
        assert!(
            narrow.rows().len() > wide.rows().len(),
            "the narrow line really did re-break: {} rows vs {}",
            narrow.rows().len(),
            wide.rows().len()
        );
        assert!(!narrow.blobs().is_empty());

        let mut bold = ShapeSpec::new(text, &["Noto Sans"], Pt(14.0));
        let bold_spans = [SpanStyle {
            bold: true,
            ..SpanStyle::plain(gfx::Color::BLACK)
        }];
        bold.spans = &bold_spans;
        let _ = shaper.shape_spec(&bold);
        assert!(
            shaper.memo_len_for_test() > memo,
            "a style change must shape anew"
        );
    }

    /// A ctx carries its shaper, and two asks on one ctx get the
    /// same one — the memo and the bridge are per context, not per
    /// call.
    #[test]
    fn a_tab_is_room_to_the_next_stop_and_draws_nothing() {
        let world = world();
        let shaper = Shaper::in_world(world);
        let shape = |text: &str| shaper.shape(text, "Noto Sans", Pt(16.0), &plain());
        let glyphs = |line: &ParleyLine| -> usize {
            line.layout
                .lines()
                .flat_map(|line| line.items())
                .filter_map(|item| match item {
                    PositionedLayoutItem::GlyphRun(run) => Some(run.positioned_glyphs().count()),
                    _ => None,
                })
                .sum()
        };
        let stop = shape(" ").width() * TAB_SIZE;

        // A leading tab ends at the first stop, a tab after a letter
        // at the same stop, and a tab at a stop takes a whole one.
        let after_tab = |text: &str| shape(text).caret_x(text.len());
        assert!(
            (after_tab("\t") - stop).abs() < Pt(0.01),
            "{}",
            after_tab("\t")
        );
        assert!(
            (after_tab("a\t") - stop).abs() < Pt(0.01),
            "{}",
            after_tab("a\t")
        );
        assert!((after_tab("\t\t") - 2.0 * stop).abs() < Pt(0.01));
        assert!((after_tab("a\tb\t") - 2.0 * stop).abs() < Pt(0.01));

        // The tab paints no glyph: the line draws its letters only.
        let line = shape("a\tb");
        let painted: usize = line
            .blobs()
            .iter()
            .map(|(blob, _)| {
                blob.runs()
                    .iter()
                    .map(|run| run.glyphs.len())
                    .sum::<usize>()
            })
            .sum();
        assert_eq!(glyphs(&line), 3, "the shaped line keeps the tab's cluster");
        assert_eq!(painted, 2, "the tab draws a glyph");
    }

    #[test]
    fn a_context_keeps_one_shaper() {
        let ui = crate::ui::UiCtx::dont_use_too_slow();
        ui.set(world());
        let first = Shaper::of(&ui);
        let second = Shaper::of(&ui);
        assert!(std::rc::Rc::ptr_eq(&first, &second), "one shaper per ctx");
        let line = first.shape("through the context", "Noto Sans", Pt(13.0), &plain());
        assert!(!line.blobs().is_empty());
        assert_eq!(second.memo_len_for_test(), 1, "the memo is the ctx's own");
    }
}
