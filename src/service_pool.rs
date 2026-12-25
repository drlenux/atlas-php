//! Concurrent access to [`AtlasService`] for HTTP/MCP.
//!
//! One libpq connection cannot run overlapping queries, so each slot owns a service
//! (and thus a connection). Callers take any free slot; the indexer uses a separate
//! service so a long publication does not stall MCP reads.
use crate::{panic_guard, service::AtlasService};
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc, Mutex, MutexGuard,
};

/// Round-robin pool of `AtlasService` slots for parallel MCP/API reads.
pub struct ServicePool {
    slots: Vec<Mutex<AtlasService>>,
    next: AtomicUsize,
}

impl ServicePool {
    pub fn new(services: Vec<AtlasService>) -> Arc<Self> {
        assert!(
            !services.is_empty(),
            "ServicePool requires at least one AtlasService"
        );
        Arc::new(Self {
            slots: services.into_iter().map(Mutex::new).collect(),
            next: AtomicUsize::new(0),
        })
    }

    /// Single-slot pool (in-memory tests, stdio-like serial use).
    pub fn one(service: AtlasService) -> Arc<Self> {
        Self::new(vec![service])
    }

    pub fn len(&self) -> usize {
        self.slots.len()
    }

    pub fn is_empty(&self) -> bool {
        self.slots.is_empty()
    }

    pub fn is_poisoned(&self) -> bool {
        self.slots.iter().any(Mutex::is_poisoned)
    }

    /// Lock any free slot; prefers the next round-robin index, then scans.
    pub fn lock(&self) -> MutexGuard<'_, AtlasService> {
        let start = self.next.fetch_add(1, Ordering::Relaxed) % self.slots.len();
        // Fast path: try each slot without blocking so a busy grep does not stall others.
        if let Some(guard) = self.free_slot(start) {
            return guard;
        }
        // All busy: block on the preferred slot.
        panic_guard::lock(&self.slots[start])
    }

    /// A free slot, or `None` when every one is busy.
    pub fn try_lock(&self) -> Option<MutexGuard<'_, AtlasService>> {
        self.free_slot(self.next.fetch_add(1, Ordering::Relaxed) % self.slots.len())
    }

    fn free_slot(&self, start: usize) -> Option<MutexGuard<'_, AtlasService>> {
        for offset in 0..self.slots.len() {
            let index = (start + offset) % self.slots.len();
            match self.slots[index].try_lock() {
                Ok(guard) => return Some(guard),
                Err(std::sync::TryLockError::Poisoned(poisoned)) => {
                    return Some(poisoned.into_inner());
                }
                Err(std::sync::TryLockError::WouldBlock) => {}
            }
        }
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::repository::MemoryRepository;
    use std::time::{Duration, Instant};

    #[test]
    fn two_slots_are_held_concurrently() {
        let pool = ServicePool::new(vec![
            AtlasService::new(Box::new(MemoryRepository::new())),
            AtlasService::new(Box::new(MemoryRepository::new())),
        ]);
        let first = pool.lock();
        let started = Instant::now();
        let second = pool.lock();
        assert!(
            started.elapsed() < Duration::from_millis(50),
            "second slot must not wait on the first"
        );
        drop((first, second));
    }

    #[test]
    fn one_slot_serializes_callers() {
        let pool = ServicePool::one(AtlasService::new(Box::new(MemoryRepository::new())));
        let held = pool.lock();
        let pool2 = Arc::clone(&pool);
        let (ready, wait) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            ready.send(()).unwrap();
            let _guard = pool2.lock();
        });
        wait.recv().unwrap();
        std::thread::sleep(Duration::from_millis(30));
        assert!(
            !worker.is_finished(),
            "worker should block on the only slot"
        );
        drop(held);
        worker.join().unwrap();
    }
}
