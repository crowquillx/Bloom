# Design rules for the rewrite

The former C++ app defines what Bloom can do. It does not define how the rewrite looks: pixel parity is not
a goal, and visual improvements are wanted. Every feature must still be reachable in both layouts.

## Both layouts

- One token source: `metrics.rs` for sizes, `theme.rs` for colours. No literal sizes or colours in screens.
- Artwork carries the page. Chrome stays quiet, and accent colour marks focus, selection and progress only.
- Focus and selection look different: focus is the ring, selection is a filled or marked state.
- Text over artwork always sits on a scrim that keeps it readable on a white image.
- Loading, empty and error states exist for every list, and each error offers a way forward.
- Nothing important is shown by colour alone.
- Reduced motion removes movement but keeps the state change.

## TV layout (10-foot)

These are requirements, not preferences.

- Every action works with a D-pad, Confirm, Back and Menu. Nothing needs a pointer, hover or a right-click.
- Exactly one element has focus at all times, including after loading, dialogs closing and items being removed.
- Focus is obvious from across a room: a ring plus a small lift. It is never clipped by a scroller or the screen edge.
- Moving is predictable. Left and Right stay in a row, Up and Down change rows, and each row remembers its place.
  Up from the top row reaches the navigation bar, and Down returns to where focus was.
- Back undoes one level: dialog, then page, then Home, then the exit prompt.
- Text fields open without trapping focus: arrows leave the field, and Confirm submits it.
- Sizes scale with the window on a 1272-unit-high canvas. At 1080p body text is at least 24 px
  and nothing is under 18 px. Content stays within the 5% safe area apart from artwork that bleeds off on purpose.
- Few choices per screen. Secondary actions go in a menu that the Menu button opens.
- A hint that names a button shows the glyph of the device last used. There are none so far.

## Desktop layout

- Mouse first, and fully keyboard operable: Tab order, arrows in grids, standard shortcuts, visible focus only
  after keyboard use.
- Fixed density that follows the system scale. A larger window shows more content, not larger content.
- Sidebar navigation, right-click menus on every card, tooltips on icon-only buttons, hover for quick actions.
- Hover only reveals shortcuts. Each one is also in the context menu or on the detail page.
- Wheel and trackpad scroll natively. Shelves also have paddles.
- Dialogs, menus and popovers open beside what was clicked and close on Escape or a click outside.
- The player has a seek bar with hover previews, volume on the wheel, double-click for full screen and controls
  that hide when the pointer rests.
