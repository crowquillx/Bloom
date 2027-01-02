//! The index behind a library's A-Z jump rail.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};
use unicode_normalization::UnicodeNormalization;

/// A letter with titles, in list order.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LetterEntry {
    pub letter: String,
    pub count: i32,
    /// List position of the letter's first title.
    pub position: i32,
}

/// A block of consecutive titles under one letter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LetterRun {
    pub letter: String,
    pub position: i32,
}

/// Where each letter starts in a title-ordered list. Silo answers it; other providers build it
/// from the list's sort keys. `runs` cover the whole list, since a collation may split a letter.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct LetterIndex {
    pub total: i32,
    pub letters: Vec<LetterEntry>,
    pub runs: Vec<LetterRun>,
}

/// The letter a sort key files under: `A` to `Z`, accented Latin initials under their base letter,
/// and `#` for digits, symbols and other scripts.
pub fn letter_for(sort_key: &str) -> char {
    sort_key
        .trim()
        .chars()
        .take(1)
        .nfd()
        .next()
        .map(|initial| initial.to_ascii_uppercase())
        .filter(char::is_ascii_uppercase)
        .unwrap_or('#')
}

impl LetterIndex {
    /// The index of a list whose titles have these sort keys, in list order.
    pub fn from_sort_keys<S: AsRef<str>>(sort_keys: impl IntoIterator<Item = S>) -> Self {
        let mut index = Self::default();
        let mut slots: HashMap<char, usize> = HashMap::new();
        let mut previous = None;
        for key in sort_keys {
            let position = index.total;
            index.total += 1;
            let letter = letter_for(key.as_ref());
            if previous != Some(letter) {
                index.runs.push(LetterRun {
                    letter: letter.into(),
                    position,
                });
                previous = Some(letter);
            }
            let slot = *slots.entry(letter).or_insert_with(|| {
                index.letters.push(LetterEntry {
                    letter: letter.into(),
                    count: 0,
                    position,
                });
                index.letters.len() - 1
            });
            index.letters[slot].count += 1;
        }
        index
    }

    /// The letter the title at a list position files under.
    pub fn letter_at(&self, position: i32) -> Option<&str> {
        if position < 0 {
            return None;
        }
        let after = self.runs.partition_point(|run| run.position <= position);
        self.runs
            .get(after.checked_sub(1)?)
            .map(|run| run.letter.as_str())
    }

    /// The position of a letter's first title.
    pub fn position_of(&self, letter: &str) -> Option<i32> {
        self.letters
            .iter()
            .find(|entry| entry.letter == letter)
            .map(|entry| entry.position)
    }
}
