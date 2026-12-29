//! Element keys that are read again to find what they stand for. A key that only names a fixed
//! button is a plain word; everything else is written and read here, so that what a key says is
//! found the way it was meant, also when a server's names look like Bloom's own.

use crate::id::Id;
use crate::library::{Collection, Episode, Title};
use std::fmt;

/// What a key stands for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Key<'a> {
    /// A title's card on a shelf, or in a list without gaps.
    Card(&'a str, Id<Title>),
    /// An episode's card on its series' or another episode's page.
    Episode(Id<Title>, Id<Episode>),
    /// A collection's card on the page of a title in it.
    PartOf(Id<Title>, Id<Collection>),
    /// A place in a library's titles, whose title may still be on its way.
    Grid(usize),
    /// A place among a library's collections.
    GridCollection(usize),
    /// A place in the watch history, where a title can be more than once.
    History(usize),
    /// A letter of the rail beside a library.
    Letter(char),
    /// A button, or something else that nobody looks up.
    Other(&'a str),
}

/// No [`Id`] has it in its tag.
const BETWEEN: char = '~';
const EPISODE: &str = "episode";
const PART_OF: &str = "collections";

impl fmt::Display for Key<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Card(shelf, title) => write!(f, "{shelf}{BETWEEN}{title}"),
            Self::Episode(title, episode) => write!(f, "{EPISODE}{BETWEEN}{title}{BETWEEN}{episode}"),
            Self::PartOf(title, collection) => write!(f, "{PART_OF}{BETWEEN}{title}{BETWEEN}{collection}"),
            Self::Grid(at) => write!(f, "grid-{at}"),
            Self::GridCollection(at) => write!(f, "libcollection-{at}"),
            Self::History(at) => write!(f, "history-{at}"),
            Self::Letter(letter) => write!(f, "letter-{letter}"),
            Self::Other(key) => f.write_str(key),
        }
    }
}

impl<'a> Key<'a> {
    pub fn read(key: &'a str) -> Self {
        // The shelf may be named by a server, so the last part is what counts.
        if let Some((shelf, tag)) = key.rsplit_once(BETWEEN) {
            return match shelf.split_once(BETWEEN) {
                Some((EPISODE, title)) => Self::Episode(Id::tagged(title), Id::tagged(tag)),
                Some((PART_OF, title)) => Self::PartOf(Id::tagged(title), Id::tagged(tag)),
                _ => Self::Card(shelf, Id::tagged(tag)),
            };
        }
        let place = |list: &str| key.strip_prefix(list)?.strip_prefix('-')?.parse().ok();
        let letter = || { let mut rest = key.strip_prefix("letter-")?.chars(); rest.next().filter(|_| rest.next().is_none()) };
        place("grid").map(Self::Grid).or_else(|| place("libcollection").map(Self::GridCollection)).or_else(|| place("history").map(Self::History)).or_else(|| letter().map(Self::Letter)).unwrap_or(Self::Other(key))
    }
}

/// The key of a title's card on a shelf.
pub fn card(shelf: &str, title: Id<Title>) -> String { Key::Card(shelf, title).to_string() }

/// The shelf of a title's card.
pub fn shelf(key: &str) -> Option<&str> { match Key::read(key) { Key::Card(shelf, _) => Some(shelf), _ => None } }

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_key_says_what_it_was_made_of() {
        let title = |connection| Id::new(connection, "a~b/c-7");
        for key in [
            Key::Card("continue", title("one")), Key::Card("continue", title("two")), Key::Card("libshelf-episode~x-9", title("")), Key::Card("row-3", Id::new("", "4-5")),
            Key::Episode(title("one"), Id::new("one", "e@1")), Key::PartOf(title("one"), Id::new("one", "polar")), Key::Grid(0), Key::GridCollection(12), Key::History(3), Key::Letter('#'), Key::Letter('É'), Key::Other("grid-sort"), Key::Other("history-more"), Key::Other("letter-"),
        ] {
            let text = key.to_string();
            assert!(!text.contains('/'), "{text}");
            assert_eq!(Key::read(&text), key, "{text}");
        }
        assert_ne!(card("continue", title("one")), card("continue", title("two")));
        assert_eq!((shelf("continue~4"), shelf("hero-play")), (Some("continue"), None));
    }
}
