# Providers and connections

Bloom speaks to two kinds of server, Jellyfin and Silo. Everything that differs between them is in
one crate each, behind a common trait. The rest of Bloom works with canonical models and with
connections. [Provider compatibility](provider-compatibility.md) says which server operations are
used and which versions they are checked against.

## Who does what

| Crate | Part |
| --- | --- |
| `bloom-models` | The trait `ProviderAdapter` and the types around it (`crates/bloom-models/src/provider/`) |
| `bloom-jellyfin`, `bloom-silo` | Build requests and read answers. No I/O, no state of a session. |
| `bloom-services` | Sign-in, sessions, sending, caching, and what follows from an answer |

`ProviderAdapter` bundles an authenticator, a request factory, a catalog provider and a playback
provider, and the functions that map wire JSON to canonical models.

Rules:

- **Wire JSON stays in the provider crates and in the request handling of `bloom-services`.** No
  screen knows a server's field names.
- `bloom-services` names a provider crate only to construct it
  (`crates/bloom-services/src/providers.rs`) and for a few of Jellyfin's own request builders. A
  detail it needs, such as "did the server refuse this time zone", is a method of the adapter.
- Only the request factory writes authorization headers.
- A `ProviderCatalogOperation` says what is read and carries exactly the values that needs. A
  provider refuses one it does not have with `UnsupportedOperation`. In logs an operation appears by
  `name()`, as its `Debug` output holds titles and search terms.
- Each operation has a `ProviderCatalogRetrySafety`. Only reads are repeated
  ([HTTP](services.md#http)).
- `ProviderCapability` says what Bloom's code can do with that kind of server. What this server and
  this profile allow comes from the server's own documents and is asked at run time. A failed read
  of such a document is tried again after 5 minutes.

### Adding an operation

1. Add it to `ProviderCatalogOperation` or to `PlaybackProvider`.
2. Build the request and read the answer in both provider crates, or refuse it.
3. Add a `ProviderCapability` if screens have to know beforehand.
4. Add the blocking method to `Library` or `Playback` in `bloom-services`.
5. Check Jellyfin requests against its pinned contract
   (`crates/bloom-jellyfin/tests/jellyfin/contract.rs`) and Silo's against its own
   (`crates/bloom-silo/tests/contract.rs`).

## Server connections

A `ServerConnection` is one server, one account and one profile on it. The settings keep them under
`settings.connections`, with the ID of the active one:

```json
{
  "id": "8ecb86b8-8cec-4c69-929f-ac4cbb0e76a1",
  "provider": "jellyfin",
  "protocol_mode": "native",
  "base_url": "https://media.example.test",
  "server_id": "",
  "server_name": "",
  "account_id": "user-id",
  "profile_id": "user-id",
  "username": "alice",
  "display_name": "Alice",
  "capabilities": {},
  "credential_reference": "connection:8ecb86b8-8cec-4c69-929f-ac4cbb0e76a1"
}
```

**No token, password, PIN or signed address is ever part of a connection.**

The `id` is Bloom's own. Everything a server names, from titles to preferences, is used together
with it, as two servers may use the same names. Signing in to the same account again finds the same
connection.

Several connections are grouped into [spaces](profiles.md).

### Preferences of a connection

Settings that mention a server's libraries or series are under
`settings.connection_state.scopes.<connection ID>`. They stay when the account is removed. What was
set while no server was active waits under `_pending` and goes to the next one that becomes active;
what that one already has wins.

## Credentials

Tokens are in the system's credential store, under the service `Bloom/Connections` and the account
`<credential_reference>/<access-token|refresh-token|profile-token>`. Neither name tells the server
or user. See [security](SECURITY.md).

`crates/bloom-services/src/auth/vault.rs` writes them in order on a thread of its own. A write that
fails is tried again with the next one. A Jellyfin sign-in from before there were connections is
moved here; the old entry goes only when the new one has been read back.

## Sessions

`Auth` in `crates/bloom-services/src/auth/` owns the connections and a session for each that is in
use. One of them is the live session, which screens call the account.

- `LibraryService::of` and `PlaybackService::of` give access to a connection by its ID, `active` to
  the live one. The handle belongs to that session. When the session ends or its profile changes,
  the handle answers `ServiceError::SessionChanged` and never speaks for somebody else. A renewed
  token does not end a handle.
- What a session learned from the server, such as cursors and capability documents, goes with it.

### Renewal

A sign-in that the server refuses is renewed once, and all who wait share the result. Renewals have
a transport of their own, so a switch of the account cannot cut one off: the server may already have
retired the old token. New tokens are saved in any case.

Only an answer of 400, 401 or 403 is a refusal. A server that is down, or a captive portal that
answers in its place, ends nothing and signs nobody out.

If the live session is refused for good, Bloom asks to sign in again: at once, or after playback if
the request came from the player.

At the start, only a 401 deletes the saved sign-in. After anything else it stays, and the sign-in
page says what went wrong and can try again.

## Signing in

`crates/bloom-services/src/auth/sign_in.rs`:

1. An address without a scheme is tried with HTTPS. HTTP follows only when HTTPS gets no HTTP answer
   at all. **A scheme that was typed is never weakened.**
2. Silo is recognised by its health, readiness and system information. Everything else is taken for
   Jellyfin. Silo's Jellyfin-compatible listener is a Jellyfin server to Bloom and does not turn
   into a native one.
3. Bloom asks what the server offers: password, a code, or Jellyfin's Quick Connect. Without an
   answer the password form is shown.
4. After the sign-in, a server with profiles asks for one, and for its PIN if it has one.

The connection is saved only when all of this is done. Leaving in between keeps nothing.

A sign-in with a code is watched by `crates/bloom-services/src/auth/device_sign_in.rs`. The secret
part of the code is only in memory, and a code that is given up is withdrawn where the server can.
The rules are in [Sign in with a code](provider-compatibility.md#sign-in-with-a-code) and [Jellyfin
Quick Connect](provider-compatibility.md#jellyfin-quick-connect).

While the address is asked for, servers on the local network are listed ([server
discovery](server-discovery.md)). Choosing one is the same as typing its address.

Signing out asks the server to end the session, without waiting for it, and deletes the credentials.

### Devices

The devices page lists sign-ins on Silo, and devices on Jellyfin. Jellyfin lets only administrators
remove other devices, so Bloom offers it only to them. Its own device is ended by signing out.

## Silo's rules

- IDs are opaque text. A title's `content_id` and a file's `file_id` are different things: the first
  is the title in a `MediaRef`, the second a version to play.
- Signed addresses are opaque and expire. Read the owner again; never edit an address.
- Do not conclude from a version number what a server can do. Ask its capability documents.
- An operation that wants `If-Match` needs a fresh read first. After a 412, read again and decide
  anew; do not send the same thing once more.

## Tests

`crates/bloom-services/tests/` tries sign-in, saved sign-ins, connections, devices and the library
against stand-in servers. The provider crates test their requests and mapping alone. The tests in
`live.rs` need a real server and are described in [provider
compatibility](provider-compatibility.md).
