# Server discovery on the local network

"Find your server", the first step of adding one, lists the Jellyfin and Silo servers on the local
network, so that somebody with a gamepad can pick one instead of typing an address. Choosing a
server fills in its address and kind; from there everything goes as if the address had been typed:
the address is checked, the server's kind is detected again, and every sign-in rule stays the same.
An address can always be typed.

Everything found is a hint. Any host can send an advertisement, so a server is listed only after its
own public identity, read at the address found, names the advertised server id. The id is never a
credential: it groups addresses and authorizes nothing (Silo's
[server identity](https://github.com/Silo-Server/silo-server/blob/a103c2c885f20ea1b11160c233d04994a0884014/docs/architecture/server-identity.md)).

## Components

The crate is `bloom-discovery`. It needs no session and no provider capability, because it runs
before any server is chosen.

| Piece | Role |
| --- | --- |
| `ServerDiscovery` (`service.rs`) | Lifetime, timing and the list, as `DiscoveryState`. |
| `Search` (`search.rs`) | Which adverts get checked and which servers get listed. No I/O. |
| `MdnsBrowser` (`mdns.rs`) | The multicast DNS querier, below. |
| `DnsSdResolver` (`resolver.rs`) | Puts answers together into service instances (PTR → SRV + TXT → A/AAAA), follows goodbyes and cache flushes, asks for what is missing. Keeps at most 32 instances and 8 addresses for each host. |
| `dns.rs` | The DNS wire format. A malformed packet is refused whole: cut short, names too long, pointers that do not point strictly backwards or chain past 32, more than 256 entries. |
| `JellyfinBrowser` (`jellyfin.rs`), `silo.rs` | What each provider's advert and identity look like. |
| `PublicIdentityValidator` (`validator.rs`) | Confirms a candidate. |

`crates/bloom/src/live/account.rs` turns the search on and off;
`crates/bloom/src/screens/onboarding.rs` shows the list.

## Lifetime

The search runs only while the address step is on screen. Each activation is one bounded search:

- Bloom asks at 0, 1, 3, 7 and 15 seconds (the spacing of RFC 6762 §5.2) and closes its sockets
  after 20 seconds. Checks already running may finish. "Search again" starts a new search.
- Leaving the step ends the search at once, cancels running checks and clears the list. A late
  answer from an earlier search is ignored. The threads that read the sockets notice within 200 ms.
- Sockets and checks have threads of their own; the UI only reads the list.
- With `--test-mode` nothing is searched and no socket is opened.

## Silo: DNS-SD over multicast DNS

Silo advertises each API process as `_silo._tcp.local` with TXT `v=1` and `id=<server_id>`, and an
SRV port that speaks plain HTTP
([Silo server discovery](https://github.com/Silo-Server/silo-server/blob/a103c2c885f20ea1b11160c233d04994a0884014/docs/architecture/server-discovery.md)).
An instance whose TXT `v` is not `1`, or without an `id`, is skipped. Candidates are
`http://<address>:<port>` for each A and AAAA address, IPv4 first. The SRV host name never becomes an
address. Link-local IPv6 does not either: it needs a zone, which an address for a server cannot
carry reliably, and Silo never advertises one.

### Addresses that point at this machine

An advert is the sender's claim, and checking it is a request Bloom makes, though one without
credentials. So no candidate may point at Bloom's own machine. `is_usable_address` and
`is_usable_host` (`address.rs`) refuse loopback (also IPv4-mapped), unspecified and IPv6 link-local
addresses, and the names `localhost` and `*.localhost`. A Jellyfin reply that names such a host keeps
only the address it came from.

### Why a querier of our own, sharing UDP 5353

Silo's responder ignores any packet whose source port is not 5353, and answers only by multicast, so
a querier on another port hears nothing. Bloom binds UDP 5353 with `SO_REUSEADDR`, joins 224.0.0.251
and ff02::fb on every interface that is up and not loopback or point-to-point, and reads Silo's
multicast answers.

- **Linux**: avahi and systemd-resolved bind 5353 with `SO_REUSEADDR` too, so all of them receive
  the group's packets. While Bloom's socket is open, a unicast packet to 5353 may reach Bloom instead
  of the daemon; Bloom asks for multicast answers, so this is rare and short.
- **Windows**: the DNS Client service holds 5353 without exclusive use. Windows Firewall may ask to
  allow Bloom on private networks the first time.
- Bloom reads only packets sent from port 5353 by a link-local IPv6 address or an address inside one
  of its own subnets. A responder on the same link but in another subnet is not read: RFC 6762 §11
  would allow it by its IP hop limit, which Rust's standard library does not report.
- If 5353 cannot be shared, Bloom logs it under `bloom.discovery` and lists no Silo servers.
  Jellyfin servers and typed addresses are not affected. There is no unicast fallback, because Silo
  would not answer it.

Our own socket needs no daemon and is the same code everywhere, which is why Bloom does not use
avahi over D-Bus or `DnsServiceBrowse`. If a host turns up where 5353 cannot be shared, a platform
browser behind `LanServerBrowser` is the thing to add.

## Jellyfin: UDP broadcast

Bloom sends `Who is JellyfinServer?` from a free port to UDP 7359, at 255.255.255.255 and at each
IPv4 interface's broadcast address. Jellyfin answers the sender with JSON: `Address`, `Id`, `Name`,
`EndpointAddress` (unless its *Enable auto discovery* is off). Replies must come from port 7359 and
be at most 4 KiB. Candidates, in order:

1. `Address`: a full `http` or `https` address keeps its scheme, port and base path; a bare
   `host[:port]` becomes `http://host:port`, with port 8096 when there is none.
2. `EndpointAddress`, read the same way.
3. The address the reply came from, under the advertised base path: on the advertised port when
   `Address` is plain HTTP, else on 8096, because an HTTPS port does not serve HTTP. A published
   `Address` can be out of reach on the local network while the sender is not.

## Validation and dedupe

Bloom reads each candidate's public identity: Silo `GET /api/v2/system/identity`, Jellyfin
`GET /System/Info/Public`. The answer must name the advertised id. A Silo server is then labelled from
`GET /api/v2/theme/branding`, or by its advertised name when that read fails; Jellyfin's label is
its `ServerName`. These reads carry no credentials, follow no redirect, are made once with a 3 second
deadline, and take at most 64 KiB.

Entries are keyed by provider, server id and origin: the DNS-SD host name for Silo, the sender's
address for Jellyfin. The first address of an origin that confirms is listed and that origin's other
candidates are dropped. The same id from another origin is an entry of its own, so a host that copies
a server's id cannot take over that server's card; the card shows the address to tell them apart.

An address is checked once for each server id and search. A search lists at most 16 servers and checks
at most 64 addresses, 4 at a time, and one sender can queue at most 8, so a single host cannot use up
everything.

A card says "Signed in before" when a saved connection has the same provider, server id and host. The
id alone would only be the advertiser's claim.

## Not covered

- A saved connection keeps the one address that was chosen; Bloom does not switch to another one of
  the same server.
- Overlay networks (Tailscale short names) and servers outside the local network.
- Silo's Jellyfin compatibility listener does not answer the Jellyfin probe. Native Silo is found
  through DNS-SD.

## Tests

`cargo test -p bloom-discovery` covers the wire format, the resolver, both adverts, the validator
against a local HTTP server, and the search with stand-in browsers. Finding real servers on a real
network is [manual validation](manual-validation.md).
