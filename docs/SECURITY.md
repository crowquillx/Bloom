# Security

## Credential storage

Bloom keeps the access, refresh and profile tokens of every server connection in the platform's own
secure storage:

- **Linux**: the desktop's Secret Service (GNOME Keyring or KWallet), reached over D-Bus. Bloom
  needs no libsecret, neither to build nor to run. A locked keyring is unlocked when Bloom needs it,
  so the desktop may ask for its password.
- **Windows**: Credential Manager.

`app.json` holds only what describes a connection: provider, protocol mode, server address, account
and profile IDs, names, capabilities and an opaque credential reference. No token of a server
connection is ever written to it.

Two other secrets **are** in `app.json` as plain text: the MDBList and Seerr API keys. Bloom creates
the file so that only its owner can read it, but don't publish it.

## Storage schema

`CredentialStore` (`crates/bloom-config/src/security/credentials.rs`) owns the names; the platform
code is beside it.

- **Service**: `Bloom/Connections`
- **Account**: `<credential_reference>/<kind>`, with the kinds `access-token`, `refresh-token` and
  `profile-token`

The credential reference, `connection:<connection ID>`, is opaque: no address, no name. On Linux
entries have the schema `com.github.bloom.Credentials`. On Windows the target is
`Bloom:<service>:<account>`.

## Logins of older versions

Early Jellyfin versions used the service `Bloom/Jellyfin` with the account
`<server_url>|<username>|<device_id>`, and before that a token in `app.json`. Bloom moves such a
login when it restores the session: it writes the new entry, reads it back, and only then removes
the old one. A keyring entry wins over a token in the file. When the keyring cannot be read or
written, nothing is deleted and the move is tried again at the next start.

The Flatpak of the old app kept its logins in a file of its own inside the sandbox. Bloom does not
read that file, so Flatpak users of the old app sign in once more.

## When a saved sign-in is deleted

Tokens are expensive to lose on a TV, so Bloom deletes them only when it has to:

- The user signs out or removes the account.
- The server itself refuses them with a `401` that cannot be renewed.

Everything else keeps them and shows why: an unreachable server, a `403`, an unreadable answer (a
captive portal, for example), or an answer for another account. A renewal the server never answered
is tried again later. Choosing another server type, or backing out of the profiles, forgets only a
sign-in that was never completed. Switching to another connection or space never deletes anything.

Credentials are written on a background thread, in order
(`crates/bloom-services/src/auth/vault.rs`). A change the keyring refuses is tried again with the
next change and when Bloom quits. If that fails too, the log says so, and the old entry stays until
you remove it by hand.

## Signing out

Signing out is local first: it removes all credentials of that connection, and a matching
`Bloom/Jellyfin` entry, and does not wait for the server. Other connections keep theirs.

In the background Bloom also asks the server to end the session (Silo `POST /api/v2/auth/logout`,
Jellyfin `POST /Sessions/Logout`), with one attempt of 5 seconds. If a Silo access token expired
while Bloom was idle, it is renewed once for this request only and the new tokens are not stored.
The logout is skipped when the server already refused the session.

Removing an account that is not loaded sends no logout. Its server session lives until it expires or
is revoked there.

## Sign in with a code

With a Silo device code or Jellyfin Quick Connect, no password is typed on the TV. The code Bloom
polls with stays in memory (`crates/bloom-services/src/auth/device_sign_in.rs`) and never reaches
the log or the settings. Silo's travels only in request bodies. Jellyfin's is a query parameter of
the status read, which is redacted in logs. The short code and link on the screen are not secrets by
themselves and are not saved.

Backing out withdraws a live Silo code on the server. Jellyfin has no way to withdraw one: Bloom
stops polling and the server forgets the request after ten minutes. Approved tokens are stored
exactly like those of a password sign-in.

## What requests and logs may hold

- Tokens and account headers go only to the connection's own origin. Artwork and stream addresses on
  another host get none.
- Silo and Jellyfin requests are logged with their tokens, signatures and secrets redacted
  (`crates/bloom-silo/src/request.rs`, `crates/bloom-jellyfin/src/request.rs`).
- Signed media and artwork addresses are opaque. They are not saved in the settings, and cache keys
  never contain them.
- Stream addresses and headers never go on a command line, since other users of the computer can
  read those. External mpv gets them over its private endpoint, the seek preview helper over stdin.
- Native Silo and its Jellyfin compatibility listener are separate connections. Bloom never retries
  a refused native request on a Jellyfin route.

## Troubleshooting

### Linux: sign-in is lost at every start

Bloom has no keyring to store it in, or the keyring stayed locked. The log then has lines that begin
with `Secret Service:`. A desktop session normally unlocks the keyring at login; a kiosk session
with automatic login usually does not.

1. Check that something answers as a Secret Service: `busctl --user status org.freedesktop.secrets`
2. Install GNOME Keyring or KWallet if nothing does, and start it with the session.
3. Unlock it. In Seahorse ("Passwords and Keys"), right-click the Login keyring and choose Unlock.
   For a machine that logs in by itself, the keyring needs an empty password, which leaves its
   entries readable to anyone with access to the disk.

### Silo sign-in or profiles fail

- Check that the address is the native listener: `GET /api/v2/system/info` answers with `api_major:
  2`. A `404` usually means the address belongs to the compatibility listener.
- A profile with a PIN needs a successful `POST /api/v2/profiles/{id}/verify-pin` before anything
  can be read as that profile.
- If the session was revoked, sign in again. Bloom does not fall back to other routes.
- Never put tokens or signed addresses in a bug report.

### Looking at or removing stored credentials

- **Linux**: in Seahorse, open Passwords, then Login, and search for `Bloom/Connections`.
- **Windows**: Control Panel > Credential Manager > Windows Credentials, entries that begin with
  `Bloom:Bloom/Connections:`.

"Sign out" in Settings removes the entries of the active connection. Deleting an entry by hand is
safe: Bloom asks for that sign-in again.

## For developers

Tests use neither the keyring nor the real configuration directory: `CredentialStore` takes any
implementation of the `SecretStore` trait. There is no switch that stores tokens elsewhere.
