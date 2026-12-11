# Postlines

A postline is a view at the right of a code line. It stands in the
room that the text of the line leaves. The first user is the
diagnostics lane: a line with a diagnostic shows the message beside
the code, as Xcode does.

A postline is the twin of an inlay (docs/editor/markup.md). It has
the same view contract and the same address. It differs in one
point: **a postline takes no part in the layout.**

## What "no part in the layout" means

- A postline adds no height and no width to a line.
- No line is shaped or measured again when a postline arrives,
  changes or leaves. `set_diff` skips postlines, so they damage no
  range.
- The layout of the document never reads a postline. Only the frame
  of the editor view reads them, for the visible lines.

So a markup of postlines alone costs nothing until its line is on
screen.

## Storage

```rust
// The payload, in Decoration (the STRUCTURE lane):
Postline(Box<Postline>)

pub struct Postline { view: Arc<dyn InlayView> }
```

`Postline::new(view)` takes any `View`, as `Inlay::new` does. A
producer adds one with `MarkupBuilder::push_postline(range,
postline)`. The postline belongs to the line that holds the START of
`range`. The interval moves with edits as every interval does, and a
deletion that takes the whole interval takes the postline.

A markup carries the flag `has_postlines`. The frame skips a markup
without one.

A postline can live in any markup: the document markup, a feature
markup, or the markup of a nested syntax. The flag of a markup
covers its nested syntaxes, and the query descends into the ones
that the line touches.

## Placement

`EditorView::place_postlines` runs once per frame, over the lines of
the frame's `EditorViewport`. The cost is one query of the structure
lane per visible line and per markup that holds a postline.

For a line with a postline:

1. The text of the line ends at the caret position of its last byte
   before the newline. On a wrapped line, that is the last row.
2. The room starts one row height after that end. It ends half a
   row height before the right edge of the visible text box. The
   constraints of the frame give that edge. The wrap width of the
   document follows the box one frame late, so it gives no edge.
3. The view is laid with the room as its maximum width and the row
   as its maximum height. It stands against the right edge, centered
   on the row.
4. A room narrower than three row heights shows no postline.
5. Several postlines of one line stand side by side from the right,
   in the merge order of their markups. Each takes what the ones
   before it left.

The postlines stand in the box of the editor view, over the text
core. Without soft wrap, the text pans under them and they stay in
sight. A line that a full-line instead-inlay covers shows none.

## Commands and state

The view of a postline answers events like any view. The editor
wraps its command as `EditorCommand::Postline { key, command }`. The
key is an `InlayKey`: the layer of the markup and the id of the
interval.

`Document::perform_postline` clones the view, performs the command
on the clone and puts it back under the same key. The markup is a
persistent value, so this is a path copy. No focus moves and no
repair runs.

The state of a view lives as long as its markup entry. A producer
that replaces its markup whole, as the diagnostics lane does on each
publish, starts the views fresh.

## The diagnostics postline

`ahp_lsp::diagnostics` derives one postline per line with a
diagnostic, beside the squiggles:

- The gravest diagnostic of the line gives the severity, the brief
  text and the interval. The first one wins a tie.
- The pill shows a disc in the severity color and the first
  non-empty line of the message. The text ends with an ellipsis where
  the room ends. `+N` counts the other diagnostics of the line.
- A press on the pill opens a card under it
  (`imba::with_overlay::WithOverlay`, on the window host). The card
  holds the full text of every diagnostic of the line, each with its
  source and code. A press outside the card closes it.
- The card is an `editor::hover::HoverView` of plain text. It is
  built at the press, not with the markup: a file can hold hundreds
  of diagnostics, and a card is a document.

## Not done

- The Escape key does not close the card. A postline takes no focus,
  so its key handler is not on the focus chain.
- A command does not reach a postline of a nested syntax. The key
  holds no path to the nested markup. An inlay there has the same
  limit.
