# Page data and loading state

Screens draw what `Bloom` holds and never talk to a server. Everything they need from one is asked
through `crates/bloom/src/live/`, on another thread, and comes back as a job for the UI thread. [How
the app is put together](services.md) describes the services behind it.

## Where things are

| File in `crates/bloom/src/live/` | What it does |
| --- | --- |
| `mod.rs` | Starts the services; asking and answering |
| `pages.rs` | Reads what pages show |
| `writes.rs` | Sends what the viewer changes |
| `account.rs` | Setup, sign-in, spaces, devices, what each server can do |
| `engine.rs`, `server.rs` | The player, and what it asks the server |
| `subtitles.rs`, `retiming.rs` | Subtitle search and timing |
| `requests.rs` | Media requests and Discover |
| `ratings.rs` | MDBList and AniList |
| `pictures.rs` | Pictures for what is on screen |
| `stored.rs` | Library pages on disk |
| `convert.rs` | Canonical models to what screens draw |

Screens do not check whether there is a server. Where `Bloom::live` is `None`, `live/` leaves it to
`crates/bloom/src/demo.rs`.

## Asking and answering

```rust
self.ask("wallpapers", |reader| reader.library.active()?.backdrop_items(60), |s, tx, result| …);
```

The first closure runs on a worker and gets a `Reader`. The second runs on the UI thread and gets
the state. There are three forms:

- `Bloom::ask`: one question, one `Result`.
- `Bloom::ask_for`: `work` gets an `Answer` and may send as often as it likes, so parts of a page
  show as they arrive.
- `Bloom::read`: what a page cannot do without. It also sets the page's loading and error state.

**The slot** is the first argument and names the question. Asking about the same slot again, or
`Bloom::forget`, drops whatever the earlier question still answers. Two questions that may both be
on their way need two slots, so put the title's id in the name if it is about one title.

**The account** is the other limit. Everything that belongs to one is in `Visit`
(`crates/bloom/src/app.rs`). When the account or space changes, `pages::forget` stops playback,
drops all questions except those of the sign-in itself, and replaces `Visit` as a whole. A new field
that holds something from a server belongs there.

An answer runs when it arrives, not when it was asked. The page may be gone by then. So keep an
`Id`, never a place in a list, and check that the thing is still there.

`Answer::send` puts the job in an inbox and wakes the window. `live::poll` applies all waiting jobs
before the next frame.

### Adding a request

1. Add the operation to the provider and to `LibraryService`, `PlaybackService` or their neighbours,
   as a blocking method ([provider architecture](provider-architecture.md)).
2. Add a function to the file above that owns the area. Clone what the worker needs before the
   closure.
3. Use `reader.library.of(Some(connection))` for something that has an owner. `active()` is only for
   what belongs to the signed-in account as a whole.
4. Convert in `convert.rs`, and put titles into `Library` with `put` or `put_all`, so that every
   page shows the same title in the same state.
5. For a page, call it from `pages::load` and give the page a retry through `Bloom::read`.
6. Test it in `crates/bloom/src/tests_live.rs` with a server that answers late, fails, or belongs to
   an account that is gone.

## Loading, errors and stale pages

`Visit::reading` holds a `Reading` for each page: `Busy`, or `Failed` with the reason. A page
without an entry has what it needs.

- While a page is `Busy` and has nothing to focus, focus waits in the navigation bar and moves onto
  the page once there is something. If the viewer has moved on, it stays where it is.
- `Failed` shows the reason with a button to try again. Search keeps its keyboard beside the
  message.
- `ServiceError::SessionChanged` is never shown: another account is on screen by then.
- Secondary parts fail quietly. A title page without its similar titles is still a title page.
- When a refresh fails, what was shown stays, with a message where the viewer would want to know.

`Bloom::load` reads a page from the start; `pages::reload` reads it again while it stays on screen.
`Visit::stale` lists pages to read again on the way back to them. After playback, Home, titles,
libraries, collections and the history are stale. Home is also read again when it was left for more
than 30 seconds.

## Changes

`crates/bloom/src/live/writes.rs` shows a change at once and sends it afterwards.

- For each thing there is one line of changes (`Changed`: connection, profile, id and field). They
  go out one after the other. While one is on its way only the last wish waits, so pressing a button
  five times sends two changes at most, and the server ends with the last choice.
- When the server refuses, the screen returns to what the server has, with a message.
- A change outlives a switch of the account. It is still sent under its own account, and says
  nothing to the next one.
- A change is never sent twice by itself. See the retry rules in [services](services.md#retries).

`writes::happened` hears of every change that reached the server (`LibraryEvent`) and reads Home
again, or marks it stale. Ratings do not affect Home; favorites do only where Home has a favorites
row.

## What a server can do

`Can` lists what a connection offers: watchlist, ratings and their scale, hiding cards, not
interested, shuffle, the airing calendar, taste seeding. `Bloom::can` is the signed-in connection's,
and `Bloom::can_with` that of a title's owner. In a merged space the two differ, so ask for the
title's. An action that is not offered is left out, not disabled.

## Home rows

`pages::home` reads the libraries first and then everything else side by side: Continue Watching and
Next Up, the server's rows, the newest titles of each library, and titles for the hero. The hero's
titles get 1.5 seconds before Home shows without them. Home fails only when there is no row at all.

`Shelves` keeps the rows as they were read, and `home::arrange` puts them in order according to the
settings, so changing a setting needs no request.

`Library::home_rows` builds the server's rows:

- **Silo**: the rows of the profile's own layout. Watch Tonight comes first and may arrive later
  than the rest; the layout does not wait for it. It is left out when Silo has only generic picks.
  If the layout has no watchlist row, Bloom adds one.
- **Jellyfin**: favorites, then recommendations for movies ("Because you watched …"). Jellyfin draws
  them from every library the account may open, so Bloom asks which ones lie in a shown library and
  drops the others. Jellyfin 10.11 builds the "similar" rows wrongly, so they are left out there.
  There are at most 8 rows of 15 titles. The server shuffles them with every read, so an answer is
  kept for 45 minutes.

Both kinds of picks are read again after playback and when their setting is turned on, not with
every refresh.

A merged space shows only Bloom's own rows: the servers' rows have no common order. See [Jellyfin
Home](provider-compatibility.md#jellyfin-home).

## Continue Watching and Next Up

Both shelves come from one list, `Library::next_up`. For Jellyfin
`crates/bloom-models/src/continue_watching.rs` joins its two lists: started titles first, by when
they were last played, then what comes next. An episode that is in both appears once. Silo's order
is kept as it is. A setting shows both as one shelf.

Removing a card, or hiding one from Next Up, depends on the server:

- Silo hides the card. For an episode that means the whole series, on connected watch services too,
  so Bloom asks "Stop watching …?" first. **Undo** is offered for 10 seconds, on a TV also in the
  menu.
- Jellyfin has no such thing. Bloom sets the resume position back, which cannot be undone.

Silo compares the card's `progress_updated_at` byte by byte. Never parse and format it again.

## Libraries

A library opens from the disk cache (`crates/bloom/src/live/stored.rs`) when it was read before, and
is then read from the server. Searches in a library and combined pages are not cached.

Lists are read in parts of 100. The grid knows the total and leaves room for titles it does not
have; their part is asked for when it scrolls into view, so jumping to a letter reads only that
place. The letters come from the whole list and are offered in title and library order. A part that
failed is asked for again after 10 seconds while it is in view.

A merged space can show all libraries of one kind of a source as one page. `CombinedLibrary` reads
such a list from its start only, as the merged order is not known ahead.

Silo libraries can show the profile's shelves in place of the grid. The end of a shortened shelf
reads the whole shelf once.

## Collections

Collections are a view of a library's movies and series, never a library of their own ([canonical
collections](canonical-models.md#collections)). The Collections view reads up to 500 at a time. A
collection page reads the whole list, so that it can sort it itself: the collection's order, release
date or title. Title pages show the collections they are in, where the server can tell.

## Title, person and search pages

- A title page shows the details first. Similar titles, extras, collections, chapters, seasons, the
  next airing and outside ratings each arrive by themselves. The season to continue with is read
  before the others. Details are kept in memory only.
- A person page reads the whole list of titles, 100 at a time.
- Search asks 300 ms after the last letter. Titles, people and titles to request arrive separately.
  Libraries that are excluded from search do not take part ([library
  choices](profiles.md#library-choices)).

## User ratings

Silo has 1 to 5 stars, Jellyfin a thumb up or down (`RatingScale`). Choosing the current rating
again clears it. A server that answers a rating with 404, 405, 501 or 503 has no ratings; the
control then disappears for 10 minutes. The same control is on title pages and on the page after a
movie.

## Upcoming

The episodes that air within 30 days, by day, from the signed-in connection. In a merged space the
page says which source it shows: each server's calendar has its own meaning, so they are not mixed.

Silo can narrow the calendar to followed or trending series. Jellyfin has no such choice, and an
airing there has a date but no time. Jellyfin lists only episodes that exist in the library, which
needs the TMDb plugin's option to create unaired episodes. So Bloom first asks whether there is any
airing, and offers the page only then.

Every page and the "next airing" line share one read, kept for 12 minutes. A failed refresh keeps
the days on screen. The page is read again when a new day begins. The choice is remembered for each
connection until Bloom closes.

## Watch history

The history is the signed-in account's, one card for each entry, and is not merged.

- **Silo** keeps a real history, read 60 entries at a time. An entry can be removed. That also marks
  the title unwatched and forgets its position, and it cannot be undone, so Bloom asks first.
- **Jellyfin** knows only when each title was last played. Bloom reads each visible library, 40
  titles at a time, and merges them by date (`merged_history`): it takes the newest of what each
  library has next, so a later part never holds anything newer than an earlier one. A library that
  cannot be read is left out and named in a message; only if all fail does the page.

More is read as the end comes into view. After a failure, or a part without anything to show, **Look
further back** continues.

## Subtitle search

`crates/bloom/src/live/subtitles.rs` looks for subtitles for the file that plays
([playback](playback.md#searching-for-subtitles)). It starts with the language last chosen, else the
one of the subtitle or audio preference, else English. A download that has begun goes on when the
viewer changes the language; it ends with the file.

## Subtitle timing

On Silo servers that offer it, an external subtitle can be synced to the audio
([playback](playback.md#syncing-subtitles-to-the-audio)). `Retiming` in
`crates/bloom/src/live/retiming.rs` decides the steps and does no I/O itself. Bloom looks every 3
seconds, for at most 5 minutes. When the server has a new timing the subtitle is loaded again and
the viewer's own delay for it is set to zero, as it would otherwise be applied twice.

## Taste seeding

A Silo profile without any favorites can pick at least 3 titles it likes, so that Silo's
recommendations have something to start from. Home invites to it once for each connection and
profile until it is done or put off. Merged spaces do not ask, as the taste is one profile's. The
page is also in the settings. Once the picks are sent, Home's recommendations are read again, and
once more after 18 seconds, as Silo takes a while to work them out.

The rest of the list is read as its end comes near. After a failure **Load more** asks again.

Titles that are favorites already count towards the 3 and stay picked: unpicking them would not
remove the favorite.

## Pictures

`crates/bloom/src/live/pictures.rs` asks for a `Picture` when it is first drawn and drops the
request 20 frames after it was last drawn. [Images](images.md) has the rest.

## Tests

`crates/bloom/src/tests_live.rs` covers late, failed and foreign answers with the real services over
stand-in servers. `crates/bloom/src/tests.rs` drives the pages with keys, pad and mouse.
`live::is_settled` says that nothing is on its way; `--settle` waits for it before a picture is
taken.
