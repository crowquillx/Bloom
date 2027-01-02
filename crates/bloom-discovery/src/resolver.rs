use std::collections::{BTreeMap, HashMap, HashSet};
use std::net::IpAddr;

use crate::dns::{
    CLASS_IN, Message, Name, Question, Record, RecordData, TYPE_A, TYPE_AAAA, TYPE_SRV, TYPE_TXT, is_direct_child,
    name_key, names_equal, txt_attributes,
};
use crate::is_usable_address;

const MAX_INSTANCES: usize = 32;
const MAX_ADDRESSES_PER_HOST: usize = 8;

/// One service instance with everything needed to connect.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ServiceInstance {
    /// The first label of the instance's name.
    pub label: String,
    pub host: Name,
    pub port: u16,
    pub txt: BTreeMap<Vec<u8>, Vec<u8>>,
    /// IPv4 first: every LAN routes it, while a global IPv6 address may not be reachable from here.
    pub addresses: Vec<IpAddr>,
}

/// Assembles mDNS responses into resolved instances of one service type.
///
/// Records may arrive in any section of any message. A goodbye (TTL 0) withdraws one. A flushing A
/// or AAAA set replaces the host's earlier addresses of that family. Nothing expires by itself,
/// because a search is short, but sizes are bounded so that a noisy link cannot grow it.
pub struct DnsSdResolver { service: Name, instances: Vec<Instance>, addresses: HashMap<Name, Vec<IpAddr>> }

struct Instance { name: Name, target: Option<(Name, u16)>, txt: Option<BTreeMap<Vec<u8>, Vec<u8>>> }

impl DnsSdResolver {
    pub fn new(service: Name) -> Self { Self { service, instances: Vec::new(), addresses: HashMap::new() } }

    pub fn service(&self) -> &Name { &self.service }

    pub fn absorb(&mut self, message: &Message) {
        if !message.is_response() { return; }
        let records: Vec<&Record> = message.records().filter(|record| record.class == CLASS_IN).collect();
        // Instances first, then what describes them, then addresses, so that one response that
        // carries everything resolves in one pass.
        for record in &records {
            let RecordData::Ptr(target) = &record.data else { continue };
            if !names_equal(&record.name, &self.service) || !is_direct_child(target, &self.service) { continue; }
            let known = self.instances.iter().position(|instance| names_equal(&instance.name, target));
            match (known, record.ttl) {
                (Some(at), 0) => { self.instances.remove(at); }
                (None, 1..) if self.instances.len() < MAX_INSTANCES => {
                    self.instances.push(Instance { name: target.clone(), target: None, txt: None });
                }
                _ => {}
            }
        }
        for record in &records {
            let Some(instance) = self.instances.iter_mut().find(|instance| names_equal(&instance.name, &record.name)) else { continue };
            match &record.data {
                RecordData::Srv { port, target, .. } => {
                    instance.target = (record.ttl != 0 && !target.is_empty()).then(|| (target.clone(), *port));
                }
                RecordData::Txt(strings) => instance.txt = (record.ttl != 0).then(|| txt_attributes(strings)),
                _ => {}
            }
        }
        // Without this, an SRV target that keeps changing would grow the cache.
        let hosts: HashSet<Name> = self.instances.iter().filter_map(|instance| Some(name_key(&instance.target.as_ref()?.0))).collect();
        self.addresses.retain(|host, _| hosts.contains(host));

        let mut flushed = HashSet::new();
        for record in &records {
            let address: IpAddr = match record.data {
                RecordData::A(address) => address.into(),
                RecordData::Aaaa(address) => address.into(),
                _ => continue,
            };
            let host = name_key(&record.name);
            if !hosts.contains(&host) { continue; }
            let known = self.addresses.entry(host.clone()).or_default();
            // A flush covers its own name and type only (RFC 6762 §10.2).
            if record.cache_flush && flushed.insert((host, address.is_ipv4())) {
                known.retain(|old| old.is_ipv4() != address.is_ipv4());
            }
            if record.ttl == 0 {
                known.retain(|old| *old != address);
            } else if is_usable_address(address) && !known.contains(&address) && known.len() < MAX_ADDRESSES_PER_HOST {
                known.push(address);
            }
        }
    }

    fn addresses_of(&self, host: &Name) -> &[IpAddr] { self.addresses.get(&name_key(host)).map_or(&[], Vec::as_slice) }

    /// Instances with SRV, TXT and a usable address, in the order they were found.
    pub fn resolved(&self) -> Vec<ServiceInstance> {
        self.instances.iter().filter_map(|instance| {
            let ((host, port), txt) = (instance.target.clone()?, instance.txt.clone()?);
            let mut addresses = self.addresses_of(&host).to_vec();
            if port == 0 || addresses.is_empty() { return None; }
            addresses.sort_by_key(IpAddr::is_ipv6);
            let label = String::from_utf8_lossy(&instance.name[0]).into_owned();
            Some(ServiceInstance { label, host, port, txt, addresses })
        }).collect()
    }

    /// Questions for instances that lack SRV or TXT, or whose host has no address yet.
    pub fn missing_questions(&self) -> Vec<Question> {
        let (mut questions, mut asked) = (Vec::new(), HashSet::new());
        for instance in &self.instances {
            if instance.target.is_none() { questions.push(Question::new(instance.name.clone(), TYPE_SRV)); }
            if instance.txt.is_none() { questions.push(Question::new(instance.name.clone(), TYPE_TXT)); }
            let Some((host, _)) = &instance.target else { continue };
            if self.addresses_of(host).is_empty() && asked.insert(name_key(host)) {
                questions.push(Question::new(host.clone(), TYPE_A));
                questions.push(Question::new(host.clone(), TYPE_AAAA));
            }
        }
        questions
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::dns::{FLAG_AUTHORITATIVE, FLAG_RESPONSE, name_from_dotted};

    pub const SILO_ID: &str = "3f2a9d5e-6b1c-4c7e-9a0d-2f4b8c1e7a35";

    pub fn service() -> Name { name_from_dotted("_silo._tcp.local") }
    pub fn host() -> Name { name_from_dotted("silo-3f2a9d5e-a1b2c3.local") }
    pub fn instance(label: &str) -> Name { [vec![label.as_bytes().to_vec()], service()].concat() }

    fn ptr(label: &str, ttl: u32) -> Record {
        Record { name: service(), class: CLASS_IN, cache_flush: false, ttl, data: RecordData::Ptr(instance(label)) }
    }

    fn srv(label: &str, target: Name) -> Record {
        let data = RecordData::Srv { priority: 0, weight: 0, port: 8080, target };
        Record { name: instance(label), class: CLASS_IN, cache_flush: true, ttl: 4500, data }
    }

    fn txt(label: &str) -> Record {
        let data = RecordData::Txt(vec![b"v=1".to_vec(), format!("id={SILO_ID}").into_bytes()]);
        Record { name: instance(label), class: CLASS_IN, cache_flush: true, ttl: 4500, data }
    }

    fn address(address: &str) -> Record {
        Record { name: host(), class: CLASS_IN, cache_flush: true, ttl: 120, data: RecordData::address(address.parse().unwrap()) }
    }

    fn response(answers: Vec<Record>) -> Message { Message { flags: FLAG_RESPONSE, answers, ..Message::default() } }

    pub fn silo_response() -> Message {
        Message {
            flags: FLAG_RESPONSE | FLAG_AUTHORITATIVE,
            answers: vec![ptr("Den Silo", 4500)],
            additionals: vec![srv("Den Silo", host()), txt("Den Silo"), address("fe80::1"), address("2001:db8::20"), address("192.168.1.20")],
            ..Message::default()
        }
    }

    fn silo() -> DnsSdResolver {
        let mut resolver = DnsSdResolver::new(service());
        resolver.absorb(&silo_response());
        resolver
    }

    fn addresses(resolver: &DnsSdResolver) -> Vec<String> {
        resolver.resolved()[0].addresses.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn one_response_resolves_without_link_local_addresses() {
        let resolver = silo();
        let found = resolver.resolved();
        assert_eq!(found.len(), 1);
        assert_eq!((found[0].label.as_str(), found[0].port), ("Den Silo", 8080));
        assert_eq!(addresses(&resolver), ["192.168.1.20", "2001:db8::20"]);
    }

    #[test]
    fn it_asks_for_what_is_missing_and_honours_goodbyes() {
        let mut resolver = DnsSdResolver::new(service());
        let kinds = |resolver: &DnsSdResolver| resolver.missing_questions().iter().map(|question| question.kind).collect::<Vec<_>>();
        resolver.absorb(&response(vec![ptr("Den Silo", 4500)]));
        assert!(resolver.resolved().is_empty());
        assert_eq!(kinds(&resolver), [TYPE_SRV, TYPE_TXT]);

        resolver.absorb(&response(vec![srv("Den Silo", host()), txt("Den Silo")]));
        assert_eq!(kinds(&resolver), [TYPE_A, TYPE_AAAA]);
        assert_eq!(resolver.missing_questions()[0].name, host());

        resolver.absorb(&response(vec![address("192.168.1.20")]));
        assert_eq!(resolver.resolved().len(), 1);
        assert!(kinds(&resolver).is_empty());

        // A flushing set replaces the old address of that family.
        resolver.absorb(&response(vec![address("192.168.1.21")]));
        assert_eq!(addresses(&resolver), ["192.168.1.21"]);

        // Queries and other service types are ignored.
        resolver.absorb(&Message { answers: vec![ptr("Other", 4500)], ..Message::default() });
        let printer = Record { name: name_from_dotted("_ipp._tcp.local"), data: RecordData::Ptr(name_from_dotted("Printer._ipp._tcp.local")), ..ptr("", 1) };
        resolver.absorb(&response(vec![printer]));
        assert_eq!(resolver.resolved().len(), 1);
        assert!(kinds(&resolver).is_empty());

        resolver.absorb(&response(vec![ptr("Den Silo", 0)]));
        assert!(resolver.resolved().is_empty());
    }

    #[test]
    fn each_address_family_is_flushed_separately() {
        let mut resolver = silo();
        resolver.absorb(&response(vec![address("192.168.1.30"), address("2001:db8::30")]));
        assert_eq!(addresses(&resolver), ["192.168.1.30", "2001:db8::30"]);
        resolver.absorb(&response(vec![address("192.168.1.40"), address("192.168.1.41")]));
        assert_eq!(addresses(&resolver), ["192.168.1.40", "192.168.1.41", "2001:db8::30"]);
    }

    #[test]
    fn hosts_no_instance_uses_are_dropped() {
        let mut resolver = silo();
        for n in 0..100 {
            let host = name_from_dotted(&format!("moving-{n}.local"));
            let moved = Record { name: host.clone(), ..address(&format!("192.168.2.{}", n + 1)) };
            resolver.absorb(&response(vec![srv("Den Silo", host), moved]));
            assert_eq!(resolver.addresses.len(), 1);
        }
        assert_eq!(addresses(&resolver), ["192.168.2.100"]);
    }

    #[test]
    fn instances_and_addresses_are_bounded() {
        let mut resolver = DnsSdResolver::new(service());
        resolver.absorb(&response((0..MAX_INSTANCES + 10).map(|n| ptr(&format!("S{n}"), 4500)).collect()));
        assert_eq!(resolver.missing_questions().len(), MAX_INSTANCES * 2);
        let mut resolver = silo();
        resolver.absorb(&response((1..=20).map(|n| address(&format!("10.0.0.{n}"))).collect()));
        assert_eq!(addresses(&resolver).len(), MAX_ADDRESSES_PER_HOST);
    }
}
