# Bloom in Rust: architecture and porting rules

Bloom was rewritten from C++/Qt/QML to Rust with [Rune](https://github.com/anomalyco/rune).
The C++ source was removed in December 2026. Paths such as `src/player/` and `tests/*.cpp` here, in
the parity lists and in comments mean that source: commit `5bbf6c6` is the last one that has it.
The behaviour docs in `docs/` still define the product.

## Why Rune, not Blood

Blood is early pre-alpha with no compatibility promise, calls its own TLS unaudited and not for
production, and marks Windows experimental. Bloom handles server credentials and ships on Windows.
Rune has Wayland, X11 and Windows shells and a headless renderer, and Rust has mature HTTP, TLS,
SQLite and keyring crates.

## Crates

| Crate | Owns | C++ reference |
|---|---|---|
| `bloom-rt` | Executor, Timers, Observable, Notifier, Signal, Generation | Qt event loop |
| `bloom-models` | Canonical typed models, ids, provider traits and their request/response types | `src/models`, `src/providers/*.h`, `src/network/Types.*`, metadata types in `src/audio` |
| `bloom-config` | app.json, credentials, input bindings, track preferences, disk caches, logging, mpv arg filter | `src/utils` (not DisplayManager), `src/security`, `src/core` |
| `bloom-http` | HTTP transport with retry, deadline and auth recovery | `src/network/HttpTransport.*` |
| `bloom-discovery` | mDNS and Jellyfin broadcast | `src/network/discovery` |
| `bloom-updates` | Signed manifests, download, install | `src/updates` |
| `bloom-jellyfin`, `bloom-silo` | Pure request building and response mapping | `src/providers/jellyfin`, `src/providers/silo` |
| `bloom-policy` | Pure playback, audio, Dolby Vision, subtitle and completion decisions | `src/player/*Policy.*` |
| `bloom-mpv` | mpv process and IPC, backends, runtime probe, display/HDR/refresh, audio endpoints, seek previews, trickplay | `src/player` (rest), `src/player/backend`, `src/audio`, `DisplayManager` |
| `bloom-services` | Auth, connection pool, library, playback, segments, device sign-in, sessions | `src/network` |
| `bloom-images` | Image cache: disk store, decoding, coalesced loads | `src/ui/ImageCache*` |
| `bloom-requests` | Media requests and Discover, through Seerr or Silo | `SeerrService`, `MediaRequestService` |
| `bloom-player` | Player controller, shuffle, sleep timer, Up Next, theme songs, screensaver timing | `PlayerController`, `ThemeSongManager`, `ScreensaverController` |
| `bloom-profiles` | Spaces, merge policy, merged catalog and routing | `src/profiles`, `WorkspaceController`, `MergedCatalogService` |
| `bloom` | The Rune UI: theme, focus, components, screens, ten-foot and desktop layouts, onboarding. `live/` links the screens to the services: paging, grouping and optimistic changes | `src/ui`, `src/viewmodels`, `src/main.cpp` |

Dependencies point up this table only. `bloom-policy`, `bloom-jellyfin` and `bloom-silo` do no I/O.
Only `bloom` may depend on Rune.

## Rules

1. **Blocking code on threads, no async runtime.** Services expose blocking methods returning
   `Result`. Screens ask with `Bloom::ask`, `ask_for` or `read` (`crates/bloom/src/live/mod.rs`); the
   answer is applied on the UI thread, and dropped when the same question was asked again.
   Nothing blocks the UI thread.
2. **Typed canonical models.** Wire JSON (`serde_json::Value`) stays inside provider crates and
   request handling in `bloom-services`. Everything else uses `bloom-models` structs, serialized
   camelCase with the key names in `docs/canonical-models.md`.
3. **Existing user data keeps working.** Same file locations, JSON keys, schema versions, SQLite
   schemas, cache keys and keyring entries as the C++ app.
4. **Same external contracts.** Same endpoints, headers, mpv options, environment variables, CLI
   flags, `script-message` names and manifest formats.
5. **Port the tests.** Each C++ test case for your area becomes a Rust test, unless Qt itself was
   under test. Never weaken an assertion to pass. Inject fakes through traits; no test touches the
   network, the real config directory or the real keyring.
6. **Secrets never reach logs, errors, `Debug` output or `Serialize`.**
7. Prefer std and small, common crates. TLS is rustls. Keep `cargo check --target
   x86_64-pc-windows-msvc` in mind: avoid dependencies that need a C toolchain where one exists
   without. Windows and Linux code sits behind `cfg` in the same crate.
8. Deliberately write Rust, not transliterated C++: enums over strings, `Option` over sentinels,
   small modules. Comments explain why. No `unsafe` outside platform FFI.
9. **Whatever covers much of the window goes through `ui/stretch.rs`.** Rune's own shader takes an
   integrated GPU 20 ms to cover a 4K screen once. Layers behind a page are painted once, small, in
   `ui/baked.rs`; `stage::backdrop` and `page::ambient` use them. Card pictures are
   `stretch::artwork`, whatever size the picture has. No gradient or blur over a whole window through
   Rune. What an opaque overlay covers is not drawn: the screensaver gives the page an opacity of 0.
10. **In a list with a soft edge, an element draws one thing.** Rune draws one that has a fill and a
   picture into a layer of its own there. Give each its own element, or leave out what is covered.
11. **Name things in `bloom` by who they are, not by where they are.** `Id<T>` (`id.rs`) is a server's
   connection and its id for the thing, as two servers may use the same one. Pages, answers, writes and
   closures keep an `Id`, never a place in a list. A focus key that is read again to find something is
   made and read by `keys.rs`; a fixed button keeps its plain string.
12. **What belongs to an account is in `Visit`** (`app.rs`). A switch replaces it as a whole.
   Only changes that are still being sent (`live/writes.rs`) outlive it, each under its own account.
13. **Screens do not ask whether there is a server.** They call `live/`, which hands over to `demo.rs`
   when there is none (`--test-mode`, screenshots, tests).

## Parity ledger

Each area has `docs/rewrite/parity/<crate>.md`: one row per user-visible behaviour, setting, public
method group and test file in the C++ reference, with status `done`, `partial` or `missing`, and the
Rust location. Record what could not be verified here (real GPU output, Windows, a live server, a
controller) as `done, unverified: <reason>`. Never mark something done that is stubbed.

## Working in this checkout

Several agents share it. Edit only the crates and ledger you own. Do not commit, stash, switch
branches, reset, or run `cargo fmt` on the whole workspace. If another crate needs a change, say so
in your report. A new crate directory needs a valid `Cargo.toml` and `src/lib.rs` in one step, since
`crates/*` are all workspace members and a half-made one breaks everyone.

The machine has 12 threads and 14 GB of RAM. For crates that do not use Rune, build with
`CARGO_TARGET_DIR=target/agent-<crate> cargo test -p <crate> -j 3`. `bloom` uses the default
target directory. Use `cargo check -p <crate>` while iterating. Split long test suites into
independent parts and run them at the same time; keep any single check to about a minute. Tests
use `Timers::manual()` instead of sleeping.
