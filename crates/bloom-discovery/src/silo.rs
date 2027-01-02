//! Silo's local-network advert and the public reads that confirm it.
//!
//! Every API process advertises `_silo._tcp` over multicast DNS. The SRV port speaks plain HTTP and
//! the TXT record carries `v=1` and `id=<server_id>`.

use std::net::SocketAddr;

use serde_json::Value;
use bloom_models::provider::ProviderKind;
use url::Url;

use crate::{LanServerAdvert, ServerIdentity, ServiceInstance, is_usable_address};

pub const SERVICE_TYPE: &str = "_silo._tcp.local";
pub const IDENTITY_PATH: &str = "/api/v2/system/identity";
pub const BRANDING_PATH: &str = "/api/v2/theme/branding";
const MAX_CANDIDATE_URLS: usize = 4;

/// The advert of a resolved instance, unless its TXT record is not version 1 or names no server, or
/// it has no usable address. The browser fills in who sent it.
pub fn advert(service: &ServiceInstance) -> Option<LanServerAdvert> {
    let text = |key: &str| Some(String::from_utf8_lossy(service.txt.get(key.as_bytes())?).trim().to_owned());
    // `v` changes only when an existing key changes meaning. New keys come without a bump.
    if service.txt.get(&b"v"[..]).is_none_or(|version| version != b"1") || service.port == 0 { return None; }
    let server_id = text("id").filter(|id| !id.is_empty())?;
    let mut urls: Vec<Url> = Vec::new();
    // Only resolved addresses become URLs, never the host name, so a "localhost" target cannot
    // reach this machine by name.
    for address in service.addresses.iter().filter(|address| is_usable_address(**address)) {
        let Ok(url) = Url::parse(&format!("http://{}", SocketAddr::new(*address, service.port))) else { continue };
        if urls.len() < MAX_CANDIDATE_URLS && !urls.contains(&url) { urls.push(url); }
    }
    if urls.is_empty() { return None; }
    let name = service.label.trim().to_owned();
    Some(LanServerAdvert { provider: ProviderKind::Silo, server_id, name, urls, origin: String::new(), sender: None })
}

/// `getServerIdentity`. It carries no name; that comes from [`branding_name`].
pub fn identity(wire: &Value) -> Option<ServerIdentity> {
    let server_id = wire.get("server_id")?.as_str()?.trim();
    (!server_id.is_empty()).then(|| ServerIdentity { server_id: server_id.into(), server_name: String::new() })
}

/// `getBranding`: the server's name, or empty.
pub fn branding_name(wire: &Value) -> String {
    wire.get("server_name").and_then(Value::as_str).unwrap_or_default().trim().to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn service(txt: &[(&str, &str)], addresses: &[&str]) -> ServiceInstance {
        ServiceInstance {
            label: " Den ".into(), host: Vec::new(), port: 8080,
            txt: txt.iter().map(|(key, value)| (key.as_bytes().to_vec(), value.as_bytes().to_vec())).collect(),
            addresses: addresses.iter().map(|address| address.parse().unwrap()).collect(),
        }
    }

    #[test]
    fn an_advert_needs_version_one_an_id_and_an_address() {
        let addresses = ["192.168.1.20", "fe80::1", "2001:db8::20"];
        let found = advert(&service(&[("v", "1"), ("id", "abc")], &addresses)).unwrap();
        assert_eq!((found.provider, found.server_id.as_str(), found.name.as_str()), (ProviderKind::Silo, "abc", "Den"));
        let urls: Vec<&str> = found.urls.iter().map(crate::advert::base_url).collect();
        assert_eq!(urls, ["http://192.168.1.20:8080", "http://[2001:db8::20]:8080"]);

        assert_eq!(advert(&service(&[("v", "2"), ("id", "x")], &addresses)), None);
        assert_eq!(advert(&service(&[("v", "1")], &addresses)), None);
        assert_eq!(advert(&service(&[("v", "1"), ("id", " ")], &addresses)), None);
        assert_eq!(advert(&service(&[("v", "1"), ("id", "x")], &["fe80::1"])), None);
        assert_eq!(advert(&service(&[("v", "1"), ("id", "x")], &["127.0.0.1", "::1", "::ffff:127.0.0.1", "0.0.0.0", "::"])), None);
    }

    #[test]
    fn the_identity_reads_are_mapped() {
        assert_eq!(identity(&json!({ "server_id": "abc" })).unwrap().server_id, "abc");
        assert_eq!(identity(&json!({ "server_id": "" })), None);
        assert_eq!(identity(&json!([])), None);
        assert_eq!(branding_name(&json!({ "server_name": " Den " })), "Den");
        assert_eq!(branding_name(&json!({})), "");
    }
}
