# Poster badges

A Silo profile chooses which badges its posters carry: resolution, HDR, audio, ratings and more, and
in which corner. Bloom reads that choice and draws the badges in its own look. The shapes and
colours of Silo's web app are not taken over. Jellyfin has no such setting, so its posters have
none.

## The choice

`PosterBadges` in `crates/bloom-profiles/src/badges.rs` holds a `PosterBadgeLayout` for each Silo
connection of the active space, in memory only. It reads two things: the profile's settings
`ui.card_overlays` and `ui.card_overlays_enabled`, and the server's own defaults for profiles that
chose nothing.

It reads a new source at once, and again when Home is refreshed and the last read is more than 60
seconds old. So a change in Silo's web app shows on the next visit to Home. When a read fails, the
layout from before stays.

`crates/bloom-silo/src/mapper/badges.rs` turns the answer into a layout:

- The profile's switch counts, then the server's. Without either, badges are on.
- Both versions of Silo's document are read, as an object or as text.
- A badge the document does not mention keeps its default corner and state.
- `resolution_hdr` replaces `resolution` and `hdr`.
- A badge's own icon setting counts. Otherwise the presets `vibrant` and `pill` show icons.
- `request_status`, `imdb_top_250` and `rt_certified_fresh` are ignored: Silo sends no values for
  them that Bloom could show.

| Silo ID | Shown as | Default corner |
| --- | --- | --- |
| `resolution` | `4K`, `1080p` | top left, on |
| `hdr` | as sent | top left, on |
| `resolution_hdr` | both in one | top left |
| `audio` | `Atmos` | top left, on |
| `audio_channels` | `5.1` | top left |
| `video_codec` | as sent | top left |
| `container` | `MKV` | bottom left |
| `release_type` | `REMUX` | bottom left, on |
| `edition` | as sent | bottom left |
| `year` | `2024` | bottom left |
| `runtime` | `2h 5m` | bottom left |
| `original_language` | `Japanese` | bottom left |
| `aspect_ratio` | `2.39:1` | bottom right |
| `multi_audio` | `Multi-Audio` | bottom right |
| `multi_sub` | `CC` | bottom right |
| `content_rating` | `PG-13` | bottom right |
| `advisory_age` | `13+` | bottom right |
| `studio`, `network` | the first one | bottom right |
| `rating_imdb`, `rating_tmdb` | logo and `8.4` | top right |
| `rating_rt`, `rating_rt_audience` | logo and `93%` | top right |
| `show_status` | `Ended` | top right |

## Values and drawing

The values come with the titles Bloom reads anyway (`MediaSummary`, ratings, year and so on), so
badges cost no request for each title. `PosterBadgeLayout::resolve` in
`crates/bloom-models/src/poster_badges.rs` picks them: a badge without a value is skipped, and at
most three show in a corner. A rating of zero counts as missing.

Every library poster made by `title_card` in `crates/bloom/src/screens/mod.rs` has them: Home,
libraries, search, collections, people and similar titles. Wide cards and titles to request do not.
In a merged space each card follows its own connection's layout.

`crates/bloom/src/ui/card.rs` draws them. Bloom's own marks come first: badges in the top left stand
below the source's name, those in the top right below the watched mark, and those at the bottom
above the progress bar. A badge takes at most half the width of the card; longer text is cut off.
Its text is smaller than a caption on a desk, and as large as one on a TV.

## Setting

**Settings › Display › Silo poster badges** turns them off (`server_poster_badges_enabled`, on by
default). It is there when a saved account is on a Silo server.

## Unwatched counts

Silo does not send the number of unwatched episodes with lists. Series from Silo therefore show a
check when all is watched, and nothing otherwise. Jellyfin series show the number.

## Tests

`crates/bloom-silo/tests/mapper.rs` and `crates/bloom-profiles/tests/spaces/badges.rs`, and the
badge texts in `crates/bloom-models/src/poster_badges.rs`.
