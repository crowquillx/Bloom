//! A multicast DNS querier for one service type.
//!
//! Silo's responder answers only queries sent from port 5353, and only by multicast, so a querier on
//! another port would hear nothing. This one binds 5353 itself, sharing it with the system's daemon
//! through `SO_REUSEADDR`, and joins the group on every interface. If the port cannot be shared, the
//! browser is unavailable; there is no unicast fallback, because Silo would not answer it.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV6, UdpSocket};
use std::sync::{Arc, Mutex};

use socket2::{Domain, Protocol, SockRef, Socket, Type};

use crate::address::accepts_sender;
use crate::browser::{Listeners, Reported};
use crate::dns::{Question, TYPE_PTR, decode, encode_query, name_from_dotted};
use crate::{DnsSdResolver, Found, LOG, LanServerAdvert, LanServerBrowser, LocalNetwork, ServiceInstance};

const PORT: u16 = 5353;
const GROUP_V4: Ipv4Addr = Ipv4Addr::new(224, 0, 0, 251);
const GROUP_V6: Ipv6Addr = Ipv6Addr::new(0xff02, 0, 0, 0, 0, 0, 0, 0xfb);
/// The longest mDNS packet (RFC 6762 §17).
const MAX_PACKET_BYTES: usize = 9000;
const MAX_QUESTIONS: usize = 16;

/// Reads a provider's advert out of a service instance.
pub type AdvertMapper = fn(&ServiceInstance) -> Option<LanServerAdvert>;

pub struct MdnsBrowser { service: &'static str, mapper: AdvertMapper, running: Option<Running> }

struct Running {
    browse: Arc<Mutex<Browse>>,
    networks: Vec<LocalNetwork>,
    v4: Option<UdpSocket>,
    v6: Option<UdpSocket>,
    _listeners: Listeners,
}

/// What one search has heard so far.
struct Browse { resolver: DnsSdResolver, mapper: AdvertMapper, reported: Reported }

impl Browse {
    fn new(service: &str, mapper: AdvertMapper) -> Self {
        Self { resolver: DnsSdResolver::new(name_from_dotted(service)), mapper, reported: Reported::default() }
    }

    /// Absorbs a packet and returns the adverts it completed.
    fn hear(&mut self, packet: &[u8], sender: Option<IpAddr>) -> Vec<LanServerAdvert> {
        let Some(message) = decode(packet).filter(|message| message.is_response()) else { return Vec::new() };
        self.resolver.absorb(&message);
        let mut found = Vec::new();
        for service in self.resolver.resolved() {
            let Some(mut advert) = (self.mapper)(&service) else { continue };
            advert.origin = String::from_utf8_lossy(&service.host.join(&b'.')).to_lowercase();
            advert.sender = sender;
            if self.reported.is_new(&advert) { found.push(advert); }
        }
        found
    }

    /// Asks for the service, and for what found instances still lack. The answers come by
    /// multicast whatever the question asks for.
    fn query(&self) -> Option<Vec<u8>> {
        let mut questions = vec![Question::new(self.resolver.service().clone(), TYPE_PTR)];
        questions.extend(self.resolver.missing_questions());
        questions.truncate(MAX_QUESTIONS);
        encode_query(questions)
    }
}

impl MdnsBrowser {
    pub fn new(service: &'static str, mapper: AdvertMapper) -> Self { Self { service, mapper, running: None } }

    pub fn silo() -> Self { Self::new(crate::silo::SERVICE_TYPE, crate::silo::advert) }
}

/// One address of a family for every interface that has any.
fn per_interface(networks: &[LocalNetwork], v6: bool) -> Vec<&LocalNetwork> {
    let mut chosen: Vec<&LocalNetwork> = Vec::new();
    for network in networks.iter().filter(|network| network.ip.is_ipv6() == v6) {
        if chosen.iter().all(|other| other.index != network.index) { chosen.push(network); }
    }
    chosen
}

fn open(networks: &[LocalNetwork], v6: bool) -> io::Result<UdpSocket> {
    let (domain, any): (_, SocketAddr) = if v6 { (Domain::IPV6, (Ipv6Addr::UNSPECIFIED, PORT).into()) }
        else { (Domain::IPV4, (Ipv4Addr::UNSPECIFIED, PORT).into()) };
    let socket = Socket::new(domain, Type::DGRAM, Some(Protocol::UDP))?;
    socket.set_reuse_address(true)?;
    if v6 { socket.set_only_v6(true)?; }
    socket.bind(&any.into())?;
    if v6 { socket.set_multicast_hops_v6(255)?; } else { socket.set_multicast_ttl_v4(255)?; }
    let mut joined = false;
    for network in per_interface(networks, v6) {
        let result = match network.ip {
            IpAddr::V4(address) => socket.join_multicast_v4(&GROUP_V4, &address),
            IpAddr::V6(_) => socket.join_multicast_v6(&GROUP_V6, network.index),
        };
        joined |= result.is_ok();
        if let Err(error) = result { log::debug!(target: LOG, "mDNS: cannot join on {}: {error}", network.ip); }
    }
    if !joined { log::debug!(target: LOG, "mDNS: no {} interface joined the group", if v6 { "IPv6" } else { "IPv4" }); }
    Ok(socket.into())
}

impl LanServerBrowser for MdnsBrowser {
    fn start(&mut self, found: Found) -> bool {
        self.stop();
        let networks = LocalNetwork::all();
        if networks.is_empty() {
            log::info!(target: LOG, "mDNS: no network interface to search");
            return false;
        }
        let browse = Arc::new(Mutex::new(Browse::new(self.service, self.mapper)));
        let listeners = Listeners::default();
        let listening = |v6: bool| {
            let socket = open(&networks, v6)
                .inspect_err(|error| log::info!(target: LOG, "mDNS: cannot share UDP {PORT} for {}: {error}", if v6 { "IPv6" } else { "IPv4" }))
                .ok()?;
            let (browse, found, networks) = (browse.clone(), found.clone(), networks.clone());
            listeners.listen(socket.try_clone().ok()?, MAX_PACKET_BYTES, move |packet, sender| {
                // Responses come from port 5353 (RFC 6762 §6). std does not report the hop limit.
                if sender.port() != PORT || !accepts_sender(sender.ip(), None, &networks) { return; }
                let adverts = browse.lock().unwrap().hear(packet, Some(sender.ip().to_canonical()));
                for advert in adverts { found(advert); }
            }).ok()?;
            Some(socket)
        };
        let (v4, v6) = (listening(false), listening(true));
        let available = v4.is_some() || v6.is_some();
        self.running = available.then_some(Running { browse, networks, v4, v6, _listeners: listeners });
        available
    }

    fn query(&mut self) {
        let Some(running) = &self.running else { return };
        let Some(packet) = running.browse.lock().unwrap().query() else { return };
        let ask = |network: &LocalNetwork| match (network.ip, &running.v4, &running.v6) {
            (IpAddr::V4(address), Some(socket), _) => SockRef::from(socket).set_multicast_if_v4(&address)
                .and_then(|()| socket.send_to(&packet, (GROUP_V4, PORT))),
            (IpAddr::V6(_), _, Some(socket)) => SockRef::from(socket).set_multicast_if_v6(network.index)
                .and_then(|()| socket.send_to(&packet, SocketAddrV6::new(GROUP_V6, PORT, 0, network.index))),
            _ => Ok(0),
        };
        for network in [false, true].into_iter().flat_map(|v6| per_interface(&running.networks, v6)) {
            if let Err(error) = ask(network) { log::debug!(target: LOG, "mDNS: cannot ask on {}: {error}", network.ip); }
        }
    }

    fn stop(&mut self) { self.running = None; }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advert::base_url;
    use crate::dns::encode;
    use crate::resolver::tests::{SILO_ID, service, silo_response};

    #[test]
    fn each_silo_server_is_reported_once() {
        let mut browse = Browse::new(crate::silo::SERVICE_TYPE, crate::silo::advert);
        let packet = encode(&silo_response()).unwrap();
        let sender = Some("192.168.1.20".parse().unwrap());
        let found = browse.hear(&packet, sender);
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].server_id.as_str(), base_url(&found[0].urls[0])), (SILO_ID, "http://192.168.1.20:8080"));
        assert_eq!((found[0].origin.as_str(), found[0].sender), ("silo-3f2a9d5e-a1b2c3.local", sender));
        assert!(browse.hear(&packet, sender).is_empty());
        // Neither a query nor garbage reports anything.
        assert!(browse.hear(&encode_query(vec![Question::new(service(), TYPE_PTR)]).unwrap(), None).is_empty());
        assert!(browse.hear(b"junk", None).is_empty());

        let query = decode(&browse.query().unwrap()).unwrap();
        assert!(!query.is_response());
        assert_eq!(query.questions, [Question::new(service(), TYPE_PTR)]);
    }
}
