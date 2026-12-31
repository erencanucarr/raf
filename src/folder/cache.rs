struct Slot<K, V> {
    key: K,
    value: V,
    weight: usize,
}

pub struct LruCache<K, V> {
    max_items: usize,
    max_weight: usize,
    slots: Vec<Slot<K, V>>,
}

impl<K: PartialEq, V> LruCache<K, V> {
    pub fn new(max_items: usize, max_weight: usize) -> Self {
        Self {
            max_items,
            max_weight,
            slots: Vec::new(),
        }
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn total_weight(&self) -> usize {
        self.slots.iter().map(|slot| slot.weight).sum()
    }

    fn position(&self, key: &K) -> Option<usize> {
        self.slots.iter().position(|slot| slot.key == *key)
    }

    pub fn get(&mut self, key: &K) -> Option<&V> {
        let position = self.position(key)?;
        let slot = self.slots.remove(position);
        self.slots.push(slot);
        self.slots.last().map(|slot| &slot.value)
    }

    pub fn insert(&mut self, key: K, value: V, weight: usize) -> Option<V> {
        let replaced = self.remove(&key);
        self.slots.push(Slot { key, value, weight });
        replaced
    }

    pub fn set_weight(&mut self, key: &K, weight: usize) {
        if let Some(position) = self.position(key) {
            self.slots[position].weight = weight;
        }
    }

    pub fn remove(&mut self, key: &K) -> Option<V> {
        let position = self.position(key)?;
        Some(self.slots.remove(position).value)
    }

    pub fn set_limits(&mut self, max_items: usize, max_weight: usize) {
        self.max_items = max_items;
        self.max_weight = max_weight;
    }

    fn over_budget(&self) -> bool {
        self.slots.len() > self.max_items || self.total_weight() > self.max_weight
    }

    pub fn evict(&mut self, is_evictable: impl Fn(&V) -> bool) -> Vec<V> {
        let mut evicted = Vec::new();
        while self.over_budget() {
            let Some(position) = self.slots.iter().position(|slot| is_evictable(&slot.value))
            else {
                break;
            };
            evicted.push(self.slots.remove(position).value);
        }
        evicted
    }

    /// Takes out every evictable item, however far under budget the cache is.
    pub fn evict_all(&mut self, is_evictable: impl Fn(&V) -> bool) -> Vec<V> {
        let taken = self.slots.extract_if(.., |slot| is_evictable(&slot.value));
        taken.map(|slot| slot.value).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn evict_all<K: PartialEq, V>(cache: &mut LruCache<K, V>) -> Vec<V> {
        cache.evict(|_| true)
    }

    #[test]
    fn evicts_the_least_recently_used_item() {
        let mut cache = LruCache::new(2, usize::MAX);
        cache.insert("a", 1, 0);
        cache.insert("b", 2, 0);
        cache.insert("c", 3, 0);
        assert_eq!(evict_all(&mut cache), [1]);
        assert_eq!(cache.len(), 2);
        assert!(cache.get(&"a").is_none());
    }

    #[test]
    fn get_refreshes_recency() {
        let mut cache = LruCache::new(2, usize::MAX);
        cache.insert("a", 1, 0);
        cache.insert("b", 2, 0);
        assert_eq!(cache.get(&"a"), Some(&1));
        cache.insert("c", 3, 0);
        assert_eq!(evict_all(&mut cache), [2]);
        assert_eq!(cache.get(&"a"), Some(&1));
        assert_eq!(cache.get(&"c"), Some(&3));
    }

    #[test]
    fn weight_budget_evicts_until_it_fits() {
        let mut cache = LruCache::new(10, 100);
        cache.insert("a", 1, 60);
        cache.insert("b", 2, 30);
        cache.insert("c", 3, 50);
        assert_eq!(evict_all(&mut cache), [1]);
        assert_eq!(cache.total_weight(), 80);
    }

    #[test]
    fn weight_can_change_after_insertion() {
        let mut cache = LruCache::new(10, 100);
        cache.insert("a", 1, 0);
        cache.insert("b", 2, 0);
        assert!(evict_all(&mut cache).is_empty());
        cache.set_weight(&"b", 150);
        assert_eq!(evict_all(&mut cache), [1, 2]);
        assert_eq!(cache.len(), 0);
    }

    #[test]
    fn pinned_items_survive_eviction() {
        let mut cache = LruCache::new(1, usize::MAX);
        cache.insert("a", 1, 0);
        cache.insert("b", 2, 0);
        cache.insert("c", 3, 0);
        assert!(cache.evict(|_| false).is_empty());
        assert_eq!(cache.len(), 3);
        assert_eq!(cache.evict(|value| *value != 1), [2, 3]);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(&"a"), Some(&1));
    }

    #[test]
    fn lowering_the_limits_evicts_on_the_next_pass() {
        let mut cache = LruCache::new(4, usize::MAX);
        cache.insert("a", 1, 10);
        cache.insert("b", 2, 10);
        cache.insert("c", 3, 10);
        assert!(evict_all(&mut cache).is_empty());
        cache.set_limits(2, usize::MAX);
        assert_eq!(evict_all(&mut cache), [1]);
        cache.set_limits(2, 10);
        assert_eq!(evict_all(&mut cache), [2]);
    }

    #[test]
    fn evict_all_ignores_the_budget_but_keeps_pinned_items() {
        let mut cache = LruCache::new(10, usize::MAX);
        cache.insert("a", 1, 0);
        cache.insert("b", 2, 0);
        cache.insert("c", 3, 0);
        assert_eq!(cache.evict_all(|value| *value != 2), [1, 3]);
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.get(&"b"), Some(&2));
    }

    #[test]
    fn insert_replaces_an_existing_key() {
        let mut cache = LruCache::new(4, usize::MAX);
        cache.insert("a", 1, 5);
        assert_eq!(cache.insert("a", 2, 7), Some(1));
        assert_eq!(cache.len(), 1);
        assert_eq!(cache.total_weight(), 7);
        assert_eq!(cache.remove(&"a"), Some(2));
        assert_eq!(cache.remove(&"a"), None);
    }
}
