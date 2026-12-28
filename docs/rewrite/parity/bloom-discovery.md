# Parity: bloom-discovery

C++ reference: `src/network/discovery`, `src/providers/LanServerAdvert.h`,
`src/providers/{silo,jellyfin}/*LanDiscovery.*`. Rust paths are under `crates/bloom-discovery/src`.

| Behaviour | Status | Rust |
|---|---|---|
| DNS messages: names with compression, PTR, SRV, TXT, A, AAAA; malformed packets rejected whole | done | `dns.rs` |
| DNS-SD resolver: goodbyes, cache flush per family, follow-up questions, bounds | done | `resolver.rs` |
| mDNS querier on shared UDP 5353, IPv4 and IPv6, on every usable interface | done, unverified: no live search with a Silo server or beside a system mDNS daemon | `mdns.rs` |
| Only packets from this link are read | partial: link-local and same-subnet senders only. std does not report the hop limit, so a sender on another subnet with a hop limit of 255 is not read | `address.rs`, `mdns.rs` |
| Jellyfin broadcast, reply rules and candidate order | done, unverified: tested on loopback, not with a Jellyfin server or a real broadcast | `jellyfin.rs` |
| Silo advert (`v=1`, `id`) | done | `silo.rs` |
| Addresses and hosts of this machine refused | done | `address.rs` |
| Candidate confirmed by the provider's public identity read, then Silo's branding name | done, unverified: no live server | `validator.rs` |
| No credentials, no redirect, one attempt, 3 s, 64 KiB | done | `validator.rs` |
| Dedupe by provider, id and origin; first confirmed address wins | done | `search.rs` |
| Limits: 16 servers, 64 candidates, 8 per sender, 4 checks at once | done | `search.rs` |
| `saved` mark by provider, id and host | done: the app passes the saved connections as a closure | `search.rs`, `service.rs` |
| Queries at 0, 1, 3, 7, 15 s; sockets close after 20 s; checks still running finish | done | `service.rs` |
| `active`, `available`, `searching`, `servers`, `refresh` | done | `service.rs`, `DiscoveryState` |
| Deactivating closes sockets, cancels checks, clears the list, ignores late answers | done; a listener thread may hold its socket up to 200 ms longer | `service.rs`, `browser.rs` |
| Inert in `--test-mode` | done: the app must build `ServerDiscovery::inert` | `service.rs` |
| "Found on your network" row | belongs to `bloom` | |
| Windows | unverified: blocked by `ring`, as for `bloom-http`. The sources type-check for MSVC | |

## Tests

| C++ | Status | Rust |
|---|---|---|
| `ServerDiscoveryTest`: DNS codec, resolver, adverts, address rules, browsers | done | tests in `dns.rs`, `resolver.rs`, `silo.rs`, `jellyfin.rs`, `address.rs`, `mdns.rs` |
| `ServerDiscoveryTest`: `validator*`, `providersMapTheirIdentityReads` | done with the scripted client | `validator.rs`, `silo.rs`, `jellyfin.rs` |
| `ServerDiscoveryTest`: service cases | done | `search.rs`, `service.rs` |
