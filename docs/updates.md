# Updates

`bloom-updates` owns the trust in manifests, the requests to GitHub, the download and check of the
installer, and the Windows launch. `crates/bloom/src/live/updates.rs` connects it to the app, and
the controls are in Settings > About & account.

## Who can install

Every build can check for updates. Only a Windows copy installed by the NSIS installer can install
one itself. For the others Bloom only tells about the new version:

- **Windows, portable**: links to the installer, the portable ZIP and the release page.
- **Windows, Scoop** (the recommended way to install): the status names `scoop update <app>`, and no
  download is offered, so that nobody ends up with a second, unmanaged copy. Bloom knows the Scoop
  layout by `<root>/apps/<app>/<version>/` with Scoop's `install.json` and `manifest.json`.
- **Everything else**: a link to the release page. Manifests list only the Windows files.

`InstallEligibility` (`crates/bloom-updates/src/installer.rs`) says which of these a copy is.

## Channels

- `stable`: the latest tagged release that is not a prerelease.
- `dev`: the rolling `dev-latest` prerelease built from `main`. It is never marked as GitHub's
  latest release and holds only the newest successful build.

Bloom checks at startup only when `updates.auto_check_enabled` is on, once per run and at most every
12 hours; a check that failed counts too. The user can check at any time.

A startup check that finds something shows a dialog, once for each build whatever the answer. It
waits until nothing plays and no menu, dialog or other panel is open.

Only one thing happens at a time: a check, a download, or the hand-over to the installer. A channel
chosen during a check or download is followed when that ends, and is saved without a check when the
installer has started. Changing the channel forgets what the other one offered. `UpdateState`
(`crates/bloom-updates/src/service.rs`) holds all of this under one lock as a phase, the build found
and the last error; the UI turns it into text.

Within a build's own channel, stable compares versions and dev compares build IDs. When the chosen
channel is not the build's own, Bloom offers that channel's build only when its base version is not
older, so a dev build never goes back to an older stable release.

## Signed manifest format

Bloom reads `stable.json` or `dev.json` from the `update-manifests` branch. It rejects unsigned
manifests and every schema but 2. Schema 2 is an envelope around the exact UTF-8 JSON bytes that an
Ed25519 signature covers:

```json
{
  "schema": 2,
  "key_id": "bloom-update-2026-08",
  "payload": "<base64 UTF-8 JSON>",
  "signature": "<base64 64-byte Ed25519 signature>"
}
```

Signing the encoded bytes avoids any question of how two languages would write the same JSON. The
payload holds the channel, version, build ID, release tag, date, notes, the installer and portable
files with their SHA-256, and `rollout`. Bloom refuses a payload with `rollout.enabled` off.
`rollout.minimum_supported_version` is published but not read.

Published manifests repeat the payload's fields, unsigned, at the top level of the envelope. Bloom
0.7 and older reads only those and would otherwise never see an update. Current versions read only
`schema`, `key_id`, `payload` and `signature`, so the copy cannot influence them. Drop it once 0.7
no longer needs a way to a newer build.

CI signs with the private key in `BLOOM_UPDATE_MANIFEST_SIGNING_KEY_B64`. Bloom holds only the public
key, in `TRUSTED_KEYS` (`crates/bloom-updates/src/manifest.rs`).

`scripts/generate-update-manifest.py` writes the manifest. It accepts only HTTPS asset addresses
under `github.com/crowquillx/Bloom/releases/download/`, checks every field, signs the compact,
sorted payload with OpenSSL, and replaces the output file atomically. It needs OpenSSL 3.0 or newer
for `pkeyutl -rawin` with Ed25519.

Development build IDs are `YYYYMMDDhhmmss-<short-sha>`, so they sort by age. Stable notes come from
`RELEASE_NOTES.md`; development notes name the commit and the build.

## Network and storage policy

Manifest reads:

- allow only HTTPS addresses under `raw.githubusercontent.com/crowquillx/Bloom/`;
- check every redirect and follow at most three;
- end after 15 seconds in all, or 10 seconds without data;
- reject envelopes over 1 MiB, payloads over 768 KiB, and answers shorter than their
  `Content-Length`.

Installer downloads:

- start only at Bloom's own GitHub release path;
- follow at most five redirects, only to the listed GitHub hosts for release files;
- end after 10 minutes in all, or 30 seconds without data;
- reject files over 1 GiB and answers cut short;
- are hashed while they are written to a partial file, which gets its final name only when the
  SHA-256 matches the signed manifest;
- remove the partial file on an error, a timeout, or when Bloom quits;
- go to `updates\<channel>\` in Bloom's local data directory
  (`%LOCALAPPDATA%\Bloom\Bloom\updates\<channel>\`), where older downloads are removed first.

GitHub gets a transport of its own, which never holds a media server's session.

File names from the manifest must be plain names, and the install must still be the registered one.
Bloom holds the finished file open, denying writes and deletes, from before the Authenticode check
until `ShellExecuteExW` has started the elevated process, so nobody can swap the file in between.

## Install handoff

Installing needs the uninstall key that the NSIS installer writes (`DisplayName` `Bloom`,
`InstallLocation`, `UninstallString`) to match the running program's directory, and an
`Uninstall.exe` there. The installer writes the key to the 64-bit registry view. Installers before
0.8 wrote it to the 32-bit `WOW6432Node` view, so Bloom reads both, and the current installer removes
the old one.

Bloom runs the verified installer as `/S /RELAUNCH /D=<registered dir>` and quits as soon as the
elevated process has started, even during playback. The installer then:

1. waits up to 60 seconds for `Bloom.exe` to become writable, and otherwise stops with exit code 2
   before it copies anything (a silent NSIS installer would skip locked files and leave a mix of two
   versions);
2. removes the previous version's files as listed in its `bloom-install-manifest.txt` (only Bloom's
   own, never the whole folder; see [Windows build](WINDOWS-BUILD.md#installer)), and installs;
3. with `/RELAUNCH`, starts Bloom through `explorer.exe`, so that it runs as the signed-in user and
   not elevated.

If the installer cannot be started, for example because the user refused elevation, Bloom deletes
the download and keeps running.

## Authenticode

Bloom calls `WinVerifyTrust` before it asks for elevation. A signature that is present but invalid is
refused. Bloom's installers are authenticated by the manifest and its checksum and may be unsigned,
so an unsigned file is accepted by default.

Once there is a code-signing certificate, build with `BLOOM_UPDATE_AUTHENTICODE_PUBLISHER` set to its
exact display name. The installer must then carry a valid signature of that publisher, or it is not
started.

## Key rotation and recovery

A routine rotation keeps an authenticated bridge:

1. Add the new public key and key ID beside the old one in `TRUSTED_KEYS`.
2. Release that build while manifests are still signed with the old key.
3. Once the supported clients have it, switch CI to the new private key and key ID.
4. Keep the old public key for the support window, then remove it in a later release.

Never replace the signing secret and the public key in one release. If the private key is lost or
may be compromised, stop publishing manifests and revoke the Actions secret. Existing clients cannot
safely learn an unrelated key from the compromised channel. Publish a recovery build on the GitHub
releases page, with checksums and provenance from another place, and embed the new public key there
before signed updates start again.

## Tests

`cargo test -p bloom-updates` covers signatures, origins, redirects, limits, cleanup, checksums, the
Scoop layout and the version rules. `tests/scripts/update_manifest_test.py` checks the generator with
OpenSSL and with Bloom's own reader (`crates/bloom-updates/examples/verify_envelope.rs`).

The registry, the installer's wait and the relaunch need a real Windows install: see
[manual validation](manual-validation.md).
