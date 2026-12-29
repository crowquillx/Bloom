# Bloom

10-foot HTPC media client for Jellyfin and Silo servers: high-quality mpv
playback, Wayland-first Linux, Windows via embedded libmpv. Every screen MUST be
fully keyboard/gamepad navigable.

Rust workspace in `crates/`: UI in [Rune](https://github.com/anomalyco/rune), playback in mpv
(external JSON IPC or embedded libmpv). Read `docs/rewrite/ARCHITECTURE.md` (crates, rules) and
`docs/rewrite/DESIGN.md` (TV and desktop layouts) before changing it. `docs/rewrite/parity/<crate>.md`
lists every feature, where it lives and how it was tried: keep it current in the same change.

Bloom was a C++/Qt app until December 2026. Many pages in `docs/` were written for it: the behaviour
they describe holds, but class, QML and `src/` names in them are from that app. The parity lists say
which crate owns each area now. The old source is in the git history (`git show 5bbf6c6:src/...`).

## Build, test, verify

- Build and run: `cargo run -p bloom`, or `./scripts/dev-build.sh` for the pinned toolchain from
  Nix (`--run` to launch).
- Tests: `cargo test -p <crate>`; they use no network, no real config directory and no keyring.
  The UI tests in `crates/bloom` drive the real views with keys, pad and mouse.
- Pictures of a page without a display: `cargo build -p bloom`, then
  `target/debug/bloom --snap out.png --scene home-tv --size 1920x1080 --settle`. The scenes are in
  `crates/bloom/src/main.rs`.
- Lint: `cargo clippy --workspace --all-targets`; warnings are errors in CI.
- After changing Cargo.lock: `scripts/collect-crate-licenses.py`. After using a new icon:
  `scripts/build-icon-fonts.py`.
- Final verification: `nix flake check`. CI runs the same checks; sanitizers and coverage run in
  the scheduled deep-analysis workflow.
- Live server, display, GPU, controller and Windows contracts are manual validation
  (`docs/manual-validation.md`); an unavailable environment is not a pass.

Dependencies between crates stay acyclic: models → configuration/transport → providers →
services → player and profiles → UI. Only `crates/bloom` may depend on Rune.

## UI rules

- TV layout: exactly one element has focus at all times, and everything works with a D-pad,
  Confirm, Back and Menu. Desktop layout: mouse first, and fully keyboard operable.
  Both are specified in `docs/rewrite/DESIGN.md`.
- Sizes come from `metrics.rs`, colours from `theme.rs`. No literal sizes or colours in screens.
- Build from the parts in `crates/bloom/src/ui/` (`Button`, `Card`, `Menu`, `Dialog`, `Form`,
  `page`). Focus is the ring; selection is a fill or a mark.
- A new page gets its rows in `Bloom::rows`, a scene in `main.rs` and a UI test for its focus.
- Screens ask servers only through `crates/bloom/src/live/`, never on the UI thread.
- Every page sits on artwork, cards are `Card`, and only Home, title pages and the pages after
  playback carry a hero.

## Ownership map

Each area has one owner. Read its doc before changing it.

- **External mpv process/IPC**: `bloom-mpv`, `process.rs` (`docs/playback.md`). No call waits for
  mpv. Preserve graceful quit/escalation, queued replacement playback, bounded IPC
  deadlines/queues, and per-user/per-instance private endpoints. Stream addresses and headers never
  go on a command line.
- **Playback backend selection**: `bloom-mpv`, `factory.rs` (`docs/playback.md`). Windows always
  embeds libmpv (`win-libmpv`). Linux defaults to `external-mpv-ipc`; embedded libmpv is opt-in
  there and falls back to it.
- **Playback policy**: `bloom-policy` (`docs/playback.md`). Language, track, HDR, version,
  completion, audio and autoplay decisions stay pure: no I/O. `bloom-player` carries them out.
- **Display/HDR**: `bloom-mpv`, `display/` (`docs/linux-hdr.md`). A newer call replaces the running
  one; external display commands keep deadlines and bounded output. HDR is applied before refresh at
  startup and restored before refresh.
- **Audio output**: policy in `bloom-policy`, endpoints in `bloom-mpv`, `audio.rs`
  (`docs/audio.md`). Provider decode claims stay independent of encoded output support. Selectors
  list only the active mpv driver's endpoints. A missing saved device resolves to `auto` without
  being overwritten. Only WASAPI gets exclusive access; every other driver keeps
  `audio-exclusive=no`.
- **HTTP**: `bloom-http` (`docs/services.md`). Bounded attempt and unauthorized-recovery deadlines.
  Retries are chosen by operation semantics: safe reads (including read-only `POST` queries) are
  idempotent, mutations default to never, replayable mutations need a stable idempotency mechanism.
  The attempt limit includes the first attempt. Provider parsing stays outside the transport;
  network, HTTP, and provider error fields stay separate.
- **Providers**: `bloom-jellyfin`, `bloom-silo` (`docs/provider-architecture.md`,
  `docs/canonical-models.md`). Wire JSON stays inside them and request handling in `bloom-services`;
  everything else uses `bloom-models`. Providers own playback lifecycle and report serialization.
  Jellyfin requests use only non-obsolete operations and parameters from the pinned OpenAPI contract
  (`docs/provider-compatibility.md`). Only movie and series libraries exist in the app: every other
  type is dropped where views enter, and search goes around them. Collections are a browse view over
  movie and series titles (a library's Collections view, the detail pages' "Part of" shelf), never a
  library kind, so Jellyfin `boxsets` views stay out.
- **Image cache**: `bloom-images` (`docs/images.md`). Identical identity-and-size requests share one
  load. Cache identities never hold credentials or signed URLs.
- **Updates**: `bloom-updates` (`docs/updates.md`). Manifests stay Ed25519-signed,
  HTTPS/origin-restricted, and size/deadline-bounded. Installer bytes are hashed incrementally and
  finalized atomically before any Windows elevation.
- **Bloom profiles (spaces in the UI)**: `bloom-profiles` (`docs/profiles.md`). One live session;
  switching never deletes credentials, and merged items route to their owning connection before
  details, playback, or writes. Merge logic stays out of the UI; a space's member id never enters a
  `MediaRef` or a cache.

## Windows embedded playback guardrail

With `win-libmpv` mpv draws into a child window (`--wid`), which covers whatever the app's own window
draws there. Playback controls, and any app overlay that must show during playback (for example the
paused screensaver), need a transparent top-level window over it.

Changes to `crates/bloom-mpv/src/windows.rs`, `crates/bloom-mpv/src/windows/` or the player overlay in
`crates/bloom/src/screens/player.rs` need manual runtime validation: controls visible above video,
and no video move/clip across show/hide, resize, minimize/restore, maximize, and fullscreen.

## Conventions

- Rust as `docs/rewrite/ARCHITECTURE.md` describes: typed models, small modules, comments that
  say why. `bloom` forbids `unsafe`; other crates use it for platform calls only.
- Commits follow Conventional Commits (`docs/conventional-commits.md`).
- Update the relevant `docs/` page in the same change. A new major component
  gets its own page plus a line below. Edit this file only for architecture or
  global-policy changes.

## Docs

- Building, packaging, CI, Windows MSVC → `docs/build.md`,
  `docs/WINDOWS-BUILD.md`, `docs/WINDOWS-README.md`
- mpv, playback, reporting → `docs/playback.md`; Dolby Vision/FEL and mpv pins
  → `docs/dolby-vision.md`
- HDR and refresh rate per Linux desktop → `docs/linux-hdr.md`
- Server and local seek previews → `docs/seek-previews.md`
- Audio metadata, output policy, device selection → `docs/audio.md`
- Service registration and init order → `docs/services.md`
- Settings and `ConfigManager` properties → `docs/config.md`
- Server connections, credentials, adapters → `docs/provider-architecture.md`;
  Jellyfin/Silo contract pins → `docs/provider-compatibility.md`
- Canonical media/artwork/playback models → `docs/canonical-models.md`
- Finding servers on the local network (mDNS, Jellyfin broadcast) →
  `docs/server-discovery.md`
- Bloom profiles (spaces), merged reads, routing → `docs/profiles.md`
- View models and loading/error state → `docs/viewmodels.md`
- Page anatomy, heroes, shelves, cards, adding a screen → `docs/style-guide.md`
- Theme tokens, navigation bar, shared components → `docs/theme.md`; scaling math and
  ultrawide layout → `docs/responsive.md`
- Keyboard/controller bindings → `docs/input-bindings.md`
- Accessibility roles and names → `CONTRIBUTING.md`
- Home hero → `docs/hero-banner.md`; screensaver → `docs/screensaver.md`
- Rounded images and the `ImageCacheProvider` path → `docs/images.md`
- Silo poster badges (card overlays) → `docs/poster-badges.md`
- Intro/recap/credits segments → `docs/media-segments.md`
- Media requests (Seerr, Silo) and Discover → `docs/seerr.md`
- Updater, manifests, key rotation → `docs/updates.md`
- Credential storage, keyring troubleshooting → `docs/SECURITY.md`
- Release validation ledger → `docs/manual-validation.md`
