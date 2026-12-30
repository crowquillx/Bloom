# Home hero

The hero is the large area at the top of Home that features a few titles. It is built in
`crates/bloom/src/screens/home.rs`: `featured` chooses the titles, `page` lays them out and `poll`
turns to the next one.

## What it features

Settings › Home › What to feature:

| Source | Titles |
| --- | --- |
| Recently added | the newest of each library in turn, so that a large one does not take over |
| Continue watching | that shelf |
| Up next | episodes that were not started yet |
| Library | a pick from the libraries, on request only unwatched titles |
| A mix | the first three, one from each in turn |

Duplicates and the types hidden in Settings are left out. Titles without a backdrop only appear when
none has one, because the stage is a picture. If nothing is left, Home starts with its shelves.

The picks from the libraries can be limited to some of them (`ui.hero_banner.library_ids`, empty for
all). Settings › Home has a switch for each library of the open account while the source is Library
or A mix and there is more than one. At least one stays on. With all on nothing is saved, so that a
new library takes part.

## Settings

| Setting | Default |
| --- | --- |
| Show featured titles | on |
| How many | 10 (1–25) |
| Change by itself | on |
| Change every | 10 s (3–120 s) |
| Match the page background | on |
| Use episode descriptions | off: an episode shows what its series is about |

"Match the page background" is about the TV layout: with it on, the picture behind the page follows
the focused card; with it off, the featured title stays. See [configuration](config.md) for the
keys.

With the hero off, the picture behind Home follows the focused card, or rotates through wallpapers
from the library: on a desk always, on a TV when the setting above is off.

## Layout

The logo (or the title as text), a line of facts, two lines of description and the buttons. Settings
place the logo and the text separately on the picture. If both have the same place they are stacked.
The dots move to the left when something else is at the bottom right.

On a TV the hero shrinks once focus is on a shelf and describes the focused title instead, so the
shelves have room and the page still says what is chosen.

## Focus and turning

- The buttons are Play or Resume, Details, and for movies and series the watchlist.
- On a TV, Right past the last button shows the next title and Left past the first the previous one.
  On a desk Right does the same, while Left goes to the sidebar; there are also arrows and dots to
  click.
- The hero only turns by itself while Home is on screen with nothing open over it and no
  screensaver. On a TV focus must be on the hero; on a desk the page must be near its top.
- Any key starts the wait again. Focus stays on the button it is on.
- For 0.6 s after it turned by itself Confirm does nothing, so a press meant for the last title does
  not play the new one.

With animations off the titles still change, only without a movement.
