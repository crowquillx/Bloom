# Style guide

How Bloom's pages are put together and how to add one. The layout rules are in
[`rewrite/DESIGN.md`](rewrite/DESIGN.md); colours, text styles and shared parts in
[themes](theme.md); sizes in [responsive layout](responsive.md).

## Principles

- **Artwork carries the page.** Every page sits on a picture, and the controls stay quiet.
- **One element has focus on a TV.** Always, also while loading and after something disappears.
- **Focus is the ring. Selection is a fill or a mark.** They may be on different elements.
- **Few choices on screen.** The rest is in the menu of the card or button.
- **Every state has a way on.** An empty list says why, and an error offers "Try again".

## Page kinds

| Kind | Pages | Built with |
| --- | --- | --- |
| Hero | Home, titles, episodes, the screens after playback, Discover on a TV | `Staged` |
| Plain | everything else, Discover on a desk included | `page::plain` |

Both are in `crates/bloom/src/ui/page.rs`.

On a TV a hero page does not scroll. The section with focus is always in the same place, and above
it the hero shrinks to a short description of what has focus. The eye stays where it is and the
shelves come to it. On a desk the same page scrolls as a whole.

A plain page has a title, an optional line of facts and its content, over a dimmed picture.

## Stage

The picture behind a page is drawn by `backdrop` in `crates/bloom/src/ui/stage.rs`, either as
`Stage::Hero` (clear, with a shade below the text) or as `Stage::Ambient` (blurred and dark). Never
draw a page background by hand: the shades keep text readable on a white picture, and banding is
dealt with there.

- On a TV the picture follows the focused card, but only after focus has rested for a quarter of a
  second. Moving quickly along a shelf does not load every picture on the way.
- A title with several backdrops cycles through them at the interval of Settings › Display (30
  seconds by default). It waits while something covers the page, and stands still when animations
  are off. Episode pages keep the picture of the series.

## Hero

Logo or title, a line of facts, a short description and the buttons.

- The first button plays. It says "Resume" when there is a position, and names the episode on a
  series.
- A title that has more text than fits gets it on Confirm: a TV opens it in a dialog, a desk unfolds
  it.
- Icon buttons in a title's hero show their name below the focused one on a TV, and a tooltip on a
  desk.
- Rarely used actions are under More.

Home's hero has its own page: [Home hero](hero-banner.md).

### Series and episodes

A series is one page: season tabs, the episodes of the chosen season, then the other sections. It
opens on the season to continue, and never on specials when there is something else. On a TV the
hero describes the focused episode. Confirm on an episode plays it, and its menu has the details,
which are a page of their own.

Under them, where there is something to show: chapters, extras, cast and crew, the collections a
title is part of, recommendations from the library, and titles that can be requested.

### After playback

`crates/bloom/src/screens/after.rs` shows what comes next: the next episode with a countdown, the
question whether somebody is still watching, the end of a series, or a rating and similar titles
after a movie. Confirm does nothing for the first 0.6 seconds, so a press meant for the player
starts nothing. Focus on an episode card stops the countdown, because then someone is choosing.

## Shelves and cards

- A shelf is `page::shelf`, or `page::long_track` when it can be long: that one only builds the
  cards near the screen.
- A card is always `Card`, as a poster or as a landscape picture. Landscape is for episodes to
  continue; posters are for titles.
- Progress is a bar, unwatched episodes a number, watched a check. In a merged space the card names
  its source. Silo's badges are described in [poster badges](poster-badges.md).
- A shelf remembers its card. Coming back to it continues there.
- Menu, or a right-click on a desk, opens the card's actions. Entries the server does not support
  are left out, not greyed out.
- Removing a card from Continue Watching moves focus to the one that takes its place. Where the
  server can undo it, Undo is in the card's menu for 10 seconds, and on a desk also in the message.
- On a desk, pointing at a playable card shows a play button.

Home shows Continue Watching and Next Up, then the newest titles of each library, then the server's
own rows (Settings › Home can switch some of them off). A merged space leaves out the last, because
the servers' rows have no common order.

## Grids

`page::card_grid` lays out cards by `Metrics::grid_columns` and only builds the lines near the
screen. Titles that are not read yet have a placeholder card, which takes focus like any other, so
moving never has to wait for the server. Page Up, Page Down, Home and End move focus on a TV and
scroll on a desk.

### Letter rail

A library sorted by title or in its own order gets a rail of letters when it has more than 20
titles. Right from the last column enters it at the letter of the focused title, Up and Down choose,
Confirm jumps, and Left returns to the grid.

### Library sort and filters

The toolbar above the grid has the sort, its direction, the filters, a search in this library and,
for a single library, shuffle.

- Sorts the server cannot do are left out. "New episodes" is only there for a single series library.
- Choosing a sort also chooses its natural direction: newest or best first for dates, years and
  ratings, otherwise from the start.
- The filter panel has watched state, favorites, genres, tags, studios (networks for series), years,
  rating, when a title was added, status (series) and resolution (movies). What the server does not
  support is not shown.
- When the filters leave nothing, the page offers "Show everything".
- A library keeps its sort, filters and place while a title is open over it.

### Library shelves

A single library can also show the server's shelves for it, or its collections, instead of all
titles. Bloom remembers for each library whether it was left on its shelves.

## Collections

A collection is a list of movies or series and never a library of its own. It is reached from a
library's Collections view and from the shelf on the page of a title that belongs to it. Its page
has the description, its sort (collection order, release date or title), shuffle and a grid.

## Person page

A round photo, the dates of the person's life, the biography and their titles in the library, movies
and series apart. A long biography opens like a long description. It is reached from cast shelves
and from Search.

## Upcoming

The episodes of the next 30 days as an agenda: the date at the left, that day's posters beside it. A
card opens the page of its series. Where the server can narrow the list there are three choices:
Following, Trending and All. When the first two have nothing, the page offers to show all.

## Watch history

A grid of what was watched, newest first. A card's menu goes to the title and, where the server
allows it (Silo), removes it from the history after a question. Older entries are read when the end
comes near. If the server only finds some after a longer look, a button asks for more.

## Taste seeding

A server that recommends by taste (Silo) needs a few favorites first. For a profile without any,
Home shows "Personalize Home" after its first shelf, with "Pick titles" and "Not now". After "Not
now" it does not come back; Settings › About & account has "Titles you like".

The page (`Page::Taste`) is a grid where Confirm picks a title. It needs 3 and takes up to 200.
Favorites the person already has count, and cannot be taken back there. Done closes the page at once
and the picks are sent in the background. If that fails a message says so, and Home offers it again.

## Panels and rows

Settings, the filters and the player's settings are the same `Form`: a name, a line of help where it
is needed, and the control at the right.

- Confirm switches a toggle, opens a choice on its current value, and starts changing a number on a
  TV, where Left and Right then change it.
- Help says what happens, not how it is built.
- Changes apply at once. There is no Save.
- Disable a row that has no effect right now instead of hiding it, so that the list does not jump.
  Rows for what the server cannot do are left out.

## Typography

Use the text helpers listed in [themes](theme.md#text). One hero or display text on a page, a header
for each shelf, and body text for the rest. Captions are for facts nobody needs from the couch.
Titles are cut after a number of lines; text a person wants to read in full can be opened.

## Motion

Movement shows where something went, and it is short. `Ui::animate` switches it off: the change
stays, the way there does not. Nothing moves by itself except the featured title, the pictures
behind a page and the screensaver.

## Keyboard and remote

- Left and Right stay in a row. Up and Down change rows, and each row remembers its place.
- Up from the top row reaches the bar on a TV; on a desk Left reaches the sidebar. The opposite
  direction goes back to where focus was, and `M` goes back and forth from anywhere on a page.
- Back undoes one thing: menu or dialog, panel, page. On a TV, Back on Home opens the power menu.
- A page opened from the bar replaces the last one, so Back from it leads to Home.
- A page that was left keeps its focus and place.

The keys are listed in [input bindings](input-bindings.md).

## Adding a screen

1. Add a variant to `Page` in `crates/bloom/src/app.rs` and a module in `crates/bloom/src/screens/`.
2. Build the view with `Staged` or `page::plain`, from the parts in `crates/bloom/src/ui/`, and add
   it to `view` in `app.rs`.
3. Add its rows to `Bloom::rows`. For a hero page `Staged::rows` works them out. Every element that
   takes focus needs a key that stays the same while the page changes; those with an ID in them are
   in `crates/bloom/src/keys.rs`.
4. Read its data in `crates/bloom/src/live/`, on a worker, and give it a waiting, an empty and a
   failed state with `page::waiting`. `crates/bloom/src/demo.rs` supplies the data when there is no
   server.
5. Add a scene for both layouts to `SCENES` in `crates/bloom/src/main.rs` and look at it at more
   than one size ([pictures](responsive.md#pictures-of-a-page)).
6. Write a UI test that enters the page, walks it with the arrows and leaves it with Back.
   `crates/bloom/src/tests.rs` has examples.

## Don'ts

- No sizes or colours written into a screen.
- No accent colour on large areas or on body text.
- No action that only works with a pointer.
- No control inside a card: it cannot be reached with a D-pad.
- No question to a server on the UI thread.
