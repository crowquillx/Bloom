//! Jellyfin's UDP discovery and the public read that confirms it.
//!
//! A client broadcasts "Who is JellyfinServer?" to UDP 7359 and each server answers with JSON:
//! `Address`, `Id`, `Name` and `EndpointAddress`. A published `Address` may be unreachable from the
//! LAN, so the address the reply came from is a candidate too.

use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::sync::Mutex;

use serde_json::Value;
use bloom_models::provider::ProviderKind;
use url::Url;

use crate::browser::{Listeners, Reported};
use crate::{Found, LOG, LanServerAdvert, LanServerBrowser, LocalNetwork, ServerIdentity, is_usable_address, is_usable_host};

pub const IDENTITY_PATH: &str = "/System/Info/Public";
pub const PROBE: &[u8] = b"Who is JellyfinServer?";
const DISCOVERY_PORT: u16 = 7359;
/// The port a Jellyfin server serves plain HTTP on unless configured.
const DEFAULT_HTTP_PORT: u16 = 8096;
const MAX_REPLY_BYTES: usize = 4096;
const MAX_CANDIDATE_URLS: usize = 4;

/// An advertised address as a base URL, with the port it named.
struct Advertised { url: Url, port: Option<u16> }

/// A full URL keeps its scheme, host, port and base path. A bare `host[:port]` is plain HTTP on that
/// port or 8096. Hosts that mean this machine are refused.
fn advertised(address: Option<&Value>) -> Option<Advertised> {
    let text = address?.as_str()?.trim();
    let (scheme, rest) = text.split_once("://").unwrap_or(("http", text));
    let mut url = Url::parse(&format!("{scheme}://{rest}")).ok()?;
    if !matches!(url.scheme(), "http" | "https") || !is_usable_host(url.host_str()?)
        || !url.username().is_empty() || url.password().is_some() { return None; }
    // `Url` forgets a port that is the scheme's default, but here it still decides against 8096.
    let authority = rest.split(['/', '?', '#']).next()?;
    let port = authority.rsplit_once(':').and_then(|(_, port)| port.parse().ok());
    if port.is_none() && !text.contains("://") { url.set_port(Some(DEFAULT_HTTP_PORT)).ok()?; }
    let path = url.path().trim_end_matches('/').to_owned();
    url.set_path(&path);
    url.set_query(None);
    url.set_fragment(None);
    Some(Advertised { port, url })
}

/// The advert in one reply, unless it is not the expected JSON, has no id, or names no usable
/// address.
pub fn advert(reply: &[u8], sender: IpAddr) -> Option<LanServerAdvert> {
    if reply.len() > MAX_REPLY_BYTES { return None; }
    let info: Value = serde_json::from_slice(reply).ok()?;
    let ServerIdentity { server_id, .. } = identity(&info)?;
    let sender = sender.to_canonical();
    let published = advertised(info.get("Address"));
    let endpoint = advertised(info.get("EndpointAddress"));
    // The sender's address, under the advertised path. It gets the advertised port only when that
    // is plain HTTP, since an HTTPS port does not serve HTTP.
    let source = matches!(sender, IpAddr::V4(_)).then_some(sender).filter(|sender| is_usable_address(*sender)).and_then(|sender| {
        let port = published.as_ref().filter(|address| address.url.scheme() == "http").and_then(|address| address.port);
        let mut url = Url::parse(&format!("http://{sender}:{}", port.unwrap_or(DEFAULT_HTTP_PORT))).ok()?;
        if let Some(published) = &published { url.set_path(published.url.path()); }
        Some(url)
    });
    let mut urls: Vec<Url> = Vec::new();
    for url in published.map(|address| address.url).into_iter().chain(endpoint.map(|address| address.url)).chain(source) {
        if urls.len() < MAX_CANDIDATE_URLS && !urls.contains(&url) { urls.push(url); }
    }
    if urls.is_empty() { return None; }
    let name = info.get("Name").and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    Some(LanServerAdvert { provider: ProviderKind::Jellyfin, server_id, name, urls, origin: sender.to_string(), sender: Some(sender) })
}

/// `GetPublicSystemInfo`.
pub fn identity(wire: &Value) -> Option<ServerIdentity> {
    let text = |key: &str| wire.get(key).and_then(Value::as_str).unwrap_or_default().trim().to_owned();
    Some(ServerIdentity { server_id: text("Id"), server_name: text("ServerName") }).filter(|identity| !identity.server_id.is_empty())
}

/// Broadcasts the probe from an ephemeral port and reads the unicast replies. Jellyfin listens on
/// IPv4 only.
pub struct JellyfinBrowser { targets: fn() -> Vec<SocketAddr>, port: u16, running: Option<(UdpSocket, Listeners)> }

impl JellyfinBrowser {
    pub fn new() -> Self { Self { targets: broadcast_targets, port: DISCOVERY_PORT, running: None } }

    fn open(&self, found: Found) -> std::io::Result<(UdpSocket, Listeners)> {
        let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
        socket.set_broadcast(true)?;
        let (listeners, reported, port) = (Listeners::default(), Mutex::new(Reported::default()), self.port);
        // One byte more than allowed, so that a longer reply is noticed and refused.
        listeners.listen(socket.try_clone()?, MAX_REPLY_BYTES + 1, move |reply, sender| {
            if sender.port() != port { return; }
            let Some(advert) = advert(reply, sender.ip()) else { return };
            if reported.lock().unwrap().is_new(&advert) { found(advert); }
        })?;
        Ok((socket, listeners))
    }
}

impl Default for JellyfinBrowser {
    fn default() -> Self { Self::new() }
}

/// The limited broadcast address leaves only through the default route on some systems, so each
/// interface's own is asked too.
fn broadcast_targets() -> Vec<SocketAddr> {
    let mut targets = vec![Ipv4Addr::BROADCAST];
    for broadcast in LocalNetwork::all().into_iter().filter_map(|network| network.broadcast) {
        if !targets.contains(&broadcast) { targets.push(broadcast); }
    }
    targets.into_iter().map(|target| SocketAddr::from((target, DISCOVERY_PORT))).collect()
}

impl LanServerBrowser for JellyfinBrowser {
    fn start(&mut self, found: Found) -> bool {
        self.stop();
        self.running = self.open(found)
            .inspect_err(|error| log::info!(target: LOG, "Jellyfin discovery: cannot open a UDP socket: {error}"))
            .ok();
        self.running.is_some()
    }

    fn query(&mut self) {
        let Some((socket, _)) = &self.running else { return };
        for target in (self.targets)() {
            if let Err(error) = socket.send_to(PROBE, target) {
                log::debug!(target: LOG, "Jellyfin discovery: cannot ask {target}: {error}");
            }
        }
    }

    fn stop(&mut self) { self.running = None; }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advert::base_url;
    use serde_json::json;
    use std::sync::{Arc, mpsc};
    use std::time::Duration;

    fn urls(reply: &str, sender: &str) -> Option<Vec<String>> {
        let found = advert(reply.as_bytes(), sender.parse().unwrap())?;
        Some(found.urls.iter().map(|url| base_url(url).to_owned()).collect())
    }

    #[test]
    fn a_reply_adds_the_senders_address() {
        // A real reply: the published address has no scheme or port and is unreachable from the LAN.
        let reply = r#"{"Address":"192.168.0.85","Id":"7e607e18f5c94adbbb4dd290e67afe43","Name":"tanime","EndpointAddress":null}"#;
        let found = advert(reply.as_bytes(), "192.168.40.181".parse().unwrap()).unwrap();
        assert_eq!((found.provider, found.server_id.as_str(), found.name.as_str()),
            (ProviderKind::Jellyfin, "7e607e18f5c94adbbb4dd290e67afe43", "tanime"));
        assert_eq!(urls(reply, "192.168.40.181").unwrap(), ["http://192.168.0.85:8096", "http://192.168.40.181:8096"]);
    }

    #[test]
    fn scheme_port_and_base_path_are_kept() {
        let from = |address: &str, sender: &str| urls(&json!({ "Address": address, "Id": "abc", "Name": "Den" }).to_string(), sender).unwrap();
        assert_eq!(from("http://192.168.1.5:8920/jellyfin/", "::ffff:192.168.1.5"), ["http://192.168.1.5:8920/jellyfin"]);
        assert_eq!(from("https://media.example.com", "192.168.1.5"), ["https://media.example.com", "http://192.168.1.5:8096"]);
        // The fallback keeps an HTTPS address's base path; only the port becomes the plain one.
        assert_eq!(from("https://media.example.com:8920/jellyfin/", "192.168.1.5"),
            ["https://media.example.com:8920/jellyfin", "http://192.168.1.5:8096/jellyfin"]);
        // A named port 80 is not the same as none.
        assert_eq!(from("192.168.1.5:80", "192.168.1.5"), ["http://192.168.1.5"]);
        assert_eq!(from("http://media.lan:80", "192.168.1.5"), ["http://media.lan", "http://192.168.1.5"]);
        assert_eq!(from("http://media.lan", "192.168.1.5"), ["http://media.lan", "http://192.168.1.5:8096"]);
        let both = r#"{"Id":"abc","Address":"media.lan","EndpointAddress":"10.0.0.2:9000"}"#;
        assert_eq!(urls(both, "192.168.1.5").unwrap(), ["http://media.lan:8096", "http://10.0.0.2:9000", "http://192.168.1.5:8096"]);
    }

    #[test]
    fn malformed_replies_are_rejected() {
        let long = format!("{}{}", " ".repeat(5000), r#"{"Id":"a"}"#);
        for reply in ["not json", "[]", r#"{"Address":"http://a:1","Name":"x"}"#, r#"{"Id":"  ","Address":"http://a:1"}"#, &long] {
            assert_eq!(urls(reply, "192.168.1.5"), None, "{}", reply.trim());
        }
        // No usable address at all.
        assert_eq!(urls(r#"{"Id":"a","Address":"ftp://x"}"#, "127.0.0.1"), None);
    }

    #[test]
    fn hosts_that_mean_this_machine_are_refused() {
        for address in ["localhost", "http://LOCALHOST:8096", "http://admin.localhost:9000", "http://127.0.0.1:8096", "127.0.0.1:2375",
            "http://[::1]:8096", "http://[::ffff:127.0.0.1]:8096", "http://0.0.0.0:8096", "0.0.0.0", "http://[::]:8096",
            // Other spellings of 127.0.0.1.
            "http://127.1:8096", "http://2130706433:8096", "http://user@192.168.1.9"] {
            let reply = json!({ "Id": "abc", "Address": address, "EndpointAddress": address }).to_string();
            assert_eq!(urls(&reply, "192.168.1.5").unwrap(), ["http://192.168.1.5:8096"], "{address}");
        }
        let reply = r#"{"Id":"abc","Address":"http://localhost:8096"}"#;
        assert_eq!(urls(reply, "127.0.0.1"), None);
        assert_eq!(urls(reply, "0.0.0.0"), None);
    }

    #[test]
    fn the_same_reply_is_reported_once() {
        let reply = br#"{"Address":"http://192.168.1.5:8096","Id":"abc","Name":"Den"}"#;
        let mut reported = Reported::default();
        let first = advert(reply, "192.168.1.5".parse().unwrap()).unwrap();
        assert_eq!((first.origin.as_str(), first.sender), ("192.168.1.5", Some("192.168.1.5".parse().unwrap())));
        assert!(reported.is_new(&first));
        assert!(!reported.is_new(&advert(reply, "::ffff:192.168.1.5".parse().unwrap()).unwrap()));
    }

    #[test]
    fn the_identity_read_is_mapped() {
        let found = identity(&json!({ "Id": "abc", "ServerName": "Den" })).unwrap();
        assert_eq!((found.server_id.as_str(), found.server_name.as_str()), ("abc", "Den"));
        assert_eq!(identity(&json!({ "ServerName": "Den" })), None);
    }

    #[test]
    fn the_browser_asks_and_listens_until_stopped() {
        static SERVER: std::sync::OnceLock<SocketAddr> = std::sync::OnceLock::new();
        let server = UdpSocket::bind("127.0.0.1:0").unwrap();
        server.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        let address = *SERVER.get_or_init(|| server.local_addr().unwrap());
        let mut browser = JellyfinBrowser { targets: || vec![*SERVER.get().unwrap()], port: address.port(), running: None };
        let (tx, rx) = mpsc::channel();
        browser.query(); // Does nothing before the start.
        assert!(browser.start(Arc::new(move |advert| tx.send(advert).unwrap())));
        browser.query();
        let mut probe = [0; 64];
        let (size, client) = server.recv_from(&mut probe).unwrap();
        assert_eq!(&probe[..size], PROBE);
        let reply = br#"{"Address":"http://192.168.1.5:8096","Id":"abc","Name":"Den"}"#;
        // A stranger's reply does not count.
        UdpSocket::bind("127.0.0.1:0").unwrap().send_to(&reply.to_vec().to_ascii_uppercase(), client).unwrap();
        for _ in 0..2 { server.send_to(reply, client).unwrap(); }
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap().server_id, "abc");
        browser.stop();
        // The callback goes away with the listener, and nothing else was reported.
        assert_eq!(rx.recv_timeout(Duration::from_secs(5)), Err(mpsc::RecvTimeoutError::Disconnected));
    }
}
