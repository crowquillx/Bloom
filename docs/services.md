# How the app is put together

Bloom is one process made of small crates. `crates/bloom` is the app: the window, the screens and
the link to everything else. The other crates know nothing of the screens. This page says which
objects exist, who creates them and in what order, which threads they use, how Bloom stops, and the
rules for HTTP. [Page data and loading state](page-data.md) continues with how screens use them.

## Crates

| Crate | Owns |
| --- | --- |
| `bloom-rt` | Threads, timers, observable state, signals |
| `bloom-models` | Canonical types and the traits a provider implements ([canonical models](canonical-models.md)) |
| `bloom-config` | Settings, credentials, input bindings, track preferences, library cache, logging ([config](config.md)) |
| `bloom-http` | The HTTP transport |
| `bloom-discovery` | Finding servers on the local network ([server discovery](server-discovery.md)) |
| `bloom-updates` | Signed update manifests, download, install ([updates](updates.md)) |
| `bloom-jellyfin`, `bloom-silo` | Requests and answers of each server kind, without I/O ([providers](provider-architecture.md)) |
| `bloom-policy` | Decisions about playback, audio and merging, without I/O |
| `bloom-mpv` | mpv, display and HDR, audio endpoints, seek previews |
| `bloom-services` | Sign-in and sessions, library, playback requests and reports |
| `bloom-images` | The image cache ([images](images.md)) |
| `bloom-requests` | Media requests and Discover ([media requests](seerr.md)) |
| `bloom-player` | The player, shuffle, theme songs, interface sounds, screensaver timing |
| `bloom-profiles` | Spaces, merged reads, poster badge layouts ([spaces](profiles.md)) |
| `bloom` | The interface |

Dependencies are acyclic, and only `bloom` may use Rune. There is no registry of services: an object
gets what it needs as constructor arguments.

## Start

`crates/bloom/src/main.rs` does these steps in order:

1. It answers the seek-preview helper mode, in which Bloom starts itself as a small separate process
   ([seek previews](seek-previews.md)), and the command line options.
2. `alone::claim` makes sure that only one Bloom runs for each user.
3. `open_config` starts the log first, so that everything after it can be logged, moves old cache
   folders, and opens the settings.
4. `Live::start` builds the services below.
5. `Bloom::new` builds the state of the interface.
6. `live::account::restore` signs in to the last space on a worker thread.

Once there is a window, Bloom starts the gamepad, warms up the player and looks for updates.

`--test-mode`, `--snap` and `--scene` use a scratch settings folder and no services at all:
`Bloom::live` is `None`, and `crates/bloom/src/demo.rs` answers in place of a server. Such a run may
stand beside a normal one.

### Services

`Live::start` in `crates/bloom/src/live/mod.rs` creates them in this order. Order matters where one
subscribes to another:

1. `Auth`: saved connections and their sessions.
2. `Workspace` with its `Repository`: spaces. It subscribes to `Auth` before anything else does, so
   a sign-in has its space before others hear of it.
3. `LibraryService`: reading and changing titles.
4. `MergedCatalog`: reads for spaces with several sources.
5. `PosterBadges`: Silo's badge layouts.
6. `ImageCache`, with `HttpImageFetcher` and `PlaybackTrimmer`.
7. `SubtitleAppearanceSync`: keeps the subtitle look in step with a Silo profile.
8. `ServerDiscovery`: active only while setup asks for an address.
9. `PlaybackService`: playback plans, reports and online subtitles.
10. `Updates` and `MediaRequests`.

Workers get a `Reader`, a cheap clone of the handles they may ask with. `World` holds everything
outside Bloom: the credential store, HTTP, the clock and the player. Tests put stand-ins there, so
the real services run without a network or a keyring.

The player is not part of `Live::start`. `Engine::start` in `crates/bloom/src/live/engine.rs`
creates it at the first playback, or a little earlier by `warm_up`, together with audio output,
theme songs, interface sounds and the screensaver. A player that cannot start costs a message, not
the app.

### Adding a service

1. Put it in the crate that owns its area. It takes its dependencies in its constructor and has
   blocking methods that return a `Result`.
2. State that a screen shows goes into an `Observable`; events go through a `Signal`.
3. Create it in `Live::start` after what it needs. Give it to `Reader` if workers ask it.
4. Subscribe with a job for the UI thread (`Post::send`), never with work on the emitting thread.
5. If it has something to save or cancel at the end, add that to `engine::quit`.

## Threads

There is no async runtime. Services block, and `crates/bloom-rt` provides the threads:

- `Executor` is a named pool with a maximum size. Threads start when needed and leave after 20 idle
  seconds. A panicking job is caught and does not shrink the pool.
- `Timers` runs all delays on one thread, so a callback must be short. Dropping the `TimerHandle`
  cancels it.
- `Observable` holds shared state with a version number and tells a `Notifier` when it changes. The
  window compares versions, so nothing is copied for a frame that changed nothing.
- `Signal` calls its subscribers on the emitting thread, with no lock held. Dropping the
  `Subscription` ends it.
- `Generation` hands out tokens that stop being current when newer work begins.
- `parallel::each` and `parallel::both` run a few requests side by side on short-lived threads. They
  use no place in a pool, so a pool never waits for itself.

The pools are small on purpose, and separate so that one slow server does not hold up another area:

| Pool | Threads | Work |
| --- | --- | --- |
| `bloom-read` | 8 | What screens ask for |
| `bloom-merged` | 8 | The sources of a merged space |
| `bloom-auth` | 4 | Sign-in, sessions |
| `bloom-find` | 4 | Checking found servers |
| `bloom-space` | 1 | Space changes, in order |
| `bloom-badges`, `bloom-requests`, `bloom-theme`, `bloom-frames` | 2 each | Badges, requests, theme songs, seek frames |
| `bloom-updates` | 1 | Updates |

The UI thread owns `Bloom` and never waits for a server, a disk or mpv.

Tests use `Executor::inline`, which runs a job at once, and `Timers::manual` with `advance` in place
of sleeping.

## Shutdown

`engine::quit` runs once, after the window has closed. The steps that wait have a limit, so a dead
server cannot keep Bloom alive:

1. Cancel an update download.
2. Send a subtitle look that was still waiting for its delay.
3. Stop theme songs and interface sounds.
4. Stop the player, up to 6 seconds: mpv gets the chance to leave by itself first.
5. Finish playback reports, up to 3 seconds, so the server knows where the title stopped.
6. Write credentials, up to 2 seconds.
7. Save the settings.

Without a player, because mpv could not start, `quit` has nothing to do: settings are saved as they
change, and the credential thread finishes when `Auth` goes.

## HTTP

Every request goes through `HttpTransport` in `crates/bloom-http`. Each connection has a transport
of its own, and so do images, updates, media requests and ratings. Ending a session cancels its
requests and nobody else's.

It is ureq with rustls and the system's trusted certificates, over HTTP/1.1.

### Retries

The operation decides, by its `RetrySafety`:

- `Idempotent`: reads, including `POST` queries that change nothing.
- `Never`: the default, and right for changes. A change whose answer was lost may have been made.
- `ReplayableWithIdempotencyMechanism`: a change that carries a key by which the server recognises
  the repetition.

`RetryPolicy` allows three attempts, **the first one included**. The delay starts at one second,
doubles with some jitter, and stops at 30 seconds, which also caps a server's `Retry-After`. Network
failures and the statuses 408, 429, 500, 502, 503 and 504 are tried again.

### Deadlines and limits

`RequestOptions` gives an attempt 30 seconds and a renewal of the sign-in 15. Callers set tighter
values where someone waits. An answer may have 64 MiB unless the caller says otherwise; of an error
body at most 64 KiB is kept.

`HttpTransport::open` streams a large answer. It makes one attempt.

### Expired sign-ins

On a 401 the transport renews the session, if its owner installed a way to
(`set_unauthorized_recovery`). All requests that got a 401 share one renewal, and each is then sent
once more. That is safe for changes too, as the server did not carry out what it answered with 401.

`TokenRenewal` has three outcomes, and the difference matters:

- `Renewed`: send again.
- `Rejected`: the server refused the renewal. The session ends, at once for
  `UnauthorizedPolicy::ExpireSession` and after playback for `DeferSessionExpiry`.
- `Unavailable`: nobody answered. The request fails, and **the session and its saved sign-in stay**.
  A server that is down must not sign anyone out.

### Redirects, proxies and addresses

- Credentials never follow a redirect to another origin, except from HTTP to HTTPS on the same host.
  HTTPS never goes to HTTP, and a request body is not sent to another origin.
- Proxies come from `http_proxy`, `https_proxy` and `no_proxy` (the last two also in capitals).
  Loopback addresses never use one. SOCKS is not supported and is ignored with a warning.
- When a name has several addresses, the next one is tried after 250 ms.

### Errors and logs

`NetworkError` keeps network failure, HTTP status and the provider's own error apart. The transport
does not read provider bodies; the adapters do. `ServiceError::user_message` is the text a screen
may show.

URLs go to the log only through `redact_url`, and `Debug` output of requests hides credentials.

## Tests

`cargo test -p bloom-rt`, `-p bloom-http` and `-p bloom-services`. `testing::FakeHttp` in
`bloom-http` stands in for servers. `crates/bloom/src/tests_live.rs` runs the whole of `Live`
against stand-ins.
