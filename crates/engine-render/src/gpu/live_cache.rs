//! A cache of GPU resources that never drops one the scene still draws
//! (ADR-0132).

use std::collections::HashSet;
use std::hash::Hash;

use lru::LruCache;

/// How many entries a cache holds before it looks for unused ones at all.
const ALWAYS_KEPT: usize = 256;
/// How many unused entries a cache keeps past that, for what comes back: a
/// prefab spawned again, a mesh swapped for another and back.
const UNUSED_KEPT: usize = 64;

/// Meshes, or materials' textures, by what they were loaded from. It grows
/// with what's drawn, however much that is, and is bounded by it: past
/// [`ALWAYS_KEPT`] entries, those nothing draws any more go, the longest
/// unused first, but for [`UNUSED_KEPT`]. So a long session that reloads
/// its assets doesn't pile them up, and a big scene isn't read again every
/// frame.
pub(super) struct LiveCache<K: Hash + Eq, V> {
    entries: LruCache<K, V>,
    /// How many entries it may hold before the unused ones are looked for.
    limit: usize,
}

impl<K: Hash + Eq, V> LiveCache<K, V> {
    pub(super) fn new() -> Self {
        Self {
            entries: LruCache::unbounded(),
            limit: ALWAYS_KEPT,
        }
    }

    pub(super) fn get(&mut self, key: &K) -> Option<&V> {
        self.entries.get(key)
    }

    pub(super) fn insert(&mut self, key: K, value: V) {
        self.entries.put(key, value);
    }

    /// Drops what's unused if there's too much of it, and returns whether
    /// it dropped anything. `live` gives the keys of everything drawn, and
    /// is only asked when the cache has outgrown its limit: once in every
    /// [`UNUSED_KEPT`] new entries at most.
    pub(super) fn trim<I: IntoIterator<Item = K>>(&mut self, live: impl FnOnce() -> I) -> bool {
        if self.entries.len() <= self.limit {
            return false;
        }
        let live: HashSet<K> = live().into_iter().collect();
        // A kept drawable doesn't ask for its entry again (ADR-0058), so
        // it's only now that what's drawn is the last to go.
        let mut drawn = 0;
        for key in &live {
            if self.entries.get(key).is_some() {
                drawn += 1;
            }
        }
        self.limit = ALWAYS_KEPT.max(drawn + UNUSED_KEPT);
        let before = self.entries.len();
        while self.entries.len() > self.limit {
            self.entries.pop_lru();
        }
        self.entries.len() < before
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn filled(count: usize) -> LiveCache<usize, usize> {
        let mut cache = LiveCache::new();
        for key in 0..count {
            cache.insert(key, key);
        }
        cache
    }

    #[test]
    fn what_is_drawn_is_never_dropped_however_much_it_is() {
        for count in [300, 2_000] {
            let mut cache = filled(count);
            assert!(!cache.trim(|| 0..count), "{count}");
            assert!((0..count).all(|key| cache.get(&key) == Some(&key)));
            // And the next frame doesn't even look.
            assert!(!cache.trim(|| -> Vec<usize> { panic!("looked again") }));
        }
    }

    #[test]
    fn the_longest_unused_go_first_once_there_are_too_many() {
        let mut cache = filled(1_000);
        // The oldest 400 are the ones drawn.
        assert!(cache.trim(|| 0..400));
        assert_eq!(cache.entries.len(), 400 + UNUSED_KEPT);
        assert!((0..400).all(|key| cache.get(&key).is_some()));
        assert!(cache.get(&935).is_none());
        assert!((936..1_000).all(|key| cache.get(&key).is_some()));
    }

    #[test]
    fn a_session_that_keeps_loading_new_assets_stays_bounded() {
        let mut cache = LiveCache::new();
        for key in 0..10_000_usize {
            cache.insert(key, ());
            cache.trim(|| key.saturating_sub(9)..=key);
            assert!(cache.entries.len() <= ALWAYS_KEPT);
        }
        assert!((9_990..10_000).all(|key| cache.get(&key).is_some()));
    }

    #[test]
    fn a_small_scene_keeps_what_it_stops_drawing() {
        let mut cache = filled(ALWAYS_KEPT);
        assert!(!cache.trim(|| -> Vec<usize> { panic!("nothing to look for") }));
    }
}
