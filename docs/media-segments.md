# Media segments

Segments are the ranges of a file that can be skipped: intro, recap and credits. Bloom also knows
previews of the next episode, but does nothing with them.

## Where they come from

`Playback::media_segments` in `crates/bloom-services/src/playback/segments.rs` asks the server
first:

- **Jellyfin**: `/MediaSegments/{id}`. The routes of older plugins are not asked.
- **Silo**: `/api/v2/markers/files/{id}` for the file that plays, or `/api/v2/markers/items/{id}`
  when no file is known. One kind can come several times, such as an intro after a cold open and
  another midway.

If intro, recap, credits or preview is missing, public databases may fill the gap, unless
`settings.media_segments.external_providers_enabled` is off. They are asked in the order of
`settings.media_segments.provider_order`, by default `theintrodb`, then `introdb`, until nothing is
missing. Only `app.json` has these two settings.

The server's segments always win for the kinds it has. A database only adds kinds that nobody named
before, with all its ranges of them. The player gets the server's segments at once and the completed
list later, because the databases may take a moment.

## The databases

The code is in `crates/bloom-services/src/segments.rs`. Requests are sent once, without any sign-in:
these services must never see the media server's credentials. A failure is only logged, and the next
one is asked.

| | TheIntroDB | IntroDB |
| --- | --- | --- |
| Address | `https://api.theintrodb.org/v4/media` | `https://api.introdb.app/segments` |
| Titles | movies and episodes | episodes |
| Found by | TVDB, else TMDB, else IMDb ID | IMDb ID |
| Kinds | intro, recap, credits, preview | intro, recap, outro |

- An episode is looked up by its **series'** IDs with its season and episode number. An episode's
  own IDs would name the wrong thing. TheIntroDB takes 0 for specials, IntroDB does not.
- TheIntroDB also gets the length, to choose between releases, and the episode order (`mapping`) if
  the server says one, such as DVD order.
- A `null` start means the beginning, and a `null` end the end of the title. A range without a
  usable end after its start is dropped.

TheIntroDB describes its interface in an [OpenAPI document](https://theintrodb.org/openapi.yaml).

## Skipping

The rules are `SkipTracker` in `crates/bloom-policy/src/segments.rs`.

- Ranges of one kind that touch or overlap are one skip, to the end of the last.
- A skip goes to the end of the range that plays, or of one that starts within 2 seconds. Anywhere
  else it does nothing. This also holds for the messages `bloom-skip-intro` and `bloom-skip-outro`
  from mpv's window.
- "Skip intros automatically" and "Skip credits automatically" act once per range, so going back
  into an intro plays it. They do nothing while paused. Recaps are never skipped by themselves.

The player offers "Skip intro", "Skip recap" or "Skip credits" for as long as the settings say (6
seconds by default; 0 turns the offer off). After that the button is there with the controls. Ranges
are marked on the seek bar.

## Adding a database

1. Add its name, request and parser to `crates/bloom-services/src/segments.rs` and a branch in
   `ExternalSegments::complete`.
2. Give every `MediaSegment` its times in milliseconds and the lowercase name as its `source`.
3. Put it into the default order only if everybody should ask it: `default_document` in
   `crates/bloom-config/src/config/schema.rs` and `provider_order` in
   `crates/bloom-config/src/config/settings.rs`.
4. Add cases to `crates/bloom-services/src/segments/tests.rs`.
