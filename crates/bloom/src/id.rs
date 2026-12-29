//! What a server calls something, together with the server. Two servers may use the same id for two
//! things, and a position in a list means something else once the list was read again, so whatever is
//! kept, sent to a worker or put into an element key is one of these.

use std::collections::HashMap;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::marker::PhantomData;
use std::ops::{Index, IndexMut};
use std::sync::{LazyLock, Mutex, PoisonError};

/// One name of one server. Every name exists once, so that an [`Id`] is a pointer to copy and compare.
#[derive(PartialEq, Eq, Hash)]
struct Name { connection: String, id: String, tag: String }

/// Names are never given back: they are as many as the titles, people and episodes that were shown,
/// which a run of Bloom holds many times over in artwork.
static NAMES: LazyLock<Mutex<HashMap<(&'static str, &'static str), &'static Name>>> = LazyLock::new(Mutex::default);
static NOBODY: LazyLock<&'static Name> = LazyLock::new(|| name("", ""));

fn name(connection: &str, id: &str) -> &'static Name {
    let mut names = NAMES.lock().unwrap_or_else(PoisonError::into_inner);
    if let Some(known) = names.get(&(connection, id)) { return known; }
    let tag = if connection.is_empty() { escape(id) } else { format!("{}@{}", escape(id), escape(connection)) };
    let new: &'static Name = Box::leak(Box::new(Name { connection: connection.into(), id: id.into(), tag }));
    names.insert((&new.connection, &new.id), new);
    new
}

/// What separates the parts of a key, and `/`, which Rune puts between keys.
const MARKS: [char; 4] = ['%', '/', '@', '~'];

fn escape(text: &str) -> String {
    text.chars().fold(String::with_capacity(text.len()), |mut out, c| { if MARKS.contains(&c) { out.push_str(&format!("%{:02X}", u32::from(c))); } else { out.push(c); } out })
}

fn unescape(text: &str) -> String { MARKS.iter().rev().fold(text.to_owned(), |text, mark| text.replace(&format!("%{:02X}", u32::from(*mark)), mark.encode_utf8(&mut [0; 4]))) }

/// The server's id of a `T`, and the connection to that server. The connection is empty in a saved
/// or invented library, and for what no library has.
pub struct Id<T> { name: &'static Name, of: PhantomData<fn() -> T> }

impl<T> Id<T> {
    pub fn new(connection: &str, id: &str) -> Self { Self { name: name(connection, id), of: PhantomData } }
    pub fn id(self) -> &'static str { &self.name.id }
    pub fn connection(self) -> &'static str { &self.name.connection }
    /// Both in one word, which an element key can hold: it has no `/` and no `~`.
    pub fn tag(self) -> &'static str { &self.name.tag }

    /// The one with this [`tag`](Self::tag).
    pub fn tagged(tag: &str) -> Self {
        let (id, connection) = tag.split_once('@').unwrap_or((tag, ""));
        Self::new(&unescape(connection), &unescape(id))
    }
}

impl<T> Clone for Id<T> { fn clone(&self) -> Self { *self } }
impl<T> Copy for Id<T> {}
impl<T> PartialEq for Id<T> { fn eq(&self, other: &Self) -> bool { std::ptr::eq(self.name, other.name) } }
impl<T> Eq for Id<T> {}
impl<T> Hash for Id<T> { fn hash<H: Hasher>(&self, state: &mut H) { std::ptr::from_ref(self.name).hash(state); } }
impl<T> Default for Id<T> { fn default() -> Self { Self { name: *NOBODY, of: PhantomData } } }
impl<T> fmt::Debug for Id<T> { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.tag()) } }
impl<T> fmt::Display for Id<T> { fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result { f.write_str(self.tag()) } }

pub trait Named: Default { fn id(&self) -> Id<Self>; }

/// Everything of one kind that is known, once each, in the order it came.
pub struct Store<T> { list: Vec<T>, places: HashMap<Id<T>, usize>, blank: T }

impl<T: Named> Default for Store<T> { fn default() -> Self { Self { list: Vec::new(), places: HashMap::new(), blank: T::default() } } }

impl<T: Named> Store<T> {
    pub fn get(&self, id: Id<T>) -> Option<&T> { self.list.get(*self.places.get(&id)?) }
    pub fn get_mut(&mut self, id: Id<T>) -> Option<&mut T> { self.list.get_mut(*self.places.get(&id)?) }
    pub fn knows(&self, id: Id<T>) -> bool { self.places.contains_key(&id) }

    /// Puts it in place of the one with its id.
    pub fn insert(&mut self, one: T) -> Id<T> {
        let id = one.id();
        match self.places.get(&id) { Some(&at) => self.list[at] = one, None => { self.places.insert(id, self.list.len()); self.list.push(one); } }
        id
    }

    pub fn iter(&self) -> std::slice::Iter<'_, T> { self.list.iter() }
    pub fn iter_mut(&mut self) -> std::slice::IterMut<'_, T> { self.list.iter_mut() }
    pub fn ids(&self) -> impl DoubleEndedIterator<Item = Id<T>> + ExactSizeIterator + '_ { self.list.iter().map(T::id) }
    /// How many came before it.
    pub fn place(&self, id: Id<T>) -> usize { self.places.get(&id).copied().unwrap_or(self.list.len()) }
}

/// One that is not known is blank: what is kept may outlive a list, and a page without words is
/// better than none. [`Store::get`] tells the difference.
impl<T: Named> Index<Id<T>> for Store<T> { type Output = T; fn index(&self, id: Id<T>) -> &T { self.get(id).unwrap_or(&self.blank) } }
impl<T: Named> IndexMut<Id<T>> for Store<T> {
    fn index_mut(&mut self, id: Id<T>) -> &mut T {
        match self.places.get(&id) { Some(&at) => &mut self.list[at], None => { self.blank = T::default(); &mut self.blank } }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[derive(Default)]
    struct Thing { id: Id<Thing>, n: u32 }
    impl Named for Thing { fn id(&self) -> Id<Self> { self.id } }

    #[test]
    fn a_name_is_its_server_and_its_id() {
        let [a, b, none] = ["a", "b", ""].map(|connection| Id::<Thing>::new(connection, "7"));
        assert!(a != b && a != none && a == Id::new("a", "7"));
        assert_eq!((a.id(), a.connection(), none.tag()), ("7", "a", "7"));
        assert_eq!(Id::<Thing>::default(), Id::new("", ""));
    }

    #[test]
    fn a_tag_leads_back_to_its_name() {
        for (connection, id) in [("", "salt"), ("c-1", "a/b~c@d"), ("x@y", "100%"), ("", "%2F"), ("%40", "request:tv:9#r")] {
            let one = Id::<Thing>::new(connection, id);
            assert!(!one.tag().contains(['/', '~']), "{one}");
            assert_eq!(Id::tagged(one.tag()), one, "{one}");
        }
    }

    #[test]
    fn a_store_keeps_one_of_each_and_knows_no_others() {
        let mut store = Store::default();
        let [a, b] = ["a", "b"].map(|connection| Id::<Thing>::new(connection, "7"));
        for (id, n) in [(a, 1), (b, 2), (a, 3)] { store.insert(Thing { id, n }); }
        assert_eq!((store.ids().len(), store[a].n, store[b].n, store.place(b)), (2, 3, 2, 1));
        let gone = Id::new("c", "7");
        store[gone].n = 9;
        assert!(store.get(gone).is_none() && store[Id::new("d", "7")].id == Id::default());
    }
}
