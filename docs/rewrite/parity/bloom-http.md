# Parity: bloom-http

C++ reference: `src/network/HttpTransport.*`. Rust paths are under `crates/bloom-http`. Error, retry
policy and request types that providers share live in `bloom-models`; `src/convert.rs` bridges them.

| Behaviour | Status | Rust |
|---|---|---|
| Requests through a replaceable client, with a scripted fake (feature `testing`) | done | `src/client.rs`, `src/testing.rs` |
| Retry by operation: `Never`, `Idempotent`, `ReplayableWithIdempotencyMechanism`; `max_attempts` counts the first | done | `src/transport.rs` |
| Backoff with jitter, `Retry-After` in seconds or as a date, both capped at `max_delay` | done | `src/retry.rs` |
| Retryable statuses (408, 429, 500, 502, 503, 504) and network failures | done | `src/error.rs`, `bloom_models::error` |
| Attempt deadline (30 s), optional idle deadline, expired idempotent attempts retried | done | `src/transport.rs`, `src/net.rs` |
| 401: policies ignore, expire, deferred expiry; one retry after a renewal | done | `src/transport.rs` |
| Concurrent 401s share one renewal, which has its own deadline (15 s) | done | `src/transport.rs` |
| Unavailable renewal keeps the session; rejected renewal ends it | done | `src/transport.rs` |
| A changed renewal handler abandons the running renewal | done | `src/transport.rs` |
| Cancel one request or all, without a late answer | done | `src/cancel.rs`, `src/transport.rs` |
| Network, HTTP and provider error fields apart; Jellyfin envelope and `problem+json` | done | `src/error.rs` |
| Error bodies kept up to 64 KiB, answers bounded per request (after decompression) | done | `src/transport.rs`, `src/client.rs` |
| `ETag` and `Last-Modified` validators, 304 as an answer | done | `src/request.rs` |
| Redirects: at most 50, never from HTTPS to HTTP, credentials stay on their origin, a body that would be sent again to another one is refused (new), manual mode | done | `src/client.rs` |
| Proxies only from `http_proxy`, `https_proxy` and `no_proxy`; loopback is never proxied | done; SOCKS proxies are ignored with a warning | `src/client.rs` |
| Addresses of one host tried side by side, names remembered for a minute | done | `src/net.rs` |
| TLS verified against the system's certificates | done, unverified: only a failing handshake was tested, no real HTTPS server | `src/client.rs` |
| Tokens redacted in URLs, headers, `Debug` and logs | done; one redactor covers both providers in place of `setUrlRedactor` | `src/redact.rs` |
| HTTP/2 | missing: ureq speaks HTTP/1.1 only. Qt negotiated HTTP/2 where a server offered it | |
| Qt's default `Accept-Language` and `Mozilla/5.0` user agent | not kept: Bloom sends `Bloom/<version>` | `src/client.rs` |
| Windows | unverified: `ring` needs `lib.exe`, which is missing here. The sources type-check for MSVC with `ring` replaced by a stand-in | |

## Tests

| C++ | Status | Rust |
|---|---|---|
| `ProviderTransportTest`, `transport*`, `retryAfterIsBounded`, `cancellationIsNotClassifiedAsTransient` | done | `tests/transport.rs`, `src/retry.rs`, `src/error.rs` |
| `ProviderTransportTest`, `jellyfin*` | not here: they belong to `bloom-jellyfin` | |
| Sockets, redirects, proxies, compression, deadlines on loopback (new) | done | `tests/client.rs` |
