//! A bounded gate for concurrent executions.
//!
//! Parallel verification is a goal, but unbounded parallelism is a
//! denial-of-service: every execution holds threads, pipes and a process tree.
//! This gate is a counting semaphore over a fixed capacity - no worker is
//! created per request, no queue grows without bound, and a permit is released
//! exactly once, on drop.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

struct GateState {
    capacity: usize,
    available: Mutex<usize>,
    released: Condvar,
}

/// Shared limit on concurrent executions.
#[derive(Clone)]
pub struct ExecutionGate {
    state: Arc<GateState>,
}

impl ExecutionGate {
    /// A gate allowing at most `capacity` concurrent executions.
    pub fn new(capacity: usize) -> Self {
        let capacity = capacity.max(1);
        Self {
            state: Arc::new(GateState {
                capacity,
                available: Mutex::new(capacity),
                released: Condvar::new(),
            }),
        }
    }

    pub fn capacity(&self) -> usize {
        self.state.capacity
    }

    pub fn available(&self) -> usize {
        *self
            .state
            .available
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Wait for a permit. The wait is bounded by the gate's own capacity, not
    /// by a queue: permits are handed to waiters in arrival order.
    pub fn acquire(&self) -> ExecutionPermit {
        let mut available = self
            .state
            .available
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *available == 0 {
            available = self
                .state
                .released
                .wait(available)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
        }
        *available -= 1;
        ExecutionPermit {
            state: Arc::clone(&self.state),
        }
    }

    /// Take a permit if one is free right now.
    pub fn try_acquire(&self) -> Option<ExecutionPermit> {
        let mut available = self
            .state
            .available
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if *available == 0 {
            return None;
        }
        *available -= 1;
        Some(ExecutionPermit {
            state: Arc::clone(&self.state),
        })
    }

    /// Wait for a permit at most `timeout`.
    pub fn acquire_timeout(&self, timeout: Duration) -> Option<ExecutionPermit> {
        let deadline = Instant::now() + timeout;
        let mut available = self
            .state
            .available
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        while *available == 0 {
            let remaining = deadline.checked_duration_since(Instant::now())?;
            let (guard, _) = self
                .state
                .released
                .wait_timeout(available, remaining)
                .unwrap_or_else(|poisoned| poisoned.into_inner());
            available = guard;
        }
        *available -= 1;
        Some(ExecutionPermit {
            state: Arc::clone(&self.state),
        })
    }
}

impl std::fmt::Debug for ExecutionGate {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ExecutionGate")
            .field("capacity", &self.capacity())
            .field("available", &self.available())
            .finish()
    }
}

/// One held slot; releasing happens on drop, exactly once.
pub struct ExecutionPermit {
    state: Arc<GateState>,
}

impl Drop for ExecutionPermit {
    fn drop(&mut self) {
        let mut available = self
            .state
            .available
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        *available += 1;
        self.state.released.notify_one();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_gate_bounds_concurrency_and_releases_on_drop() {
        let gate = ExecutionGate::new(2);
        assert_eq!(gate.capacity(), 2);
        let first = gate.acquire();
        let second = gate.acquire();
        assert_eq!(gate.available(), 0);
        assert!(gate.try_acquire().is_none());
        assert!(gate.acquire_timeout(Duration::from_millis(50)).is_none());
        drop(first);
        assert_eq!(gate.available(), 1);
        let third = gate.acquire_timeout(Duration::from_secs(1)).unwrap();
        assert_eq!(gate.available(), 0);
        drop(second);
        drop(third);
        assert_eq!(gate.available(), 2);
    }

    #[test]
    fn a_zero_capacity_gate_still_allows_one_execution() {
        let gate = ExecutionGate::new(0);
        assert_eq!(gate.capacity(), 1);
        let permit = gate.acquire();
        assert!(gate.try_acquire().is_none());
        drop(permit);
        assert!(gate.try_acquire().is_some());
    }

    #[test]
    fn waiting_threads_are_woken_in_turn() {
        let gate = ExecutionGate::new(1);
        let held = gate.acquire();
        let waiting = gate.clone();
        let handle = std::thread::spawn(move || {
            let permit = waiting.acquire();
            drop(permit);
            1
        });
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(gate.available(), 0);
        drop(held);
        assert_eq!(handle.join().unwrap(), 1);
        assert_eq!(gate.available(), 1);
    }
}
