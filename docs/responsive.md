# Responsive layout

Sizes are worked out in one place, `Metrics::new` in `crates/bloom/src/metrics.rs`, from the layout,
the window and the "Interface size" setting. It runs for every frame that is drawn, so a resized
window needs nothing else.

## Two layouts

| | TV (`LayoutMode::TenFoot`) | Desktop (`LayoutMode::Desktop`) |
| --- | --- | --- |
| A larger window | makes everything larger | shows more |
| Navigation | bar at the top | sidebar at the left |
| Focus | ring and a small lift | ring only |

What the layouts promise is in [`rewrite/DESIGN.md`](rewrite/DESIGN.md). Ask `Metrics::is_desktop`
where a screen has to differ. Setup asks for the layout and Settings › Display changes it.

## Scaling model

**TV.** Sizes are given in units of a canvas 1272 high and 16:9 wide:

```text
scale = min(height / 1272, width / (1272 × 16/9)) × interface size
```

A page therefore looks the same at 1080p and at 4K. The smaller of the two ratios counts, so a
narrow or tall window shrinks the page instead of cutting it off. The canvas is higher than 1080 on
purpose: it leaves room for a hero and a whole shelf, and the text units are chosen to stay readable
from a couch at that scale (body text is about 25 px at 1080p).

**Desktop.** Sizes are window points, which already follow the system's scale. Only the interface
size multiplies them. Nothing is derived from the size of the window except how much fits in it.

## Interface size

Settings › Display › Interface size goes from 50 % to 200 % in steps of 10 and applies at once. It
is for people who sit nearer or farther than usual, not a repair for a wrong system scale. It is
saved as `manualDpiScaleOverride`; a value that is no number counts as 100 %.

## Grids and wide windows

- **TV**: 7 posters in a row at 16:9 and more on a wider screen, in proportion (9 at 3440×1440).
  Card sizes stay the same, so an ultrawide window shows more titles, not larger ones.
- **Desktop**: as many columns as keep a poster near 172 points, between 2 and 14. The cards share
  the width that is left.

`Metrics::grid_columns` and `Metrics::grid_card_w` hold the result, and `page::card_grid` uses them.
Focus belongs to a title and not to a column, so it stays on its card when the columns change.

## Rules for screens

- Take a named size from `Metrics`. For a size only one screen needs, use `Metrics::px`, which
  scales and rounds. A bare number is right at one window size only.
- Take the width of the page from `Metrics::content_w`: it leaves out the sidebar.
- Limit text by lines (`max_lines`), never by a fixed height.
- Card heights follow from their width: `poster_h` and `landscape_h`.
- Try a new page at 1280×720, 1920×1080, 3440×1440 and in a small desktop window. The window opens
  at 1280×800 and cannot be made smaller than 720×480.

The unit tests in `metrics.rs` cover proportions, narrow windows, desktop density and a broken
scale.

## Pictures of a page

`bloom --snap out.png --scene home-tv --size 1920x1080 --settle` draws a scene without a display, at
any size. The scenes are in `crates/bloom/src/main.rs`.
