//! Focus movement between the rows of a page.
//!
//! Rune's geometric arrow navigation finds the nearest control, but a ten-foot page wants each
//! shelf to remember its own card. A page lists its rows top to bottom; this decides where an
//! arrow goes. Pure, so it is tested without a window.

use std::collections::HashMap;

/// One row of a page: its controls' element keys, left to right. A grid is one `Row` with columns.
#[derive(Clone, Debug, Default)]
pub struct Row {
    pub id: String,
    pub keys: Vec<String>,
    pub columns: Option<usize>,
    /// Where focus enters before it has been here: the current choice of a group.
    pub start: Option<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Dir { Up, Down, Left, Right }

/// Where focus goes next.
#[derive(Debug, PartialEq, Eq)]
pub enum Move {
    To(String),
    /// Nothing further this way: Up reaches the navigation bar, Left the sidebar.
    Edge,
    /// The focused control is not in these rows.
    Unknown,
}

/// The control each row last had focus on.
#[derive(Default)]
pub struct Memory { keys: HashMap<String, String>, row: String }

impl Row {
    pub fn new(id: impl Into<String>, keys: impl IntoIterator<Item = String>) -> Self {
        Self { id: id.into(), keys: keys.into_iter().collect(), columns: None, start: None }
    }

    pub fn start(mut self, key: impl Into<String>) -> Self { self.start = Some(key.into()); self }

    pub fn grid(id: impl Into<String>, keys: impl IntoIterator<Item = String>, columns: usize) -> Self {
        Self { columns: Some(columns.max(1)), ..Self::new(id, keys) }
    }
}

impl Memory {
    pub fn focused(&mut self, rows: &[Row], key: &str) {
        if let Some(row) = rows.iter().find(|row| row.keys.iter().any(|k| k == key)) {
            self.keys.insert(row.id.clone(), key.to_owned());
            self.row.clone_from(&row.id);
        }
    }

    /// The row that last had focus, even while the navigation bar or a dialog has it.
    pub fn current(&self, rows: &[Row]) -> Option<usize> { rows.iter().position(|row| row.id == self.row) }

    /// The row starts over the next time it is entered.
    pub fn forget(&mut self, row: &str) { self.keys.remove(row); }

    /// One of `rows` has this control.
    pub fn knows(&self, rows: &[Row], key: &str) -> bool { rows.iter().any(|row| row.keys.iter().any(|known| known == key)) }

    /// The row's remembered control, else its starting one, else its first.
    pub fn enter(&self, row: &Row) -> Option<String> {
        self.keys.get(&row.id).or(row.start.as_ref()).filter(|key| row.keys.contains(key)).or_else(|| row.keys.first()).cloned()
    }

    pub fn step(&self, rows: &[Row], focused: &str, dir: Dir) -> Move {
        let find = |row: &Row| row.keys.iter().position(|key| key == focused);
        let Some((r, i)) = rows.iter().enumerate().find_map(|(r, row)| Some((r, find(row)?))) else { return Move::Unknown };
        let row = &rows[r];
        let columns = row.columns.unwrap_or(row.keys.len().max(1));
        let to = |i: usize| Move::To(row.keys[i].clone());
        match dir {
            Dir::Left if i % columns > 0 => return to(i - 1),
            Dir::Right if i % columns + 1 < columns && i + 1 < row.keys.len() => return to(i + 1),
            Dir::Left | Dir::Right => return Move::Edge,
            Dir::Up if i >= columns => return to(i - columns),
            // A short last line still takes focus from a column it does not reach.
            Dir::Down if i / columns < (row.keys.len() - 1) / columns => return to((i + columns).min(row.keys.len() - 1)),
            Dir::Up | Dir::Down => {}
        }
        let next = |row: &Row| self.enter(row).map(Move::To);
        let found = if dir == Dir::Up { rows[..r].iter().rev().find_map(next) } else { rows[r + 1..].iter().find_map(next) };
        found.unwrap_or(Move::Edge)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn row(id: &str, n: usize) -> Row { Row::new(id, (0..n).map(|i| format!("{id}{i}"))) }
    fn to(key: &str) -> Move { Move::To(key.into()) }

    #[test]
    fn a_shelf_remembers_its_card() {
        let rows = [row("a", 5), row("empty", 0), row("b", 5)];
        let mut memory = Memory::default();
        memory.focused(&rows, "a3");
        assert_eq!(memory.step(&rows, "a3", Dir::Down), to("b0"), "an empty shelf is skipped");
        assert_eq!(memory.step(&rows, "b0", Dir::Up), to("a3"));
        assert_eq!(memory.step(&rows, "a3", Dir::Up), Move::Edge);
        assert_eq!(memory.step(&rows, "b4", Dir::Right), Move::Edge);
        assert_eq!(memory.step(&rows, "gone", Dir::Up), Move::Unknown);
    }

    #[test]
    fn a_removed_card_falls_back_to_the_first() {
        let mut memory = Memory::default();
        memory.focused(&[row("a", 5)], "a4");
        assert_eq!(memory.enter(&row("a", 2)), Some("a0".into()));
    }

    #[test]
    fn a_grid_moves_by_line_and_reaches_a_short_last_line() {
        let rows = [row("bar", 2), Row::grid("g", (0..8).map(|i| format!("g{i}")), 3)];
        let memory = Memory::default();
        assert_eq!(memory.step(&rows, "g1", Dir::Down), to("g4"));
        assert_eq!(memory.step(&rows, "g5", Dir::Down), to("g7"));
        assert_eq!(memory.step(&rows, "g2", Dir::Right), Move::Edge);
        assert_eq!(memory.step(&rows, "g2", Dir::Up), to("bar0"));
        assert_eq!(memory.step(&rows, "g7", Dir::Down), Move::Edge);
    }
}
