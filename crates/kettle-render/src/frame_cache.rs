//! Memo tables for per-cell results that stay valid across frames.

use std::collections::HashMap;
use std::hash::Hash;

/// The most entries one generation holds. A frame that needs more rotates
/// early and recomputes the excess, so memory stays under two generations.
const GENERATION_CAP: usize = 1 << 16;

/// A generation this much larger than the one before it gives the memory
/// back, so a busy screen does not pin its peak once it has gone.
const SHRINK_FACTOR: usize = 4;
const MIN_RETAINED: usize = 1024;

/// A memo of pure results kept in two generations: what this frame used and
/// what the frame before it used. A hit in the older generation moves the
/// entry forward, and [`Self::end_frame`] drops whatever the last frame did
/// not touch. A static screen within the generation cap therefore costs one hit
/// per cell, and memory follows what is on screen.
pub(crate) struct FrameCache<K, V> {
    current: HashMap<K, V>,
    previous: HashMap<K, V>,
    cap: usize,
    /// Misses counted by test builds.
    pub(crate) misses: usize,
}

impl<K, V> Default for FrameCache<K, V> {
    fn default() -> Self {
        Self {
            current: HashMap::new(),
            previous: HashMap::new(),
            cap: GENERATION_CAP,
            misses: 0,
        }
    }
}

impl<K: Copy + Eq + Hash, V: Copy> FrameCache<K, V> {
    pub(crate) fn get(&mut self, key: &K) -> Option<V> {
        if let Some(value) = self.current.get(key) {
            return Some(*value);
        }
        let previous = self.previous.remove(key);
        if cfg!(test) && previous.is_none() {
            self.misses += 1;
        }
        let value = previous?;
        self.insert(*key, value);
        Some(value)
    }

    pub(crate) fn insert(&mut self, key: K, value: V) {
        if self.current.len() >= self.cap {
            self.rotate();
        }
        self.current.insert(key, value);
    }

    /// Start the next frame: entries this frame did not use are dropped at
    /// the end of the next one.
    pub(crate) fn end_frame(&mut self) {
        self.rotate();
    }

    fn rotate(&mut self) {
        std::mem::swap(&mut self.current, &mut self.previous);
        self.current.clear();
        let kept = self.previous.len().max(MIN_RETAINED);
        if self.current.capacity() > kept.saturating_mul(SHRINK_FACTOR) {
            self.current.shrink_to(kept);
        }
    }

    #[cfg(test)]
    pub(crate) fn clear(&mut self) {
        self.current.clear();
        self.previous.clear();
    }

    #[cfg(test)]
    pub(crate) fn len(&self) -> usize {
        self.current.len() + self.previous.len()
    }

    #[cfg(test)]
    fn with_cap(cap: usize) -> Self {
        Self {
            cap,
            ..Self::default()
        }
    }

    #[cfg(test)]
    fn capacity(&self) -> usize {
        self.current.capacity() + self.previous.capacity()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_static_frame_hits_every_key_on_the_next_frame() {
        let mut cache = FrameCache::default();
        for key in 0..10_000u32 {
            assert_eq!(cache.get(&key), None);
            cache.insert(key, key * 2);
        }
        assert_eq!(cache.misses, 10_000);
        for _ in 0..3 {
            cache.end_frame();
            cache.misses = 0;
            for key in 0..10_000u32 {
                assert_eq!(cache.get(&key), Some(key * 2));
            }
            assert_eq!(cache.misses, 0);
            assert_eq!(cache.len(), 10_000);
        }
    }

    #[test]
    fn keys_a_frame_did_not_use_are_dropped_after_the_next() {
        let mut cache = FrameCache::default();
        cache.insert(1u32, 1u32);
        cache.insert(2, 2);
        cache.end_frame();
        assert_eq!(cache.get(&1), Some(1));
        cache.end_frame();
        assert_eq!(cache.get(&1), Some(1));
        assert_eq!(cache.get(&2), None, "unused for a whole frame");
        assert_eq!(cache.len(), 1);
    }

    #[test]
    fn a_frame_past_the_cap_stays_within_two_generations() {
        let mut cache = FrameCache::with_cap(100);
        for key in 0..1000u32 {
            if cache.get(&key).is_none() {
                cache.insert(key, key);
            }
            assert!(cache.len() <= 200, "{key}: {}", cache.len());
        }
        // The newest keys are kept.
        assert_eq!(cache.get(&999), Some(999));
    }

    #[test]
    fn a_quieter_screen_gives_back_a_busy_one_memory() {
        let mut cache = FrameCache::default();
        for key in 0..50_000u32 {
            cache.insert(key, key);
        }
        let busy = cache.capacity();
        for _ in 0..3 {
            cache.end_frame();
            cache.get(&7);
        }
        assert!(
            cache.capacity() * 8 < busy,
            "{} of {busy} retained",
            cache.capacity()
        );
        assert_eq!(cache.get(&7), Some(7));
    }
}
