use std::net::{IpAddr, Ipv6Addr};

use url::{Host, Url};

use super::ProviderKind;

/// A server a local-network advertisement offered. Every field is the sender's claim: Bloom lists
/// the server only after its public identity read answers the same `server_id`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LanServerAdvert {
    pub provider_kind: ProviderKind,
    pub server_id: String,
    /// Shown when the identity read carries no name.
    pub name: String,
    /// Candidate base URLs, most preferred first.
    pub urls: Vec<Url>,
    /// Who made the claim: the DNS-SD host name, or the address a Jellyfin reply came from. URLs
    /// of one origin are one server entry; the same ID confirmed from another is listed apart.
    pub origin: String,
    /// The address of the datagram, so discovery can cap what one sender queues.
    pub sender: Option<IpAddr>,
}

/// The public identity a provider reports at a candidate address.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProviderServerIdentity {
    pub server_id: String,
    pub server_name: String,
}

/// Whether an address can be a discovered server's: not loopback, unspecified or IPv6 link-local
/// (a URL cannot carry its scope). A loopback claim would point Bloom's identity read at a service
/// on this machine.
pub fn is_usable_lan_address(address: IpAddr) -> bool {
    match address.to_canonical() {
        IpAddr::V4(v4) => !v4.is_loopback() && !v4.is_unspecified(),
        IpAddr::V6(v6) => !v6.is_loopback() && !v6.is_unspecified() && !v6.is_unicast_link_local(),
    }
}

/// Whether an advertised URL's host can be a discovered server: a usable address, or any name but
/// `localhost` and `*.localhost`.
pub fn is_usable_lan_host(host: &str) -> bool {
    let name = host.trim();
    let bare = name
        .strip_prefix('[')
        .and_then(|rest| rest.strip_suffix(']'))
        .unwrap_or(name);
    let without_scope = bare.split('%').next().unwrap_or_default();
    if let Ok(v6) = without_scope.parse::<Ipv6Addr>() {
        return is_usable_lan_address(v6.into());
    }
    // The URL host parser also reads the short IPv4 forms (127.1, 0x7f000001) that connect to
    // loopback.
    match Host::parse(bare) {
        Ok(Host::Ipv4(v4)) => is_usable_lan_address(v4.into()),
        Ok(Host::Ipv6(v6)) => is_usable_lan_address(v6.into()),
        Ok(Host::Domain(domain)) => {
            let domain = domain.trim_end_matches('.').to_lowercase();
            !domain.is_empty() && domain != "localhost" && !domain.ends_with(".localhost")
        }
        Err(_) => false,
    }
}
