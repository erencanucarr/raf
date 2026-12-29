use std::time::{Duration, Instant};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct BatchPolicy {
    pub first_size: usize,
    pub max_size: usize,
    pub first_delay: Duration,
    pub delay: Duration,
}

impl Default for BatchPolicy {
    fn default() -> Self {
        Self {
            first_size: 256,
            max_size: 8192,
            first_delay: Duration::from_millis(8),
            delay: Duration::from_millis(40),
        }
    }
}

pub struct Batcher<T> {
    policy: BatchPolicy,
    pending: Vec<T>,
    target_size: usize,
    deadline: Instant,
}

impl<T> Batcher<T> {
    pub fn new(policy: BatchPolicy, now: Instant) -> Self {
        Self {
            policy,
            pending: Vec::with_capacity(policy.first_size),
            target_size: policy.first_size.max(1),
            deadline: now + policy.first_delay,
        }
    }

    pub fn push(&mut self, item: T, now: Instant) -> Option<Vec<T>> {
        self.pending.push(item);
        if self.pending.len() < self.target_size && now < self.deadline {
            return None;
        }
        self.target_size = (self.target_size * 2).min(self.policy.max_size.max(1));
        self.deadline = now + self.policy.delay;
        Some(std::mem::replace(
            &mut self.pending,
            Vec::with_capacity(self.target_size),
        ))
    }

    pub fn due(&mut self, now: Instant) -> Option<Vec<T>> {
        if self.pending.is_empty() || now < self.deadline {
            return None;
        }
        self.deadline = now + self.policy.delay;
        Some(std::mem::take(&mut self.pending))
    }

    pub fn finish(self) -> Option<Vec<T>> {
        (!self.pending.is_empty()).then_some(self.pending)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn policy() -> BatchPolicy {
        BatchPolicy {
            first_size: 2,
            max_size: 8,
            first_delay: Duration::from_millis(10),
            delay: Duration::from_millis(50),
        }
    }

    fn batch_sizes(count: usize, policy: BatchPolicy) -> Vec<usize> {
        let now = Instant::now();
        let mut batcher = Batcher::new(policy, now);
        let mut sizes = Vec::new();
        for item in 0..count {
            sizes.extend(batcher.push(item, now).map(|batch| batch.len()));
        }
        sizes.extend(batcher.finish().map(|batch| batch.len()));
        sizes
    }

    #[test]
    fn batches_grow_until_the_maximum() {
        assert_eq!(batch_sizes(31, policy()), [2, 4, 8, 8, 8, 1]);
    }

    #[test]
    fn every_item_is_delivered_once_in_order() {
        let now = Instant::now();
        let mut batcher = Batcher::new(policy(), now);
        let mut delivered = Vec::new();
        for item in 0..100 {
            delivered.extend(batcher.push(item, now).into_iter().flatten());
        }
        delivered.extend(batcher.finish().into_iter().flatten());
        assert_eq!(delivered, (0..100).collect::<Vec<_>>());
    }

    #[test]
    fn empty_listing_delivers_nothing() {
        assert_eq!(batch_sizes(0, policy()), Vec::<usize>::new());
    }

    #[test]
    fn slow_source_flushes_on_the_deadline() {
        let start = Instant::now();
        let mut batcher = Batcher::new(policy(), start);
        assert_eq!(batcher.push(1, start + Duration::from_millis(5)), None);
        let flushed = batcher.push(2, start + Duration::from_millis(5));
        assert_eq!(flushed, Some(vec![1, 2]));

        let later = start + Duration::from_millis(20);
        assert_eq!(batcher.push(3, later), None);
        let flushed = batcher.push(4, later + Duration::from_millis(60));
        assert_eq!(flushed, Some(vec![3, 4]));
    }

    #[test]
    fn first_item_flushes_alone_after_the_first_delay() {
        let start = Instant::now();
        let mut batcher = Batcher::new(policy(), start);
        let flushed = batcher.push(1, start + Duration::from_millis(11));
        assert_eq!(flushed, Some(vec![1]));
    }

    #[test]
    fn a_waiting_item_leaves_once_its_deadline_passes() {
        let start = Instant::now();
        let mut batcher = Batcher::new(policy(), start);
        assert_eq!(batcher.due(start + Duration::from_millis(20)), None);
        assert_eq!(batcher.push(1, start), None);
        assert_eq!(batcher.due(start + Duration::from_millis(5)), None);
        assert_eq!(
            batcher.due(start + Duration::from_millis(11)),
            Some(vec![1])
        );
        assert_eq!(batcher.due(start + Duration::from_millis(100)), None);
        assert_eq!(batcher.finish(), None);
    }

    #[test]
    fn zero_sizes_do_not_stall() {
        let policy = BatchPolicy {
            first_size: 0,
            max_size: 0,
            ..policy()
        };
        assert_eq!(batch_sizes(3, policy), [1, 1, 1]);
    }
}
