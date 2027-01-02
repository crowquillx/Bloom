# Media requests (Seerr and Silo)

Bloom can ask for movies and series that are not in the library. Requests go through one of two
backends:

- **Seerr** (or Jellyseerr), with an address and API key from the settings.
- **The Silo server** Bloom is signed in to, if it takes requests from the profile.

Seerr comes first: while its address and key are both set, everything goes there and nothing of
Silo's requests is shown. Without them Silo takes over at once. A Jellyfin server has no requests of
its own.

Requests appear in:

- **Discover**, a page in the navigation while there is a backend.
- **Search**, in a shelf after the library's titles.
- A series page, as "More to request", and the page after the last episode.

## Setup

- **Seerr**: enter the address, for example `http://localhost:5055`, and the API key under
  **Settings › Integrations**. The address needs `http://` or `https://` and may not hold a user
  name, a query or a fragment. A key acts as Seerr's owner: it sees everyone's requests, and other
  users' limits do not apply.
- **Silo**: nothing to do in Bloom. An administrator turns requests on and says who may ask. Bloom
  asks the server again after sign-in and a change of space, and when Discover opens.

## What each backend offers

| | Seerr | Silo |
| --- | --- | --- |
| Search, similar titles, requesting | yes | yes |
| Rows in Discover | Trending, popular and upcoming movies and series | The server's rows, in the administrator's order where there is one |
| Categories | Genres | Genres, studios, networks |
| List of requests | The 20 newest of all users | The profile's own |
| Withdraw | While it is pending | While it is pending or approved |
| Tell me when it's available | no | When the server offers it |
| Watchlist for missing titles | no | When the server offers it |

## Request dialog

- **Seerr**: server, quality and folder, starting with Seerr's defaults, and all or some seasons. An
  ordinary request prefers a default server that is not for 4K.
- **Silo**: only seasons, as the server decides the rest. Seasons that are there or already
  requested are shown but cannot be chosen.
- If the title cannot be requested, the dialog says why.
- On Silo it also offers "Tell me when it's available" and "On my watchlist" where they apply. If the
  server requests whatever enters the watchlist, the dialog says so.
- "Withdraw request" is there for a request that can still be taken back.

4K requests, tags and quotas exist in `bloom-requests` but not in the dialog.

## Discover

The list of requests comes first, then the rows, then cards for the categories. With a layout from
Silo's administrator the rows and categories stand where it puts them; one it leaves out is not
shown.

A row reads on when focus is within six cards of its end. A category opens a grid with **Popular**,
**Top rated** and **Newest**, and movies or series where it has both. For Seerr, "Top rated" needs
200 votes, so that a film with one enthusiastic vote does not lead the list.

A title that is in the library opens its page. Any other opens the dialog. The request list has a
card for each request, so two requests for one series stay apart.

When the backend changes, the dialog closes, pages of the old one leave the way back, and work that
was on its way for it is dropped.

## Rules in the code

`MediaRequests` in `crates/bloom-requests/src/service.rs` chooses the backend. Screens reach it only
through `crates/bloom/src/live/requests.rs` and do not know which one answered: both give
`DiscoveryItem`, `RequestItem` and `DiscoverRow` from `crates/bloom-models/src/requests.rs`.

- **A request is never sent twice.** If the answer is lost, Bloom reports an error; the list of
  requests shows what arrived.
- A change that was sent is seen through, even when the account changes. Reads are dropped, with
  `RequestError::Abandoned`.
- Silo's wire format stays in `crates/bloom-silo/src/media_requests.rs`. The requests go through
  `ActiveConnection`, which `crates/bloom/src/live/requests.rs` implements with the signed-in
  session, so they have the same renewal and retry rules as everything else.
- Seerr has a transport of its own, with 20 seconds and one attempt for each request.
- Silo's search and similar titles leave out what is in the library, as the library's shelves have
  it.
- `RequestError` tells apart a refused key, a missing permission, a limit, a blocked title, a
  repeated request and a series without seasons left. Seerr has no codes for limits and blocked
  titles, so those are recognised by its English text.

Silo's endpoints are in [provider
compatibility](provider-compatibility.md#media-requests-and-discover). Seerr's are under `/api/v1`
with the key in `X-Api-Key`; see `crates/bloom-requests/src/seerr/mod.rs`.

## Tests

`cargo test -p bloom-requests`: `crates/bloom-requests/tests/routing.rs` for the choice of the
backend and both sides' requests, `crates/bloom-requests/src/seerr/tests.rs` for Seerr.
`crates/bloom-silo/tests/media_requests.rs` covers Silo's format. Seerr has not been tried against a
real server for every case; see [the parity list](rewrite/parity/bloom-requests.md).
