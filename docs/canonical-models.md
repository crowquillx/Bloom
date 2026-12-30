# Canonical media models

Everything Bloom knows about titles, people, artwork and playback has one form, whichever server it
came from. These types are in `crates/bloom-models`. The provider crates fill them; nothing after
that sees a server's own fields.

## Rules

- **A server's ID is never unique alone.** `MediaRef` joins it with the connection. A space's source
  ID does not belong there ([spaces](profiles.md)).
- **Times are milliseconds**: positions, durations, chapters, segments. Providers convert.
- JSON has camelCase names. The library cache on disk uses it, so renaming a field breaks what is
  stored.
- Text a server did not send is empty, and a number is 0. Where 0 means something, such as season 0,
  the field is an `Option`.
- Reading JSON accepts missing keys, so that older caches still load.
- Tokens are `Secret`. Addresses with a signature or credentials are left out of JSON, `Debug`
  output and comparisons.
- Wire JSON appears only in the `provider` module, as what adapters read.

### Adding a field

Add it to the type, fill it in both mappers (`crates/bloom-jellyfin/src/mapper/`,
`crates/bloom-silo/src/mapper/`), and convert it in `crates/bloom/src/live/convert.rs` if a screen
shows it. Say in a comment what an absent value means.

## Titles

`MediaItem` is a movie, series, season or episode. `UserMediaState` is what the viewer did with it.
Three fields need care:

- `progress_updated_at` is Silo's text, byte for byte. Silo compares it when a card is hidden, so it
  is never parsed and written again. For showing and sorting there is `last_played_at`.
- `episode_order` keeps Jellyfin's order of a series, which [media segments](media-segments.md)
  need.
- `source_label` names the source in a merged space. It is for display and never an identity.

`user_rating` is Silo's 1 to 5 stars, `user_likes` Jellyfin's thumb (1 or -1). A server uses one of
them.

## Libraries

Only movie and series libraries exist (`LibraryKind`). All other types are dropped where libraries
come in, so no other code has to deal with them. Collections are not a library type either.

`CombinedLibraryCursor` joins sorted lists into one. It gives out a title only when every list that
still has some has shown its next, so the order never changes as pages arrive. Sorts by "recently
updated" cannot be joined, as cards do not carry that date.

## People

A `Person` is a cast member of a title, a search result or a page of their own. `role` and `kind`
belong to a credit. Biography, dates and place of birth come only with the person's page or a
search. Dates are plain days.

## Artwork kinds and backdrops

An `ArtworkSet` holds a title's pictures by `ArtworkKind`: poster (`Primary`), `Thumb`, `Backdrop`,
`Logo`, `Banner`, `ClearArt`, `Disc`. Episodes also carry the pictures of their season and series.

A title may have several backdrops, told apart by `index`. `hero_backdrops::refs` gives the ones for
the hero: the main one first, each once, at most eight.

## Artwork identity

An `ArtworkRef` names a picture by connection, owner, kind, index, tag and width. That is also its
cache key, so a new token or a new address does not load it again ([images](images.md)). The form of
the key is part of the files on disk; do not change it.

`ArtworkOwnerKind` says what to read again when an address has expired. A collection's artwork
cannot be renewed that way; its list is read anew on each visit.

A Silo picture is loaded from a signed address. It is only in memory: it is not in JSON, `Debug`
output, comparisons or the key. `ArtworkSources` finds it again for a reference that came from the
disk.

## Poster badge inputs

`MediaSummary` describes a title's best file: resolution, HDR, audio, edition and more. Silo sends
it with its cards, Jellyfin does not. `crates/bloom-models/src/poster_badges.rs` makes [poster
badges](poster-badges.md) from it.

## Local extras

An `Extra` is a trailer, featurette, deleted scene or the like that lies beside the title on the
server. It has an ID of its own and plays like a title. Trailers on YouTube are not mapped, as mpv
runs without the tool that would play them.

- **Silo** sends extras with the details. `MediaItem::extras` is then `Some`, also when it is empty.
- **Jellyfin** needs two more reads. `Extras::complete` is false when one of them failed; the page
  then shows none.

`preferred_trailer` is what "Trailer" plays: the first trailer, otherwise the first teaser. See
[playback](playback.md) for how extras play.

## Collections

A `MediaCollection` groups movies and series. `CollectionKind` says how its titles are read: a
Jellyfin box set, a Silo library's collection or a person's own on Silo. `item_count` is empty when
unknown. A collection without an ID or name is dropped, and so are titles in it that are neither
movie nor series.

`COLLECTION_SORTS` lists the orders its page offers. The rules of the servers are in [provider
compatibility](provider-compatibility.md#catalog-and-conditional-requests).

## Ratings and airings

There are three kinds of ratings:

- `Ratings` has fixed numbers for poster badges.
- `ServerRating` is one that the server shows on its own title page, in its order, with the text to
  show. Silo sends them.
- Ratings from MDBList and AniList are read by `crates/bloom/src/live/ratings.rs`. They only fill in
  sources the server did not send.

An `Airing` is an episode that is to be broadcast:

- `air_date` is a day.
- `air_at` is an exact instant, only when it is known.
- `air_time` is the network's own clock, when its time zone is unknown. It must not be converted.

A season whose episodes have no dates yet appears as one `SeasonPremiere`. Jellyfin keeps only days,
so its airings never have a time. The [Upcoming page](page-data.md#upcoming) shows them.

## Playback boundary

`PlaybackDescriptor` is everything the player needs, ready to use: the stream, tracks, chapters,
start position, session and audio plan. The provider makes it and also writes the playback reports.
**The player never builds a server address or a report itself.**

Positions in it are those of the title. A stream that the server packages may differ, and
`StreamRequest` says how:

- `timeline_offset_ms` is added to mpv's position to get the title's.
- `seek_requires_reanchor`: only what the server has already made can be jumped to; anything else
  needs a new stream.
- `carries_source_tracks` is false when the stream holds only the `delivered_audio_tracks` and
  `delivered_subtitle_tracks`.
- `subtitle_burned_in`: the subtitle is part of the picture and cannot be turned off here.

Of a `PlaybackTrack`:

- `requires_replan`: choosing it needs a new stream from the server.
- `source_index`: the track of the file that it stands for. An external subtitle replaces its entry
  in the menu and is not listed twice.
- `external_url` is ready for mpv, with its authorization, and so is never logged or stored.
- `sync_key`: Silo's name for a subtitle it can re-time. `SubtitleSyncState` is read when needed
  ([playback](playback.md#syncing-subtitles-to-the-audio)).

`ServerTrackPreferences` is what the server would choose for audio and subtitles. An empty field
means it has no wish. [Playback](playback.md) describes how it is weighed against Bloom's settings.

## Subtitle appearance

`SubtitleAppearance` is the look of subtitles: size, font, colours, outline, shadow, background and
position. Values are brought into range and to the nearest step, whoever sent them. A colour may be
`default`, which leaves it to the mpv profile. `crates/bloom-policy/src/subtitle_style.rs` turns it
into mpv options.

A server sends a `SubtitleAppearancePatch`, which can change only the fields it knows. Silo's own
document stays in `bloom-services` and goes back as it came, so that fields Bloom does not know
survive ([provider compatibility](provider-compatibility.md#subtitle-appearance)).

## Audio planning

`PlaybackTrack` keeps the audio metadata of the source and `PlaybackDescriptor` the plan for the
output. What can be decoded and what the output takes undecoded are separate questions; see
[audio](audio.md).

## Tests

`crates/bloom-models/tests/models/` covers JSON, artwork keys, ordering and subtitle looks. The
mappers are tested in `crates/bloom-silo/tests/` and `crates/bloom-jellyfin/tests/jellyfin/`.
