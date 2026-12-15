# GPUI and imba compared

Written 2026-12-14. Sources: `frontend/imba` at `522f9e67` (mainly
`layout.rs`, `constraints.rs`, `container.rs`, `list.rs`, `scroll.rs`)
and the GPUI the workspace builds against, `gpui-pre` 0.3.13 with
taffy 0.15 (`taffy.rs`, `style.rs`, `styled.rs`, `element.rs`,
`elements/*`). Himark uses GPUI only as platform and renderer: a
bridge is one GPUI `canvas` and imba does everything inside it. So
the question here is what GPUI's own element layer has that imba
lacks, not which one to run on.

## Short answer

imba's layout is a small subset of Compose: `Column`, `Row`, `ZBox`,
five modifiers and `Text`. GPUI's is CSS: flexbox and grid through
taffy, with text that wraps inside layout. imba is weaker in four
places that matter today:

1. **A child cannot be measured without being placed.** There is no
   way to ask "how wide do you want to be", so nothing can size to
   content across siblings (equal-width buttons, table columns,
   stretch to the tallest).
2. **The stock set is thin.** No stretch, no main-axis distribution,
   no min/max size, no shrink, no flex wrap, no grid.
3. **Much of placement is still hand-written.** 31 views lay
   their children by hand in a named layout struct, against 114
   `Column`/`Row`/`ZBox` constructions.
4. **Nothing around layout exists**: no accessibility tree, no
   inspector, no declarative hover or border styling.

imba is stronger where the product needs it: any node can be lazy
against the viewport, a pass is linear by construction, and layout
code cannot read state.

## The two models

| | imba | GPUI |
|---|---|---|
| Protocol | Constraints (`min`, `max`) down, size back, one pass | Build a taffy node tree, taffy solves it, elements read bounds |
| Stages | `display` → `layout(constraints)` → `realize(viewport)` | `request_layout` → `prepaint(bounds)` → `paint` |
| Leaf measurement | The leaf answers once, for the constraints it got | A measure closure taffy may call several times with `Definite`, `MinContent` or `MaxContent` |
| Unbounded axis | A large number: `f32::MAX`, infinity, or `>= 1_000_000` | `AvailableSpace::MinContent` / `MaxContent` |
| Units | `f32` physical pixels from the theme | `px`, `rems`, `relative(fraction)`, `auto` |
| Pixel rounding | None in placement; centring can land on half pixels | Bounds rounded to device pixels in `taffy.rs` |
| Rebuild | Whole bridge tree, memoised over (store revision × size) | Whole element tree each frame; `AnyView::cached` reuses a clean view's prepaint and paint |
| Styling | Paint closures (`backdrop`, `paint_below`) | Style fields: background, border, radius, shadow, opacity |
| Events | Typed command per view, mapped at each level | Closures over entities, registered at paint |

The protocols differ in one way that drives most of what follows.
An imba `Layout` is consumed by `layout()` (the slot panics with
"laid out twice"). A parent therefore gets exactly one answer per
child and must decide the child's constraints before seeing any
sibling's size. Taffy keeps the node and may measure it again under
different available space, which is what makes shrink, stretch,
wrap and content-sized tracks possible.

## Layout feature by feature

| Feature | imba | GPUI |
|---|---|---|
| Row / column with gap | `Row`, `Column`, `.gap` | `flex_row`, `flex_col`, `gap_*` |
| Grow | `.weighted(w, child)`, tight share of the leftover | `flex_grow`, `flex_1`, `flex_basis` |
| Shrink | None. Unweighted children measure in order against what is left; late ones get zero and clip | `flex_shrink` |
| Cross-axis align | `Start`, `Center`, `End`; per child and baseline on `Row` only | plus `stretch`; `self_*` on any child; `items_baseline` |
| Main-axis distribution | None. A weighted `Fill` stands in for space-between; `.align` for centre and end | `justify_start/center/end/between/around/evenly` |
| Wrap | None | `flex_wrap`, `content_*` |
| Grid | None. `plugins/himarkdown/src/table.rs` hand-rolls one in `TableEditorLayout` | `grid`, `grid_cols`, `grid_rows`, spans, min/max-content tracks |
| Fixed size | `.width`, `.height`, `.sized` (tight) | `w`, `h`, `size` |
| Min / max size | Only `Button::min_width` | `min_w`, `max_w`, `min_h`, `max_h` on anything |
| Fraction of parent | Weights only | `relative(0.5)`, `w_full`, `size_full` |
| Aspect ratio | None | `aspect_ratio`, `aspect_square` |
| Padding | `.pad`, `.pad_xy`, `.pad_insets` | `p_*` |
| Margin | None (pad the neighbour or use `gap`) | `m_*`, including `auto` |
| Border in layout | None; borders are painted over the box | `border_*` widths take space |
| Stacking | `ZBox` with 9-point alignment and `child_match_parent` | `absolute` with `inset`, `top/left/right/bottom` |
| Free placement | `Container::place(x, y, thunk)` | Custom `Element`, or `absolute` |
| Size from the offered space | Free: every `Layout` receives its constraints | `container_query(|size, ..| ...)`, contents cannot affect size |
| Baseline | `Thunk::first_baseline`, propagated through every container and `Pad` | Taffy baseline alignment in flex rows |
| Text | One line with an end ellipsis by default; `.wrap()` breaks at the offered width, `.line_height(px)` sets the line box; tracking | Wrap, `line_clamp`, start/middle/end ellipsis, `text_align` |
| Scrolling | `ScrollView`: a view with state and commands, vertical with optional pan | `overflow_scroll` on any div plus `ScrollHandle` |
| Long lists | `ListView`: rope of measured heights, O(log n) seek and splice, sticky lines, trees | `list` (measures on demand, tail follow) and `uniform_list` |
| Lazy content | Any thunk, through `realize(viewport)` | Only `list` and `uniform_list` |
| Popups | Overlay hosts, `overlay/fit.rs` flips and clamps | `anchored` (snap or switch anchor) inside `deferred` |
| Writing direction | `Start` means left | No direction setting in `Style` |

## Where imba's layout is weaker

**No measurement without commitment.** This is the root limit. The
visible symptoms:

- No `Stretch`. `Flex::lay` hands children a zero cross minimum and
  sizes the stack to the widest child after the fact, when the
  children are already laid. Dividers and backgrounds that should
  span the row height need `ZBox::child_match_parent` or a known
  height from the theme.
- No shrink and no priority. A row of a long title and a trailing
  button gives the title everything unless the author makes the
  title weighted. Getting it wrong clips the button silently.
- No content-sized tracks, so no table or form layout as a value.
- Weights under an unbounded main axis collapse to a zero share,
  so the child becomes an empty box without any warning.

Compose has a separate intrinsic query, but its default answer
re-runs the node's measure block against stand-in children, which
works because the block and the children can be called again. imba
cannot copy that: a child layout is moved into `layout(self)`. An optional query that answers "unknown"
does not help either, since one unknown child makes every ancestor
unknown.

A separate `measure(&self, constraints) -> Size` beside the
consuming `layout(self, ..)` would answer the query, but every
layout would do the same work in two methods. The agreed design
(2026-12-15, not built yet) changes the stage instead: measuring
borrows, and the thunk is what measuring answers.

`Layout::measure(&self, ..)` answers the thunk, and
`Thunk::realize` takes the layout by value. The pipeline stays
`display → measure → realize`; a parent may measure a child under
several constraints and keeps one thunk. The design is in
`docs/ui/measure.md`.

That ruled out the `laid` closure adapter: a closure has one body
and cannot be asked twice. `laid` is gone and every layout is now
a named value (see "After `laid`" below).

The text leaf already has its answer: parley's
`Layout::calculate_content_widths()` returns the min-content and
max-content widths of a shaped paragraph without breaking lines.

**The unbounded axis is a number.** `Constraints::open_width` tests
`>= 1_000_000`, `layout::bounded` tests `< f32::MAX / 2`, `Text`
tests `is_finite`, and the list clamps at `MAX_ROW_PX`. The sizing
assert in `ThunkBox::new` catches infinity but not `f32::MAX`, which
is finite. `Fill` and the list's metric clamp both carry comments
about bugs this caused. GPUI's `AvailableSpace` enum cannot be
echoed back as a size by mistake.

**The modifier set is closed and tight-only.** `SizedBox` can pin an
axis but not bound it, so "at least 80 wide" and "at most 400 wide"
have no spelling outside `Button`. Adding a layout type also needs
an `impl LayoutValue` line before modifiers apply to it.

**Text is thinner than GPUI's.** Since 2026-12-15 `Text::wrap()`
breaks at the offered width through parley (`Shaper::paragraph`,
then `Layout::break_all_lines`) and answers the height of its
lines; the commit headline uses it in place of a hand-written word
wrap. `Text::overflow_wrap` is parley's `OverflowWrap`: a word wider
than the offered width runs past the box by default (`Normal`), or
breaks inside with `Anywhere`. What GPUI still has on top:

- A line limit with an ellipsis on the last line (`line_clamp`).
  Parley 0.12 has no max-lines option, so this needs stepping its
  `BreakLines` and ellipsizing by hand, as `Shaper::ellipsized`
  does for one line.
- Start and middle ellipsis, and `text_align`.
- Wrapping by default. imba's `Text` wraps only when asked, because
  existing rows have fixed heights and rely on the ellipsis.

**No pixel rounding.** `CrossAlign::offset` and `Alignment::place`
compute `(room - child) * 0.5` and place at the result. With
physical-pixel theme metrics most sums are whole, but any odd
difference puts text and hairlines on a half pixel.

**Decoration is outside layout.** A border is a painter, so it
takes no space and the author subtracts it by hand in `Pad`.
Hover and pressed looks are view state plus a painter, where GPUI
writes `.hover(|style| ...)`.

**Hand placement is still the common road.** 31 views have a
layout struct of their own whose body places children in a
`Container` with arithmetic, against 114 `Column`/`Row`/`ZBox`
constructions. Such a struct also holds the store and calls
`child.display(..)` inside the layout stage, which is the one place
the rule "the store is in scope only in `display`" does not hold.

## After `laid`

`laid(closure)` lifted an `FnOnce(&Arena, Constraints) -> Thunk`
into a `Layout`. It was removed on 2026-12-15; there were 72 uses
outside tests. What each became:

| Before | Now |
|---|---|
| A body that ignored the constraints | `fixed(thunk)` |
| A body that passed the constraints to one child and then mapped, wrapped or hosted overlays | The child's layout with `map_layout`, `on_event`, `focus_scope`, `overlay_host`, `overlay`, `paint_above`, `backdrop` or `wrap_widget` from `LayoutExt` |
| A body that chose one of several children | `LayoutBox` per branch |
| A body that rewrote the constraints for one child | `height(..)`/`sized(..)` with `fill_width()`, `fill_height()`, `prefer_width`, `prefer_height`, `min_width`, `max_width`, `min_height`, `max_height`, `open_height`, `loose` |
| A body that stored the width it was given, then passed the constraints on | `record_constraints(closure)` |
| A frame one pixel inside a popup (menu, completion) | `pad(1.0).backdrop(frame)` with `prefer_width`/`prefer_height` |
| A sheet centred in the window with a click-away catcher and a shadow (palette, folder picker) | `hikit::sheet::Sheet::stand(content, close)` |
| Head, capped list, foot (palette) | `Column` with the list as a `shrinking` child |
| A boxed view (`Box<dyn DynView>`, `Box<dyn ModalView>`) | `DynView::display_dyn`, which answers a `LayoutBox` |
| A test stub filling its bounds | `Fill` |
| Everything else (31 views) | A struct named `<View>Layout` holding the view, the store and the `UiCtx`, with the former closure body in `lay` |

The last row is a move, not a rewrite: the body is the same
arithmetic under a name. It is what makes `measure` possible (a
struct can name its thunk type), and it marks the work left.
Of those structs:

- **Leaves** size from their own state and paint
  (`EditorViewLayout`, `TerminalViewLayout`, `PairPaneLayout`,
  `EditorIdViewLayout`, `UnifiedDiffViewLayout`,
  `MermaidViewLayout`, `CompletionRowLayout`, `TreeDemoRowLayout`,
  `DemoInlayLayout`, `ComboLayout`, imba's `ListLayout`). Their
  sizes come from rope heights and row counts, so `measure` costs
  what `size` costs today. These stay.
- **Arm a paint command from the offered width**
  (`ScriptEditorLayout`, `BeforeInlayLayout`, `TableEditorLayout`).
- **Kept for speed**: `ChatRowLayout` answers an enum of thunks so
  a chat row costs no allocation.
- **Panels** place several children by hand, and each has a part
  no stock modifier states yet:
  - a width that is a fraction of the room (`PeekerLayout`,
    `PeekViewLayout`, `SplitDiffViewLayout`);
  - a child placed at an animated offset (`DockLayout`,
    `DrawerLayout`);
  - a head built by a width-taking helper (`ChangesFaceLayout`,
    `CommitFaceLayout`, `ComposerBandLayout`, `DrawerLineLayout`);
  - a probe that answers a paint with a command while something is
    stale (`AgentsPanelLayout`, `ChangesViewLayout`,
    `ChatViewLayout`, `SearchViewLayout`). The same probe exists
    as eight separate widgets (`RefreshOnPaint`, `ResizeOnPaint`,
    `AskOnPaint`, `RewrapOnPaint`, `GrowShell`, `BootShell`,
    `SyncToolbarOnPaint`, `ArmedLoader`); one stock modifier would
    replace them.
  - not read yet: `SessionTreeViewLayout`, `CommentViewLayout`,
    `ListKeyboardLayout`, `ResultLabelLayout`.

What moves when `measure` becomes pure:

- **Writes go to `realize`.** `ListLayout` stores `laid_width` and
  `panned`, `ChatViewLayout` stores `panel_width` and `rows_height`
  (the transcript through `record_constraints`),
  `TableEditorLayout` stores `available`, `TerminalViewLayout` sets
  colours. The recorded width is information: a list that is laid
  but culled keeps adding rows at the width it last recorded, and
  knows that width may be stale.
- **Paint asks.** Seven bodies compare the view's stored width with
  the one just offered and arm a command for the next paint
  (`RewrapOnPaint`, `ResizeOnPaint`, `AskOnPaint`, `Boot`). The
  comparison is pure and stays in `measure`; the thunk carries the
  answer to the widget.
- **Width-taking helpers.** About ten functions take a width and
  return a thunk (`composer.layout(.., width, height, ..)`,
  `find.layout(.., width)`, `face_row(.., width)`,
  `preview_header(.., width)`). They skip the layout stage and
  have to become layouts before their callers can.
- **Thunk combinators.** `map`, `event`, `paint_below` and
  `overlay_host` on `ThunkExt` and their `LayoutExt` twins become
  one set: the thunk of `MapLayout` is the map thunk.

Order of work from here: the two traits and `LayoutBox`, the stock
layouts, the leaves, then the view layouts one at a time. A
hand-written body boxes the children it builds (`LayoutBox`),
measures them and places their thunks in a `container`, as it does
today.

## Where imba is weaker outside layout

- **Accessibility.** imba has none; a search for AccessKit or a11y
  across `frontend` and `apps` finds nothing. GPUI 0.3 carries
  AccessKit roles, `aria_*` properties and synthetic children on
  `Element`. Since himark paints into one canvas, a screen reader
  sees one opaque view.
- **Keyboard traversal.** Focus is a path through view state, which
  suits panes and editors. There is no tab-stop order across
  arbitrary controls; GPUI has `tab_index`, `tab_stop` and groups.
- **Tooling.** GPUI has an element inspector with source locations,
  `.debug()` outlines and a debug overlay. imba has `perf.rs` and
  trace variables.
- **Pointer vocabulary.** imba's `Event` has press, drag, up, move,
  hit test and scroll. GPUI adds typed drag-and-drop payloads,
  file drop, click-outside, pinch and pressure.
- **Rebuild granularity.** A frame is one memo per bridge; any
  store write rebuilds the bridge's whole tree. GPUI rebuilds per
  frame too but can skip a clean cached view. imba makes up for it
  with lazy realize, not with caching.
- **Wiring cost.** Every composite declares a command enum and maps
  each child's commands. It buys traceable, replayable state
  changes, and it costs more lines per component than a closure.
- **People.** GPUI has outside users, examples and component
  libraries. imba has this repository and `docs/ui`.

## Where imba is stronger

- **Lazy everything.** `realize(viewport)` lets the editor, lists and
  inlays build only what is visible, and overlays ride the same
  walk. In GPUI a 100 000-line editor must be a custom element.
- **Linear, predictable cost.** One call per node per pass. Taffy
  caches measurements, but nested flex with wrapped text can measure
  a leaf many times.
- **State cannot leak into geometry.** The store is in scope only in
  `display`; passing it to a layout is a type error.
- **Constraints are visible.** Any layout can branch on the space it
  is offered. GPUI needs `container_query`, whose contents then
  cannot affect size.
- **Lists.** Heights live in a rope as data, so total height, index
  to offset and splices are O(log n), and tree structure and sticky
  lines come with it. GPUI's `list` keeps a size hint for items it
  has not measured yet, so its scrollbar is approximate until then.
- **Baselines propagate** through `Pad` and containers without the
  author doing anything.
- **Frames can cross threads.** Views and the store are `Send + Sync`
  (`docs/render-loop.md`); GPUI's element tree is tied to the main
  thread.

## What to add, in order of payoff

1. A main-axis `arrangement` on `Row`/`Column` (the
   `min_width` / `max_width` / `min_height` / `max_height`
   modifiers are done).
2. A line limit for wrapped `Text` (done: `.wrap()`,
   `.line_height()` and `.overflow_wrap()`).
3. An overflow rule for `Row`: name which child gives way, instead
   of first-come.
4. A typed unbounded axis in `Constraints`, replacing the three
   numeric tests.
5. Round placement offsets to whole pixels in `Flex`, `Align` and
   `ZBox`.
6. `Layout::measure(&self, ..) -> Thunk` with `realize` taking the
   layout, as described above (`laid` is retired, so nothing blocks
   it); then `Stretch`, shrink and a `Table`/`Grid`
   layout on top to retire `himarkdown/table.rs`.
7. Accessibility is the largest gap and the only one that needs a
   design of its own: an AccessKit tree folded up the realized
   widgets the way `layout_data` is folded today, handed to GPUI's
   platform layer.

Adopting taffy inside imba is the alternative to 1, 3 and 6. It
would give CSS semantics at once, and it would cost the single-pass
guarantee and the consumed-once `Layout` values, since taffy needs
nodes it can measure again.
