use std::net::{IpAddr, Ipv4Addr};

/// Whether a discovered server can live at `address`: not loopback, unspecified or IPv6 link-local
/// (a URL cannot carry its zone). IPv4-mapped addresses are judged as IPv4.
///
/// An advert is the sender's claim, so a loopback address would point Bloom's identity read at a
/// service on this machine.
pub fn is_usable_address(address: IpAddr) -> bool {
    let address = address.to_canonical();
    !address.is_loopback() && !address.is_unspecified() && !is_link_local_v6(address)
}

fn is_link_local_v6(address: IpAddr) -> bool {
    matches!(address, IpAddr::V6(address) if address.is_unicast_link_local())
}

/// Whether the host of an advertised URL can be a discovered server. A name can be anything except
/// `localhost` and what is under it.
pub fn is_usable_host(host: &str) -> bool {
    let host = host.trim();
    let bare = host.strip_prefix('[').and_then(|host| host.strip_suffix(']')).unwrap_or(host);
    if let Ok(address) = bare.parse() { return is_usable_address(address); }
    let name = bare.trim_end_matches('.').to_ascii_lowercase();
    !name.is_empty() && name != "localhost" && !name.ends_with(".localhost")
}

/// One address of a network interface that reaches other hosts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LocalNetwork {
    pub ip: IpAddr,
    pub prefix: u8,
    pub broadcast: Option<Ipv4Addr>,
    /// The interface's index, which IPv6 multicast needs.
    pub index: u32,
}

impl LocalNetwork {
    /// Addresses of interfaces that are up, leaving out loopback and point-to-point links such as
    /// VPN tunnels, which carry no broadcast or multicast.
    pub(crate) fn all() -> Vec<Self> {
        use if_addrs::{IfAddr, IfOperStatus as Status};
        let interfaces = if_addrs::get_if_addrs().unwrap_or_else(|error| {
            log::info!(target: crate::LOG, "Cannot list network interfaces: {error}");
            Vec::new()
        });
        interfaces.into_iter()
            .filter(|interface| !interface.is_loopback() && !interface.is_p2p()
                && !matches!(interface.oper_status, Status::Down | Status::NotPresent | Status::LowerLayerDown))
            .map(|interface| {
                let (prefix, broadcast) = match &interface.addr {
                    IfAddr::V4(address) => (address.prefixlen, address.broadcast),
                    IfAddr::V6(address) => (address.prefixlen, None),
                };
                Self { ip: interface.ip(), prefix, broadcast, index: interface.index.unwrap_or(0) }
            })
            .collect()
    }

    fn contains(&self, address: IpAddr) -> bool {
        let (ours, theirs, bits) = match (self.ip, address) {
            (IpAddr::V4(ours), IpAddr::V4(theirs)) => (u32::from(ours).into(), u32::from(theirs).into(), 32),
            (IpAddr::V6(ours), IpAddr::V6(theirs)) => (u128::from(ours), u128::from(theirs), 128),
            _ => return false,
        };
        (1..=bits).contains(&self.prefix) && (ours ^ theirs) >> (bits - self.prefix) == 0
    }
}

/// Whether a multicast packet is from this link: its hop limit is still 255 (RFC 6762 §11), its
/// sender is IPv6 link-local, or its sender is in one of `networks`. Silo's responder sends with a
/// TTL of 1, so a lower hop limit alone does not reject a neighbour. `None` where the platform does
/// not report the hop limit.
pub(crate) fn accepts_sender(sender: IpAddr, hop_limit: Option<u8>, networks: &[LocalNetwork]) -> bool {
    let sender = sender.to_canonical();
    hop_limit == Some(255) || is_link_local_v6(sender) || networks.iter().any(|network| network.contains(sender))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn this_machine_is_refused() {
        for host in ["localhost", "LocalHost", "localhost.", "media.localhost", "A.B.LOCALHOST", "127.0.0.1", "127.1.2.3",
            "::1", "[::1]", "::ffff:127.0.0.1", "0.0.0.0", "::", "[::]", "::ffff:0.0.0.0", "fe80::1", ""] {
            assert!(!is_usable_host(host), "{host}");
        }
        for host in ["192.168.1.5", "10.0.0.2", "169.254.3.4", "2001:db8::20", "[2001:db8::20]", "::ffff:192.168.1.5",
            "media.example.com", "silo.local", "localhost-nas", "mylocalhost.lan"] {
            assert!(is_usable_host(host), "{host}");
        }
    }

    #[test]
    fn only_senders_on_this_link_are_heard() {
        let network = |ip: &str, prefix| LocalNetwork { ip: ip.parse().unwrap(), prefix, broadcast: None, index: 1 };
        let local = [network("192.168.1.10", 24), network("2001:db8:1::10", 64)];
        let accepts = |sender: &str, hops| accepts_sender(sender.parse().unwrap(), hops, &local);
        // On a local subnet, whatever the hop limit.
        assert!(accepts("192.168.1.20", Some(1)));
        assert!(accepts("192.168.1.20", None));
        assert!(accepts("::ffff:192.168.1.20", None));
        assert!(accepts("2001:db8:1::20", Some(64)));
        assert!(accepts("fe80::1", None));
        // Elsewhere, only a packet no router has touched.
        assert!(!accepts("10.9.8.7", Some(1)));
        assert!(!accepts("10.9.8.7", None));
        assert!(!accepts("2001:db8:2::20", Some(254)));
        assert!(accepts("10.9.8.7", Some(255)));
        assert!(!accepts_sender("10.9.8.7".parse().unwrap(), None, &[network("10.0.0.1", 0)]));
    }
}
