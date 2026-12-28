use std::collections::{HashMap, HashSet, VecDeque};
use std::net::IpAddr;

use bloom_models::provider::ProviderKind;
use url::Url;

use crate::advert::base_url;
use crate::{LanServerAdvert, ServerIdentity};

const MAX_SERVERS: usize = 16;
const MAX_CANDIDATES: usize = 64;
const MAX_CANDIDATES_PER_SENDER: usize = 8;
const MAX_CHECKS_AT_ONCE: usize = 4;

/// A confirmed server.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DiscoveredServer {
    /// Provider, server id and origin; unique within a search.
    pub key: String,
    pub name: String,
    /// The base URL to sign in to.
    pub url: String,
    /// Host and port, for display.
    pub address: String,
    pub provider: ProviderKind,
    /// Whether a saved connection has this provider, server id and host.
    pub saved: bool,
}

/// A connection the user already has.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SavedServer { pub provider: ProviderKind, pub server_id: String, pub base_url: String }

/// An address to check.
#[derive(Clone, Debug)]
pub(crate) struct Candidate { pub provider: ProviderKind, pub server_id: String, pub url: Url, name: String, key: String }

/// Decides which adverts of one search get checked and which servers get listed. No I/O.
///
/// Entries are keyed by provider, server id and origin. Several addresses from one origin are one
/// server, at the address that confirmed first. The same id from another origin is its own entry,
/// so a host that copies a server's id cannot take over that server's card.
#[derive(Default)]
pub(crate) struct Search {
    queue: VecDeque<Candidate>,
    /// Server and URL pairs queued before. An address is checked once per server, whoever sent it.
    tried: HashSet<(ProviderKind, String, Url)>,
    queued_by: HashMap<Option<IpAddr>, usize>,
    listed: HashSet<String>,
    checking: usize,
}

impl Search {
    pub fn announce(&mut self, advert: LanServerAdvert) {
        let LanServerAdvert { provider, server_id, name, urls, origin, sender } = advert;
        let key = format!("{}:{server_id}\n{origin}", provider.as_str());
        if server_id.is_empty() || self.listed.contains(&key) { return; }
        let queued = self.queued_by.entry(sender).or_default();
        for url in urls {
            // One sender cannot use up the whole budget.
            if self.tried.len() >= MAX_CANDIDATES || *queued >= MAX_CANDIDATES_PER_SENDER { break; }
            if !self.tried.insert((provider, server_id.clone(), url.clone())) { continue; }
            *queued += 1;
            self.queue.push_back(Candidate { provider, server_id: server_id.clone(), url, name: name.clone(), key: key.clone() });
        }
    }

    /// The candidates to check now. Each must come back through [`Search::finish`].
    pub fn start_checks(&mut self) -> Vec<Candidate> {
        if self.listed.len() >= MAX_SERVERS { self.queue.clear(); }
        let free = MAX_CHECKS_AT_ONCE.saturating_sub(self.checking).min(self.queue.len());
        self.checking += free;
        self.queue.drain(..free).collect()
    }

    /// Takes the outcome of a check and returns the server to list, if it adds one.
    pub fn finish(&mut self, candidate: Candidate, identity: Option<ServerIdentity>, saved: &[SavedServer]) -> Option<DiscoveredServer> {
        self.checking = self.checking.saturating_sub(1);
        let Candidate { provider, server_id, url, name, key } = candidate;
        let Some(identity) = identity else {
            log::debug!(target: crate::LOG, "Dropped a candidate that did not confirm its identity: {url}");
            return None;
        };
        if self.listed.len() >= MAX_SERVERS || !self.listed.insert(key.clone()) { return None; }
        self.queue.retain(|queued| queued.key != key);
        log::info!(target: crate::LOG, "Found {} server at {url}", provider.as_str());
        let host = url.host_str().unwrap_or_default();
        // The id alone is the advertiser's claim, so the host must match too.
        let saved = saved.iter().any(|saved| saved.provider == provider && saved.server_id == server_id
            && Url::parse(&saved.base_url).is_ok_and(|saved| saved.host_str() == url.host_str()));
        let name = [identity.server_name.as_str(), &name, host].into_iter().find(|name| !name.is_empty()).unwrap_or_default().to_owned();
        Some(DiscoveredServer { name, url: base_url(&url).to_owned(), address: url.authority().to_owned(), provider, saved, key })
    }

    pub fn is_busy(&self) -> bool { self.checking > 0 || !self.queue.is_empty() }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    pub fn advert(provider: ProviderKind, id: &str, name: &str, urls: &[&str], origin: &str) -> LanServerAdvert {
        LanServerAdvert {
            provider, server_id: id.into(), name: name.into(), origin: origin.into(), sender: origin.parse().ok(),
            urls: urls.iter().map(|url| Url::parse(url).unwrap()).collect(),
        }
    }

    /// A search whose running checks are finished by hand.
    #[derive(Default)]
    struct Fixture { search: Search, running: Vec<Candidate>, servers: Vec<DiscoveredServer>, saved: Vec<SavedServer> }

    impl Fixture {
        fn announce(&mut self, advert: LanServerAdvert) {
            self.search.announce(advert);
            self.running.extend(self.search.start_checks());
        }

        fn finish(&mut self, url: &str, name: Option<&str>) {
            let at = self.running.iter().position(|candidate| base_url(&candidate.url) == url).expect("a running check");
            let candidate = self.running.remove(at);
            let identity = name.map(|name| ServerIdentity { server_id: candidate.server_id.clone(), server_name: name.into() });
            self.servers.extend(self.search.finish(candidate, identity, &self.saved));
            self.running.extend(self.search.start_checks());
        }

        fn fail_all(&mut self) -> usize {
            let mut count = 0;
            while let Some(candidate) = self.running.first() {
                let url = base_url(&candidate.url).to_owned();
                self.finish(&url, None);
                count += 1;
            }
            count
        }
    }

    const LAN: &str = "http://192.168.1.20:8080";
    const V6: &str = "http://[2001:db8::20]:8080";
    use ProviderKind::{Jellyfin, Silo};

    #[test]
    fn one_origin_is_one_server_at_its_first_valid_address() {
        let mut fixture = Fixture::default();
        fixture.announce(advert(Silo, "id", "Den", &[LAN, V6], ""));
        assert_eq!(fixture.running.len(), 2);
        // The second address answers first and is the one listed.
        fixture.finish(V6, Some("Den Silo"));
        fixture.finish(LAN, Some("Den Silo"));
        assert_eq!(fixture.servers, [DiscoveredServer {
            key: "silo:id\n".into(), name: "Den Silo".into(), url: V6.into(), address: "[2001:db8::20]:8080".into(),
            provider: Silo, saved: false,
        }]);
        // The same server at another address adds nothing.
        fixture.announce(advert(Silo, "id", "Den", &["http://10.0.0.5:8080"], ""));
        assert!(fixture.running.is_empty());
        // The same id from another provider is another server.
        fixture.announce(advert(Jellyfin, "id", "JF", &["http://192.168.1.9:8096"], ""));
        assert_eq!(fixture.running.len(), 1);
    }

    #[test]
    fn the_same_id_from_another_origin_is_listed_separately() {
        let (real, other, echo) = ("http://192.168.1.5:8096", "http://192.168.1.66:8096", "http://192.168.1.77:8096");
        let mut fixture = Fixture::default();
        // Another host claims the same id first and confirms first.
        fixture.announce(advert(Jellyfin, "abc", "Spoof", &[other], "192.168.1.66"));
        fixture.announce(advert(Jellyfin, "abc", "Den", &[real], "192.168.1.5"));
        fixture.finish(other, Some(""));
        fixture.finish(real, Some(""));
        let urls: Vec<&str> = fixture.servers.iter().map(|server| server.url.as_str()).collect();
        assert_eq!(urls, [other, real]);
        assert_ne!(fixture.servers[0].key, fixture.servers[1].key);
        // A third origin pointing at an address already checked for this id gets no second check.
        fixture.announce(advert(Jellyfin, "abc", "Echo", &[real, echo], "192.168.1.77"));
        assert_eq!(fixture.running.len(), 1);
        fixture.finish(echo, None);
        assert_eq!(fixture.servers.len(), 2);
    }

    #[test]
    fn one_sender_queues_a_bounded_number_of_candidates() {
        let mut fixture = Fixture::default();
        for n in 0..20 {
            fixture.announce(advert(Jellyfin, &format!("id-{n}"), "x", &[&format!("http://10.0.{n}.1:8096")], "192.168.1.66"));
        }
        assert_eq!(fixture.fail_all(), MAX_CANDIDATES_PER_SENDER);
        // Another sender still gets its candidates in.
        fixture.announce(advert(Silo, "id", "Den", &[LAN], "192.168.1.20"));
        assert_eq!(fixture.running.len(), 1);
    }

    #[test]
    fn candidates_and_servers_are_bounded() {
        let many = |fixture: &mut Fixture, confirm: bool| {
            for n in 0..100 {
                let url = format!("http://10.0.{n}.1:8096");
                fixture.announce(advert(Jellyfin, &format!("id-{n}"), "x", &[&url], &format!("10.0.{n}.1")));
                if confirm && !fixture.running.is_empty() { fixture.finish(&url, Some("")); }
            }
        };
        let mut fixture = Fixture::default();
        many(&mut fixture, false);
        assert_eq!(fixture.fail_all(), MAX_CANDIDATES);
        let mut fixture = Fixture::default();
        many(&mut fixture, true);
        assert_eq!(fixture.servers.len(), MAX_SERVERS);
    }

    #[test]
    fn a_saved_server_is_marked_at_its_own_host_only() {
        let elsewhere = "http://192.168.1.66:8080";
        let mut fixture = Fixture { saved: vec![SavedServer { provider: Silo, server_id: "id".into(), base_url: LAN.into() }], ..Fixture::default() };
        fixture.announce(advert(Silo, "id", "Den", &[LAN], "192.168.1.20"));
        fixture.announce(advert(Silo, "id", "Den", &[elsewhere], "192.168.1.66"));
        fixture.finish(LAN, Some(""));
        fixture.finish(elsewhere, Some(""));
        assert_eq!(fixture.servers.iter().map(|server| server.saved).collect::<Vec<_>>(), [true, false]);
    }

    #[test]
    fn a_failed_candidate_is_dropped_and_not_retried() {
        let (published, sender) = ("http://192.168.0.85:8096", "http://192.168.40.181:8096");
        let mut fixture = Fixture::default();
        fixture.announce(advert(Jellyfin, "abc", "tanime", &[published, sender], ""));
        fixture.finish(published, None);
        assert!(fixture.servers.is_empty());
        fixture.finish(sender, Some(""));
        // Without a name from the server the advertised one labels it, and without either its host.
        assert_eq!(fixture.servers[0].name, "tanime");
        fixture.announce(advert(Jellyfin, "other", "", &[published], ""));
        fixture.finish(published, None);
        fixture.announce(advert(Jellyfin, "other", "", &[published], ""));
        assert!(fixture.running.is_empty());
        fixture.announce(advert(Jellyfin, "unnamed", "", &[published], ""));
        fixture.finish(published, Some(""));
        assert_eq!(fixture.servers[1].name, "192.168.0.85");
    }

    #[test]
    fn checks_running_at_once_are_bounded() {
        let urls: Vec<String> = (10..16).map(|n| format!("http://192.168.1.{n}:8096")).collect();
        let mut fixture = Fixture::default();
        fixture.announce(advert(Jellyfin, "abc", "Den", &urls.iter().map(String::as_str).collect::<Vec<_>>(), ""));
        assert_eq!(fixture.running.len(), MAX_CHECKS_AT_ONCE);
        fixture.finish(&urls[0], None);
        assert_eq!(fixture.running.len(), MAX_CHECKS_AT_ONCE);
        // Once listed, the server's queued addresses are dropped.
        fixture.finish(&urls[1], Some(""));
        assert_eq!((fixture.servers.len(), fixture.running.len()), (1, 3));
        fixture.fail_all();
        assert!(!fixture.search.is_busy());
    }
}
