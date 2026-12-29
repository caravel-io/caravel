//! What keeps one address, or one host, from taking all there is.

use std::collections::HashMap;
use std::hash::Hash;
use std::net::IpAddr;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

/// A lock that a panic elsewhere cannot break for good.
pub fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whom an address belongs to. Anyone with IPv6 has a whole /64.
pub fn owner(address: IpAddr) -> IpAddr {
    match address.to_canonical() {
        IpAddr::V6(v6) => {
            let mut parts = v6.segments();
            parts[4..].fill(0);
            IpAddr::V6(parts.into())
        }
        v4 => v4,
    }
}

/// Counts what each address, or each host, did in the last minute or so.
pub struct Rate<K> {
    most: u32,
    counts: Mutex<HashMap<K, (u32, Instant)>>,
}

const WINDOW: Duration = Duration::from_secs(60);
/// So that many of them cannot fill the memory.
const MOST_COUNTED: usize = 100_000;

impl<K: Eq + Hash> Rate<K> {
    pub fn new(most: u32) -> Self {
        Self {
            most,
            counts: Mutex::default(),
        }
    }

    pub fn is_over(&self, who: &K) -> bool {
        let counts = lock(&self.counts);
        let count = counts.get(who);
        count.is_some_and(|(n, since)| *n >= self.most && since.elapsed() < WINDOW)
    }

    pub fn count(&self, who: K) {
        let mut counts = lock(&self.counts);
        if counts.len() >= MOST_COUNTED {
            counts.retain(|_, (_, since)| since.elapsed() < WINDOW);
            if counts.len() >= MOST_COUNTED {
                counts.clear();
            }
        }
        let entry = counts.entry(who).or_insert((0, Instant::now()));
        if entry.1.elapsed() >= WINDOW {
            *entry = (0, Instant::now());
        }
        entry.0 = entry.0.saturating_add(1);
    }
}

/// How much is going on at once, in all and for each key.
pub struct Slots<K: Eq + Hash + Clone> {
    each: usize,
    all: usize,
    taken: Mutex<(usize, HashMap<K, usize>)>,
}

impl<K: Eq + Hash + Clone> Slots<K> {
    pub fn new(each: usize, all: usize) -> Arc<Self> {
        Arc::new(Self {
            each,
            all,
            taken: Mutex::new((0, HashMap::new())),
        })
    }

    /// A place, until it is dropped. `None` if there is none left.
    pub fn take(self: &Arc<Self>, key: K) -> Option<Slot<K>> {
        let mut taken = lock(&self.taken);
        let (all, each) = &mut *taken;
        let mine = each.get(&key).copied().unwrap_or(0);
        if *all >= self.all || mine >= self.each {
            return None;
        }
        *all += 1;
        each.insert(key.clone(), mine + 1);
        Some(Slot(Arc::new(Taken {
            slots: self.clone(),
            key,
        })))
    }
}

/// Can be cloned, and is one place until the last of them is dropped.
#[derive(Clone)]
pub struct Slot<K: Eq + Hash + Clone>(#[allow(dead_code)] Arc<Taken<K>>);

struct Taken<K: Eq + Hash + Clone> {
    slots: Arc<Slots<K>>,
    key: K,
}

impl<K: Eq + Hash + Clone> Drop for Taken<K> {
    fn drop(&mut self) {
        let mut taken = lock(&self.slots.taken);
        let (all, each) = &mut *taken;
        *all = all.saturating_sub(1);
        if let Some(n) = each.get_mut(&self.key) {
            *n -= 1;
            if *n == 0 {
                each.remove(&self.key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn one_address_cannot_use_up_the_tries_of_another() {
        let rate = Rate::new(2);
        let ip = |text: &str| owner(text.parse().unwrap());
        rate.count(ip("2001:db8::1"));
        assert!(!rate.is_over(&ip("2001:db8::1")));
        rate.count(ip("2001:db8::2"));
        assert!(rate.is_over(&ip("2001:db8::3")), "the same /64");
        assert!(!rate.is_over(&ip("2001:db8:0:1::1")));
        rate.count(ip("10.0.0.1"));
        rate.count(ip("::ffff:10.0.0.1"));
        assert!(rate.is_over(&ip("10.0.0.1")) && !rate.is_over(&ip("10.0.0.2")));
    }

    #[test]
    fn slots_are_given_back() {
        let slots = Slots::new(1, 2);
        let a = slots.take("a").unwrap();
        assert!(slots.take("a").is_none());
        let b = slots.take("b").unwrap();
        assert!(slots.take("c").is_none());
        drop(a);
        let c = slots.take("c").unwrap();
        drop((b, c));
        assert!(lock(&slots.taken).1.is_empty());
        assert!(slots.take("a").is_some());
    }
}
