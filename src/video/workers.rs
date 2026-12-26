//! Shared cap for vside CPU color/reconstruction workers, including callers.
//! Never nest acquisitions; release before downstream presentation work.
use std::sync::{Condvar, Mutex, OnceLock};
pub(super) struct Budget {
    available: Mutex<usize>,
    changed: Condvar,
    pub(super) capacity: usize,
}
pub(super) struct Permit<'a> {
    budget: &'a Budget,
    pub(super) count: usize,
}
impl Budget {
    pub(super) fn acquire(&self, wanted: usize) -> Permit<'_> {
        let mut available = self.available.lock().unwrap_or_else(|e| e.into_inner());
        while *available == 0 {
            available = self
                .changed
                .wait(available)
                .unwrap_or_else(|e| e.into_inner());
        }
        let count = (*available).min(wanted.clamp(1, self.capacity));
        *available -= count;
        Permit {
            budget: self,
            count,
        }
    }
}
impl Drop for Permit<'_> {
    fn drop(&mut self) {
        *self
            .budget
            .available
            .lock()
            .unwrap_or_else(|e| e.into_inner()) += self.count;
        self.budget.changed.notify_all();
    }
}
pub(super) fn budget() -> &'static Budget {
    static BUDGET: OnceLock<Budget> = OnceLock::new();
    BUDGET.get_or_init(|| {
        // Every core the OS grants. Workers pull small tiles from a shared
        // queue, so cores slowed by other work simply take fewer of them.
        let capacity = std::thread::available_parallelism().map_or(1, |n| n.get());
        Budget {
            available: Mutex::new(capacity),
            changed: Condvar::new(),
            capacity,
        }
    })
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn permits_are_bounded_shared_and_restored() {
        let budget = Budget {
            available: Mutex::new(2),
            changed: Condvar::new(),
            capacity: 2,
        };
        let a = budget.acquire(1);
        let b = budget.acquire(4);
        assert_eq!((a.count, b.count), (1, 1));
        assert_eq!(*budget.available.lock().unwrap(), 0);
        drop(a);
        drop(b);
        let all = budget.acquire(8);
        assert_eq!(all.count, 2);
        drop(all);
        assert_eq!(*budget.available.lock().unwrap(), 2);
        assert_eq!(budget.acquire(0).count, 1);
    }
    #[test]
    fn concurrent_color_work_never_exceeds_shared_capacity() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let budget = Budget {
            available: Mutex::new(2),
            changed: Condvar::new(),
            capacity: 2,
        };
        let active = AtomicUsize::new(0);
        std::thread::scope(|scope| {
            for _ in 0..8 {
                scope.spawn(|| {
                    let permit = budget.acquire(2);
                    assert!(active.fetch_add(permit.count, Ordering::SeqCst) + permit.count <= 2);
                    std::thread::yield_now();
                    active.fetch_sub(permit.count, Ordering::SeqCst);
                });
            }
        });
        assert_eq!(active.load(Ordering::SeqCst), 0);
        assert_eq!(*budget.available.lock().unwrap(), 2);
    }
}
