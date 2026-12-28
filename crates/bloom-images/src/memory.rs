use std::collections::{BTreeMap, HashMap};
use std::hash::Hash;
use std::sync::Arc;

use crate::DecodedImage;

/// Decoded images by most recent use, within a byte budget.
pub(crate) struct Memory<K> {
    budget: usize,
    used: usize,
    clock: u64,
    images: HashMap<K, (Arc<DecodedImage>, u64)>,
    order: BTreeMap<u64, K>,
}

impl<K: Clone + Eq + Hash> Memory<K> {
    pub fn new(budget: usize) -> Self { Self { budget, used: 0, clock: 0, images: HashMap::new(), order: BTreeMap::new() } }

    pub fn used(&self) -> usize { self.used }

    pub fn get(&mut self, key: &K) -> Option<Arc<DecodedImage>> {
        let (image, at) = self.images.get_mut(key)?;
        self.order.remove(at);
        self.clock += 1;
        *at = self.clock;
        self.order.insert(self.clock, key.clone());
        Some(image.clone())
    }

    /// An image larger than the budget is not kept.
    pub fn insert(&mut self, key: K, image: Arc<DecodedImage>) {
        if let Some((old, at)) = self.images.remove(&key) {
            self.used -= old.rgba.len();
            self.order.remove(&at);
        }
        if image.rgba.len() > self.budget { return; }
        self.used += image.rgba.len();
        self.clock += 1;
        self.order.insert(self.clock, key.clone());
        self.images.insert(key, (image, self.clock));
        self.shrink();
    }

    pub fn set_budget(&mut self, bytes: usize) {
        self.budget = bytes;
        self.shrink();
    }

    pub fn clear(&mut self) {
        self.images.clear();
        self.order.clear();
        self.used = 0;
    }

    fn shrink(&mut self) {
        while self.used > self.budget {
            let Some((_, key)) = self.order.pop_first() else { return };
            if let Some((image, _)) = self.images.remove(&key) { self.used -= image.rgba.len(); }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn image(pixels: u32) -> Arc<DecodedImage> { Arc::new(DecodedImage { width: pixels, height: 1, rgba: vec![0; pixels as usize * 4] }) }

    #[test]
    fn the_least_recently_used_image_goes_first() {
        let mut memory = Memory::new(100);
        for key in ["a", "b"] { memory.insert(key, image(10)); }
        assert!(memory.get(&"a").is_some());
        memory.insert("c", image(10));
        assert!(memory.get(&"b").is_none() && memory.get(&"a").is_some() && memory.get(&"c").is_some());
        assert_eq!(memory.used(), 80);
    }

    #[test]
    fn replacing_and_shrinking_keep_the_count_right() {
        let mut memory = Memory::new(100);
        memory.insert("a", image(20));
        memory.insert("a", image(5));
        assert_eq!(memory.used(), 20);
        memory.insert("huge", image(26));
        assert!(memory.get(&"huge").is_none() && memory.get(&"a").is_some());
        memory.set_budget(10);
        assert_eq!((memory.used(), memory.get(&"a").is_none()), (0, true));
        memory.set_budget(100);
        memory.insert("b", image(1));
        memory.clear();
        assert_eq!((memory.used(), memory.get(&"b").is_none()), (0, true));
    }
}
