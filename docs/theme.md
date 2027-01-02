# Themes, sizes and shared parts

Every colour comes from `crates/bloom/src/theme.rs` and every size from
`crates/bloom/src/metrics.rs`. Screens hold no literal colours or sizes.
[`rewrite/DESIGN.md`](rewrite/DESIGN.md) has the layout rules, the [style guide](style-guide.md) how
pages are built, and [responsive layout](responsive.md) how sizes follow the window.

A view gets both through `Ui` (`crates/bloom/src/ui/mod.rs`): `u.c` are the `Colors`, `u.m` the
`Metrics`, and `u.animate` says whether movement is wanted.

## Theme catalogue

| Theme | Flavors | Accents |
| --- | --- | --- |
| Bloom (default) | **Dusk**, Midnight, Dawn (light) | **Lavender**, Orchid, Rose, Peach, Sky, Mint |
| Jellyfin | none | **Blue**, Purple, Blend |
| Rosé Pine | **Main**, Moon, Dawn (light) | Love, Gold, Rose, Pine, **Foam**, Iris |
| Catppuccin | Latte (light), Frappé, Macchiato, **Mocha** | its 14 accents, **Mauve** |

Bold marks the default. Settings › Display changes all three at once on screen. Choosing a theme
also picks its default flavor and accent; the flavor row is only there when a theme has more than
one. An ID that Bloom does not know falls back to the default, so an old or hand-edited
configuration never leaves the app without colours. Setup always starts in the Bloom theme.

To add a theme or flavor, add it to `THEMES`. A flavor is a `Palette`, and it needs a colour for
every accent the theme offers. Two unit tests guard this: text has a contrast of at least 4.5 to 1
in every flavor, and every accent has a colour in every flavor.

## Colours

`Colors` is made from the palette and the accent. Use a colour for what its name says:

- `text`, `text_2`, `text_3`, `text_disabled`: from most to least important.
- `base` and `deep` are the ground; `glass` is for bars and panels, `dialog` for dialogs and menus.
- `fill`, `fill_hover`, `fill_press`: quiet controls. `primary` is the text colour turned into a
  fill with `on_primary` on it, so the main button stands out in every theme without the accent.
- `ring` is focus: white on a dark theme, the text colour on a light one. `selected` and `indicator`
  mark what is chosen. The two never share a look.
- `accent`: progress, selection and small marks. Never body text.
- `on_art`, `art_scrim`, `art_border`, `track_on_art`: on top of pictures, where the theme's own
  text colours may not be readable.
- `error`, `success`, `warning`, `favorite`: always together with an icon or words.

`on_video` gives the player's controls white text in every theme, because a film does not follow the
theme. Mix colours with `mix`: it works in sRGB, while Rune's own colours are linear light and would
give a different result.

## Text

Use the helpers of `Ui`, which pair a size with a weight and a colour: `hero`, `display`, `header`,
`title`, `medium`, `body`, `strong`, `small`, `caption`, `eyebrow` and `prose` (longer reading
text). The family is Inter, with Inter Display for the largest sizes. Icons come from Material
Symbols: name the codepoint in `crates/bloom/src/icons.rs`, then run `scripts/build-icon-fonts.py`,
which cuts the font down to the glyphs Bloom uses.

## Navigation bar

The bar is drawn by `crates/bloom/src/ui/chrome.rs`: `top_bar` on a TV, `sidebar` on a desk. It has
Home, Movies, Series, Upcoming, Discover and Search, then Update (when there is one), Settings and
the picture of the open space. A TV adds Power. Entries the server or the libraries cannot fill are
left out.

- The space's picture opens the list of spaces, Manage spaces, adding an account, and signing out.
- Power has Quit and Restart Bloom, and restarting or shutting down the computer where the system
  allows it. On a desk the computer entries are in the space menu.
- On a TV, Movies or Series opens a menu when there are two or more libraries of that kind:
  everything together, then each library, then "Change the order…".
- On a desk the sidebar lists every library. Right-click one to open or move it.
- In a merged space the libraries keep the order of their sources and cannot be moved.

The TV bar floats over the page and gets a shade of its own over hero pages and Discover. On other
pages the content scrolls away under an edge below it.

## Shared parts

Build from `crates/bloom/src/ui/` instead of drawing a control again. The parts bring their focus
ring, role, name, disabled look and both layouts with them.

| Part | For |
| --- | --- |
| `Button` | primary, secondary, ghost and destructive buttons, with or without an icon |
| `Card` | every poster and landscape card: progress, watched and unwatched marks, badges |
| `Menu`, `Item` | actions of a card or button; a panel on a TV, a popup on a desk |
| `Dialog` | a question, a text to enter, a rating, a long text to read |
| `Form` | rows of settings, also in the filter panel and the player's settings |
| `page` | page layouts, shelves, grids, waiting and error states |
| `backdrop` in `stage.rs` | the picture behind a page |
| `keyboard` | the on-screen keyboard of the TV layout |

A menu opens on its checked entry. A dialog that destroys something starts on Cancel. Both give
focus back to what opened them.

## Motion

`Ui::animate` is false when Settings › Display › Animations is off or the saved "reduce motion" of
the navigation is on; Rune also gets the system's own reduced-motion setting. Then nothing slides,
grows or fades, but every change still happens. The backdrops of a title page stop taking turns, too. Do not make information depend on movement.
