//! The DNS wire format as multicast service discovery uses it (RFC 1035, 6762, 6763).
//!
//! Only the records browsing reads are decoded: PTR, SRV, TXT, A and AAAA. Decoding is bounded and
//! rejects a malformed packet whole: truncated sections, overlong labels or names, compression
//! pointers that do not point strictly backwards or chain too far, and inflated counts.

use std::collections::{BTreeMap, HashMap};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// A domain name as its labels, so that a dot inside an instance label ("Den.v2") stays in it.
pub type Name = Vec<Vec<u8>>;

pub const TYPE_A: u16 = 1;
pub const TYPE_PTR: u16 = 12;
pub const TYPE_TXT: u16 = 16;
pub const TYPE_AAAA: u16 = 28;
pub const TYPE_SRV: u16 = 33;
pub const CLASS_IN: u16 = 1;
pub const FLAG_RESPONSE: u16 = 0x8000;
pub const FLAG_AUTHORITATIVE: u16 = 0x0400;

/// Top bit of the class. On a question it asks for a unicast reply (RFC 6762 §5.4), on a record it
/// flushes the cache (§10.2).
const CLASS_TOP_BIT: u16 = 0x8000;
const MAX_LABEL_BYTES: usize = 63;
const MAX_NAME_BYTES: usize = 255;
/// Pointers one name may follow. Real encoders chain a few; strictly backward pointers alone would
/// allow thousands per name.
pub const MAX_POINTER_HOPS: usize = 32;
/// Questions and records one packet may declare. Service answers carry tens.
pub const MAX_ENTRIES: usize = 256;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question { pub name: Name, pub kind: u16, pub class: u16, pub unicast_response: bool }

impl Question {
    pub fn new(name: Name, kind: u16) -> Self { Self { name, kind, class: CLASS_IN, unicast_response: false } }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum RecordData {
    Ptr(Name),
    Srv { priority: u16, weight: u16, port: u16, target: Name },
    Txt(Vec<Vec<u8>>),
    A(Ipv4Addr),
    Aaaa(Ipv6Addr),
    /// A type browsing does not read.
    Other(u16),
}

impl RecordData {
    pub fn address(address: IpAddr) -> Self {
        match address { IpAddr::V4(address) => Self::A(address), IpAddr::V6(address) => Self::Aaaa(address) }
    }

    fn kind(&self) -> u16 {
        match self {
            Self::Ptr(_) => TYPE_PTR, Self::Srv { .. } => TYPE_SRV, Self::Txt(_) => TYPE_TXT,
            Self::A(_) => TYPE_A, Self::Aaaa(_) => TYPE_AAAA, Self::Other(kind) => *kind,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record { pub name: Name, pub class: u16, pub cache_flush: bool, pub ttl: u32, pub data: RecordData }

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Message {
    pub id: u16,
    pub flags: u16,
    pub questions: Vec<Question>,
    pub answers: Vec<Record>,
    pub authorities: Vec<Record>,
    pub additionals: Vec<Record>,
}

impl Message {
    pub fn is_response(&self) -> bool { self.flags & FLAG_RESPONSE != 0 }

    /// The records of every section.
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.answers.iter().chain(&self.authorities).chain(&self.additionals)
    }
}

/// "_silo._tcp.local" as labels. For fixed names only: there are no escapes.
pub fn name_from_dotted(dotted: &str) -> Name {
    dotted.split('.').filter(|label| !label.is_empty()).map(|label| label.as_bytes().to_vec()).collect()
}

/// Compares names without ASCII case (RFC 6762 §16).
pub fn names_equal(a: &[Vec<u8>], b: &[Vec<u8>]) -> bool {
    a.len() == b.len() && a.iter().zip(b).all(|(a, b)| a.eq_ignore_ascii_case(b))
}

/// Whether `name` is one label under `parent`.
pub fn is_direct_child(name: &[Vec<u8>], parent: &[Vec<u8>]) -> bool {
    name.split_first().is_some_and(|(_, rest)| names_equal(rest, parent))
}

/// A map key that ignores case.
pub(crate) fn name_key(name: &[Vec<u8>]) -> Name { name.iter().map(|label| label.to_ascii_lowercase()).collect() }

/// TXT attributes (RFC 6763 §6.3, §6.4): keys are lower-cased and the first of a key wins, strings
/// that are empty or start with `=` are ignored, and a key without `=` has an empty value.
pub fn txt_attributes(strings: &[Vec<u8>]) -> BTreeMap<Vec<u8>, Vec<u8>> {
    let mut attributes = BTreeMap::new();
    for string in strings.iter().filter(|string| !string.is_empty() && string[0] != b'=') {
        let mut parts = string.splitn(2, |byte| *byte == b'=');
        let key = parts.next().unwrap_or_default().to_ascii_lowercase();
        attributes.entry(key).or_insert_with(|| parts.next().unwrap_or_default().to_vec());
    }
    attributes
}

/// Encodes `message`, compressing repeated name endings. `None` if a label, name or string is too
/// long or a record has a type that cannot be written.
pub fn encode(message: &Message) -> Option<Vec<u8>> {
    let mut writer = Writer { out: Vec::with_capacity(512), endings: HashMap::new() };
    writer.u16(message.id);
    writer.u16(message.flags);
    for count in [message.questions.len(), message.answers.len(), message.authorities.len(), message.additionals.len()] {
        writer.u16(u16::try_from(count).ok()?);
    }
    for question in &message.questions {
        writer.name(&question.name)?;
        writer.u16(question.kind);
        writer.u16(question.class | if question.unicast_response { CLASS_TOP_BIT } else { 0 });
    }
    for record in message.records() { writer.record(record)?; }
    Some(writer.out)
}

/// A standard query: id 0 and no flags.
pub fn encode_query(questions: Vec<Question>) -> Option<Vec<u8>> {
    encode(&Message { questions, ..Message::default() })
}

struct Writer<'a> { out: Vec<u8>, endings: HashMap<&'a [Vec<u8>], u16> }

impl<'a> Writer<'a> {
    fn u16(&mut self, value: u16) { self.out.extend(value.to_be_bytes()); }

    fn name(&mut self, name: &'a [Vec<u8>]) -> Option<()> {
        let valid = name.iter().all(|label| (1..=MAX_LABEL_BYTES).contains(&label.len()));
        if !valid || name.iter().map(|label| label.len() + 1).sum::<usize>() + 1 > MAX_NAME_BYTES { return None; }
        for (at, label) in name.iter().enumerate() {
            if let Some(offset) = self.endings.get(&name[at..]) {
                self.u16(0xc000 | offset);
                return Some(());
            }
            // Pointers carry 14 bits of offset.
            if let Some(offset) = u16::try_from(self.out.len()).ok().filter(|offset| *offset < 0x3fff) {
                self.endings.insert(&name[at..], offset);
            }
            self.string(label)?;
        }
        self.out.push(0);
        Some(())
    }

    fn string(&mut self, bytes: &[u8]) -> Option<()> {
        self.out.push(u8::try_from(bytes.len()).ok()?);
        self.out.extend(bytes);
        Some(())
    }

    fn record(&mut self, record: &'a Record) -> Option<()> {
        self.name(&record.name)?;
        self.u16(record.data.kind());
        self.u16(record.class | if record.cache_flush { CLASS_TOP_BIT } else { 0 });
        self.out.extend(record.ttl.to_be_bytes());
        let length_at = self.out.len();
        self.u16(0);
        match &record.data {
            RecordData::Ptr(target) => self.name(target)?,
            RecordData::Srv { priority, weight, port, target } => {
                for value in [*priority, *weight, *port] { self.u16(value); }
                self.name(target)?;
            }
            // An empty TXT record holds one empty string (RFC 6763 §6.1).
            RecordData::Txt(strings) if strings.is_empty() => self.out.push(0),
            RecordData::Txt(strings) => for string in strings { self.string(string)?; },
            RecordData::A(address) => self.out.extend(address.octets()),
            RecordData::Aaaa(address) => self.out.extend(address.octets()),
            RecordData::Other(_) => return None,
        }
        let length = u16::try_from(self.out.len() - length_at - 2).ok()?;
        self.out[length_at..length_at + 2].copy_from_slice(&length.to_be_bytes());
        Some(())
    }
}

pub fn decode(packet: &[u8]) -> Option<Message> {
    let mut reader = Reader { data: packet, at: 0 };
    let (id, flags) = (reader.u16()?, reader.u16()?);
    let counts = [reader.u16()?, reader.u16()?, reader.u16()?, reader.u16()?].map(usize::from);
    if counts.iter().sum::<usize>() > MAX_ENTRIES { return None; }
    let questions = (0..counts[0]).map(|_| reader.question()).collect::<Option<_>>()?;
    let mut section = |count: usize| (0..count).map(|_| reader.record()).collect::<Option<Vec<_>>>();
    Some(Message {
        id, flags, questions,
        answers: section(counts[1])?, authorities: section(counts[2])?, additionals: section(counts[3])?,
    })
}

struct Reader<'a> { data: &'a [u8], at: usize }

impl<'a> Reader<'a> {
    fn bytes(&mut self, count: usize) -> Option<&'a [u8]> {
        let bytes = self.data.get(self.at..self.at.checked_add(count)?)?;
        self.at += count;
        Some(bytes)
    }

    fn array<const N: usize>(&mut self) -> Option<[u8; N]> { self.bytes(N)?.try_into().ok() }
    fn u16(&mut self) -> Option<u16> { self.array().map(u16::from_be_bytes) }

    /// Reads a possibly compressed name. Every pointer must point before the run of labels it was
    /// found in, so targets strictly decrease and no loop can form.
    fn name(&mut self) -> Option<Name> {
        let (mut labels, mut size, mut hops) = (Name::new(), 1, 0);
        let (mut cursor, mut run_start, mut resume) = (self.at, self.at, None);
        loop {
            let length = usize::from(*self.data.get(cursor)?);
            match length {
                0 => {
                    self.at = resume.unwrap_or(cursor + 1);
                    return Some(labels);
                }
                1..=MAX_LABEL_BYTES => {
                    size += 1 + length;
                    if size > MAX_NAME_BYTES { return None; }
                    labels.push(self.data.get(cursor + 1..cursor + 1 + length)?.to_vec());
                    cursor += 1 + length;
                }
                0xc0.. => {
                    let target = (length & 0x3f) << 8 | usize::from(*self.data.get(cursor + 1)?);
                    hops += 1;
                    if target >= run_start || hops > MAX_POINTER_HOPS { return None; }
                    resume.get_or_insert(cursor + 2);
                    (cursor, run_start) = (target, target);
                }
                // Reserved label types.
                _ => return None,
            }
        }
    }

    fn question(&mut self) -> Option<Question> {
        let (name, kind, class) = (self.name()?, self.u16()?, self.u16()?);
        Some(Question { name, kind, class: class & !CLASS_TOP_BIT, unicast_response: class & CLASS_TOP_BIT != 0 })
    }

    fn record(&mut self) -> Option<Record> {
        let (name, kind, class) = (self.name()?, self.u16()?, self.u16()?);
        let ttl = u32::from_be_bytes(self.array()?);
        let length = usize::from(self.u16()?);
        let end = self.at + length;
        if end > self.data.len() { return None; }
        let data = match kind {
            TYPE_PTR => RecordData::Ptr(self.name()?),
            TYPE_SRV => RecordData::Srv { priority: self.u16()?, weight: self.u16()?, port: self.u16()?, target: self.name()? },
            TYPE_TXT => {
                let mut strings = Vec::new();
                while self.at < end {
                    let length = usize::from(self.bytes(1)?[0]);
                    strings.push(self.bytes(length)?.to_vec());
                }
                RecordData::Txt(strings)
            }
            TYPE_A => RecordData::A(self.array::<4>()?.into()),
            TYPE_AAAA => RecordData::Aaaa(self.array::<16>()?.into()),
            _ => { self.at = end; RecordData::Other(kind) }
        };
        // Data that is longer or shorter than declared means the packet is not what it claims.
        if self.at != end { return None; }
        Some(Record { name, class: class & !CLASS_TOP_BIT, cache_flush: class & CLASS_TOP_BIT != 0, ttl, data })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resolver::DnsSdResolver;
    use crate::resolver::tests::{SILO_ID, host, instance, service, silo_response};

    /// Builds wire bytes by hand, independent of `encode`.
    #[derive(Default)]
    struct Bytes(Vec<u8>);

    impl Bytes {
        fn header(flags: u16, counts: [u16; 4]) -> Self {
            let mut bytes = Self::default();
            bytes.u16(0).u16(flags);
            for count in counts { bytes.u16(count); }
            bytes
        }
        fn at(&self) -> u16 { self.0.len() as u16 }
        fn u8(&mut self, value: u8) -> &mut Self { self.0.push(value); self }
        fn u16(&mut self, value: u16) -> &mut Self { self.raw(&value.to_be_bytes()) }
        fn u32(&mut self, value: u32) -> &mut Self { self.raw(&value.to_be_bytes()) }
        fn raw(&mut self, bytes: &[u8]) -> &mut Self { self.0.extend(bytes); self }
        fn label(&mut self, text: &str) -> &mut Self { self.u8(text.len() as u8).raw(text.as_bytes()) }
        fn pointer(&mut self, to: u16) -> &mut Self { self.u16(0xc000 | to) }
        /// Writes the length of everything after the two bytes at `at` into them.
        fn close(&mut self, at: u16) {
            let length = self.at() - at - 2;
            self.0[at as usize..at as usize + 2].copy_from_slice(&length.to_be_bytes());
        }
    }

    fn count(haystack: &[u8], needle: &str) -> usize {
        haystack.windows(needle.len()).filter(|part| *part == needle.as_bytes()).count()
    }

    #[test]
    fn a_query_is_one_ptr_question() {
        let packet = encode_query(vec![Question::new(service(), TYPE_PTR)]).unwrap();
        let mut expected = Bytes::header(0, [1, 0, 0, 0]);
        expected.label("_silo").label("_tcp").label("local").u8(0).u16(TYPE_PTR).u16(CLASS_IN);
        assert_eq!(packet, expected.0);
        let unicast = encode_query(vec![Question { unicast_response: true, ..Question::new(service(), TYPE_PTR) }]).unwrap();
        assert_eq!(unicast[unicast.len() - 2], 0x80);
    }

    #[test]
    fn encoding_compresses_and_round_trips() {
        let original = silo_response();
        let packet = encode(&original).unwrap();
        // "_silo._tcp.local" is written once; every later use is a pointer.
        assert_eq!((count(&packet, "_silo"), count(&packet, "silo-3f2a9d5e-a1b2c3")), (1, 1));
        let decoded = decode(&packet).unwrap();
        assert!(decoded.is_response());
        assert_eq!(decoded, original);
    }

    #[test]
    fn a_hand_written_compressed_response_resolves() {
        // As miekg/dns (Silo's responder) packs it: names compressed against earlier ones, also
        // inside SRV and PTR data.
        let mut packet = Bytes::header(0x8400, [0, 1, 0, 3]);
        let service_at = packet.at();
        packet.label("_silo").label("_tcp");
        let local_at = packet.at();
        packet.label("local").u8(0).u16(TYPE_PTR).u16(CLASS_IN).u32(4500);
        let length = packet.at();
        packet.u16(0);
        let instance_at = packet.at();
        packet.label("Living.Room").pointer(service_at).close(length);

        packet.pointer(instance_at).u16(TYPE_SRV).u16(0x8001).u32(4500);
        let length = packet.at();
        packet.u16(0).u16(0).u16(0).u16(8096);
        let host_at = packet.at();
        packet.label("silo-host").pointer(local_at).close(length);

        packet.pointer(instance_at).u16(TYPE_TXT).u16(0x8001).u32(4500);
        let length = packet.at();
        packet.u16(0).label("v=1").label(&format!("id={SILO_ID}")).close(length);
        packet.pointer(host_at).u16(TYPE_A).u16(0x8001).u32(120).u16(4).raw(&[10, 0, 0, 7]);

        let message = decode(&packet.0).unwrap();
        let labels = |labels: &[&str]| labels.iter().map(|label| label.as_bytes().to_vec()).collect::<Name>();
        assert_eq!(message.answers[0].data, RecordData::Ptr(labels(&["Living.Room", "_silo", "_tcp", "local"])));
        assert!(matches!(&message.additionals[0].data, RecordData::Srv { target, port: 8096, .. } if *target == labels(&["silo-host", "local"])));
        assert_eq!(message.additionals[2].name, labels(&["silo-host", "local"]));
        assert_eq!(message.additionals[2].data, RecordData::A([10, 0, 0, 7].into()));

        let mut resolver = DnsSdResolver::new(service());
        resolver.absorb(&message);
        let found = resolver.resolved();
        assert_eq!(found.len(), 1);
        // A dot inside the instance label stays in the label.
        assert_eq!((found[0].label.as_str(), found[0].port), ("Living.Room", 8096));
        assert_eq!(found[0].txt[&b"id"[..]], SILO_ID.as_bytes());
    }

    #[test]
    fn malformed_packets_are_rejected() {
        let rejected = |name: &str, packet: &[u8]| assert_eq!(decode(packet), None, "{name}");
        rejected("too short", &[0, 0, 0x84]);

        let mut packet = Bytes::header(0x8400, [0, 1, 0, 0]);
        let here = packet.at();
        packet.pointer(here).u16(TYPE_A).u16(1).u32(120).u16(4).u32(0x0a000001);
        rejected("a pointer to itself", &packet.0);

        let mut packet = Bytes::header(0x8400, [0, 1, 0, 0]);
        let here = packet.at();
        packet.pointer(here + 2).label("x").u8(0).u16(TYPE_A).u16(1).u32(120).u16(4).u32(0x0a000001);
        rejected("a forward pointer", &packet.0);

        let mut packet = Bytes::header(0, [2, 0, 0, 0]);
        let first = packet.at();
        packet.label("a").pointer(first + 8).u16(TYPE_PTR).u16(1).label("b").pointer(first).u16(TYPE_PTR).u16(1);
        rejected("two names pointing at each other", &packet.0);

        let mut packet = Bytes::header(0, [1, 0, 0, 0]);
        packet.u8(0x41).raw(b"a").u8(0).u16(TYPE_PTR).u16(1);
        rejected("a reserved label type", &packet.0);

        let mut packet = Bytes::header(0x8400, [0, 1, 0, 0]);
        packet.label("h").u8(0).u16(TYPE_A).u16(1).u32(120).u16(4).u8(10);
        rejected("data past the end", &packet.0);

        let mut packet = Bytes::header(0x8400, [0, 1, 0, 0]);
        packet.label("h").u8(0).u16(TYPE_A).u16(1).u32(120).u16(5).u32(0x0a000001).u8(0);
        rejected("an address of the wrong length", &packet.0);

        let mut packet = Bytes::header(0x8400, [0, 1, 0, 0]);
        packet.label("h").u8(0).u16(TYPE_TXT).u16(1).u32(120).u16(2).label("long").u32(0);
        rejected("a string past its record", &packet.0);

        rejected("missing records", &Bytes::header(0x8400, [0, 200, 0, 0]).0);

        let mut packet = Bytes::header(0, [1, 0, 0, 0]);
        for _ in 0..5 { packet.label(&"a".repeat(60)); }
        packet.u8(0).u16(TYPE_PTR).u16(1);
        rejected("a name over 255 bytes", &packet.0);

        assert_eq!(encode_query(vec![Question::new(vec![vec![b'a'; 64]], TYPE_PTR)]), None);
    }

    #[test]
    fn a_message_declares_a_bounded_number_of_entries() {
        // Real records behind the counts, so that only the limit can refuse them.
        let packet = |count: usize| {
            let mut packet = Bytes::header(0x8400, [0, count as u16, 0, 0]);
            for _ in 0..count { packet.u8(0).u16(99).u16(1).u32(0).u16(0); }
            packet.0
        };
        assert_eq!(decode(&packet(MAX_ENTRIES)).unwrap().answers.len(), MAX_ENTRIES);
        assert_eq!(decode(&packet(MAX_ENTRIES + 1)), None);
    }

    #[test]
    fn long_pointer_chains_are_rejected() {
        // An unread record type holds a name and a chain of pointers, each to the one before; an A
        // record's name enters at the chain's end, which is the first hop.
        let packet = |chain: usize| {
            let mut packet = Bytes::header(0x8400, [0, 2, 0, 0]);
            packet.label("h").u8(0).u16(99).u16(1).u32(120);
            let length = packet.at();
            packet.u16(0);
            let mut previous = packet.at();
            packet.label("a").u8(0);
            for _ in 0..chain {
                let here = packet.at();
                packet.pointer(previous);
                previous = here;
            }
            packet.close(length);
            packet.pointer(previous).u16(TYPE_A).u16(1).u32(120).u16(4).u32(0x0a000001);
            packet.0
        };
        assert_eq!(decode(&packet(MAX_POINTER_HOPS - 1)).unwrap().answers[1].name, [b"a"]);
        assert_eq!(decode(&packet(MAX_POINTER_HOPS)), None);
        assert_eq!(decode(&packet(2000)), None);
    }

    #[test]
    fn txt_attributes_follow_the_rules() {
        let strings = ["V=1", "id=abc", "id=ignored", "", "=x", "flag", "empty="].map(|text| text.as_bytes().to_vec());
        let attributes = txt_attributes(&strings);
        let expected = [("empty", ""), ("flag", ""), ("id", "abc"), ("v", "1")];
        assert_eq!(attributes, expected.map(|(key, value)| (key.into(), value.into())).into());
    }

    #[test]
    fn names_ignore_case() {
        assert!(is_direct_child(&instance("Den"), &name_from_dotted("_SILO._tcp.Local")));
        assert!(!is_direct_child(&service(), &service()));
        assert!(!names_equal(&host(), &service()));
    }
}
