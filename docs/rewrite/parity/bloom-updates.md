# Parity: bloom-updates

C++ reference: `src/updates`. Rust paths are under `crates/bloom-updates/src`.

| Behaviour | Status | Rust |
|---|---|---|
| Schema 2 envelope, Ed25519 over the exact payload, same key id and key; unsigned copies ignored | done; checked against `scripts/generate-update-manifest.py` and OpenSSL | `manifest.rs` |
| Payload rules: channel, required fields, checksums, asset origin, rollout switch | done; `minimum_supported_version` is not kept, nothing read it | `manifest.rs` |
| Manifest origin, asset origin, redirect hosts, climbing paths refused | done | `policy.rs` |
| Manifest fetch: 3 redirects, 15 s, 10 s idle, 1 MiB, truncation refused | done, unverified: never read from GitHub | `source.rs`, `download.rs` |
| Installer download: 5 redirects, 10 min, 30 s idle, 1 GiB, truncation refused | done, unverified: never read from GitHub | `installer.rs`, `download.rs` |
| Hash while writing, commit by rename after the checksum matches, no partial file left | done | `installer.rs` |
| Old downloads removed first | done, in `<local data>/Bloom/Bloom/updates/<channel>`, where Qt put them; `docs/updates.md` names a shorter path | `installer.rs` |
| Stable compares versions, dev compares build ids, switching never downgrades | done | `version.rs` |
| Startup check: opt-in, once per run, every 12 hours, popup unless playing or dismissed | done | `service.rs` |
| Settings `updates.channel`, `auto_check_enabled`, `last_check_at`, `skipped_update_version` | done, through `bloom_config::Config` | `service.rs` |
| Manual check, progress, errors | done; one `Phase` at a time, so a check and a download exclude each other. The texts are the UI's (`bloom`, `live/updates.rs`) | `service.rs`, `UpdateState` |
| Channel change, deferred while checking | done; also deferred while downloading (new). The build on offer always belongs to `UpdateState::channel` | `service.rs` |
| Opening the release page and asset links, quitting after the launch | done: the app implements `UpdateHost` | `service.rs` |
| Partial file removed when Bloom quits | done: the app must call `Updates::cancel`, after which nothing else starts; a leftover goes with the next download | `service.rs` |
| Scoop installs are notify-only | done | `installer.rs` |
| Windows: registered install in both registry views, `WinVerifyTrust`, publisher check, locked file, elevated launch with `/S /RELAUNCH /D=` | done, unverified: type-checked for MSVC, never run | `windows.rs` |
| Build metadata: `BLOOM_BUILD_CHANNEL`, `BLOOM_BUILD_ID`, `BLOOM_UPDATE_MANIFEST_BASE_URL`, `BLOOM_UPDATE_AUTHENTICODE_PUBLISHER` | done, as environment variables at compile time instead of CMake options; the release scripts must set them | `build.rs` |

## Tests

| C++ | Status | Rust |
|---|---|---|
| `UpdateServiceTest`: signatures, payload, policy | done | `manifest.rs`, `policy.rs` |
| `UpdateServiceTest`: `manifestFetch_*`, `installerDownload_*` | done, on loopback and with the scripted client | `source.rs`, `installer.rs` |
| `UpdateServiceTest`: `manifestFetch_rejectsUnknownChannel` | not needed: `UpdateChannel` has no such value | |
| `UpdateServiceTest`: `destroyedNetworkManagers_failCleanly`, `manifestFetch_callbackCanDestroyProvider` | not needed: Qt object lifetime | |
| `UpdateServiceTest`: checks, popup, throttle, channel switch, Scoop | done; plus checks, downloads and channel changes that meet | `service.rs`, `version.rs`, `installer.rs` |
| `tests/scripts/update_manifest_test.py` verifier (`--verify-update-envelope`) | done | `examples/verify_envelope.rs` |
