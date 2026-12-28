//! Memory admission: work acquires its estimate before it allocates and gives it back when done.
//! Requests are served first come, first served, so a large one is never starved.

use std::sync::{Condvar, Mutex};
use std::time::Duration;

use crate::Error;

pub(crate) struct Gate {
    capacity: u64,
    state: Mutex<State>,
    cv: Condvar,
}

struct State {
    free: u64,
    next_ticket: u64,
    serving: u64,
    abandoned: std::collections::BTreeSet<u64>,
}

fn advance(s: &mut State) {
    s.serving += 1;
    while s.abandoned.remove(&s.serving) {
        s.serving += 1;
    }
}

impl Gate {
    pub(crate) fn new(capacity: u64) -> Gate {
        Gate {
            capacity,
            state: Mutex::new(State {
                free: capacity,
                next_ticket: 0,
                serving: 0,
                abandoned: std::collections::BTreeSet::new(),
            }),
            cv: Condvar::new(),
        }
    }

    pub(crate) fn capacity(&self) -> u64 {
        self.capacity
    }

    /// Waits until `want` bytes are free (a request above the capacity waits for all of it and
    /// then runs alone). Returns `Cancelled` once `stop` says so while waiting.
    pub(crate) fn acquire(&self, want: u64, stop: &dyn Fn() -> bool) -> Result<Permit<'_>, Error> {
        let want = want.min(self.capacity);
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let ticket = s.next_ticket;
        s.next_ticket += 1;
        loop {
            if s.serving == ticket && s.free >= want {
                s.free -= want;
                advance(&mut s);
                self.cv.notify_all();
                return Ok(Permit { gate: self, held: want });
            }
            if stop() {
                // Give the turn away so nobody behind this ticket waits forever.
                if s.serving == ticket {
                    advance(&mut s);
                } else {
                    s.abandoned.insert(ticket);
                }
                self.cv.notify_all();
                return Err(Error::Cancelled);
            }
            s = self
                .cv
                .wait_timeout(s, Duration::from_millis(100))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// `want` bytes if they are free right now and nobody is waiting (a waiter was there first).
    /// For work that can run later or smaller instead of waiting.
    pub(crate) fn try_acquire(&self, want: u64) -> Option<Permit<'_>> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if s.serving != s.next_ticket || s.free < want {
            return None;
        }
        s.free -= want;
        Some(Permit { gate: self, held: want })
    }

    /// Takes the first task of `queue` whose memory is free, waiting until one fits. Tasks behind
    /// the first one may run before it, but only `patience` times in a row: then the first task
    /// gets the next memory that comes free. None once the queue is empty or `stop` says so.
    pub(crate) fn next_task(
        &self,
        queue: &Mutex<Queue>,
        patience: usize,
        stop: &dyn Fn() -> bool,
    ) -> Option<(usize, Permit<'_>)> {
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            {
                let mut q = queue.lock().unwrap_or_else(|e| e.into_inner());
                if q.tasks.is_empty() || stop() {
                    return None;
                }
                let reach = if q.passed < patience { q.tasks.len() } else { 1 };
                let fits = |&(want, _): &(u64, usize)| want.min(self.capacity) <= s.free;
                // Whoever waits for memory to finish a running task was there first.
                if s.serving == s.next_ticket
                    && let Some(at) = q.tasks[..reach].iter().position(fits)
                {
                    q.passed = if at == 0 { 0 } else { q.passed + 1 };
                    let (want, task) = q.tasks.remove(at);
                    let held = want.min(self.capacity);
                    s.free -= held;
                    return Some((task, Permit { gate: self, held }));
                }
            }
            s = self
                .cv
                .wait_timeout(s, Duration::from_millis(100))
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    fn release(&self, amount: u64) {
        if amount == 0 {
            return;
        }
        let mut s = self.state.lock().unwrap_or_else(|e| e.into_inner());
        s.free += amount;
        self.cv.notify_all();
    }
}

/// Tasks waiting for memory, `(bytes, task)`, in the order they should start.
pub(crate) struct Queue {
    tasks: Vec<(u64, usize)>,
    /// How many tasks in a row were started ahead of the first one.
    passed: usize,
}

impl Queue {
    pub(crate) fn new(tasks: Vec<(u64, usize)>) -> Queue {
        Queue { tasks, passed: 0 }
    }
}

pub(crate) struct Permit<'a> {
    gate: &'a Gate,
    held: u64,
}

impl Permit<'_> {
    pub(crate) fn held(&self) -> u64 {
        self.held
    }

    /// Keeps only `to` bytes (when the work now needs less, for example a blob after encoding).
    pub(crate) fn shrink(&mut self, to: u64) {
        if to < self.held {
            self.gate.release(self.held - to);
            self.held = to;
        }
    }
}

impl Drop for Permit<'_> {
    fn drop(&mut self) {
        self.gate.release(self.held);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Control;
    use std::sync::atomic::{AtomicU64, Ordering};

    #[test]
    fn permits_never_exceed_the_capacity() {
        let gate = Gate::new(100);
        let ctl = Control::new();
        let used = AtomicU64::new(0);
        let peak = AtomicU64::new(0);
        std::thread::scope(|s| {
            for i in 0..8u64 {
                let (gate, ctl, used, peak) = (&gate, &ctl, &used, &peak);
                s.spawn(move || {
                    for j in 0..20u64 {
                        let want = 10 + (i * 7 + j * 13) % 90;
                        let permit =
                            gate.acquire(want, &|| ctl.cancel.load(Ordering::Relaxed)).unwrap();
                        let now = used.fetch_add(want, Ordering::SeqCst) + want;
                        peak.fetch_max(now, Ordering::SeqCst);
                        std::thread::yield_now();
                        used.fetch_sub(want, Ordering::SeqCst);
                        drop(permit);
                    }
                });
            }
        });
        assert!(peak.load(Ordering::SeqCst) <= 100);
        // An oversized request runs alone instead of waiting forever.
        let p = gate.acquire(1_000, &|| false).unwrap();
        assert_eq!(p.held, 100);
    }

    #[test]
    fn shrink_returns_memory_and_cancel_ends_a_wait() {
        let gate = Gate::new(100);
        let ctl = Control::new();
        let mut big = gate.acquire(100, &|| false).unwrap();
        big.shrink(40);
        let small = gate.acquire(60, &|| false).unwrap();
        drop(small);
        std::thread::scope(|s| {
            let waiter =
                s.spawn(|| gate.acquire(100, &|| ctl.cancel.load(Ordering::Relaxed)).map(|_| ()));
            std::thread::sleep(Duration::from_millis(50));
            ctl.cancel.store(true, Ordering::Relaxed);
            assert!(matches!(waiter.join().unwrap(), Err(Error::Cancelled)));
        });
        drop(big);
    }

    #[test]
    fn small_tasks_fill_in_behind_a_large_one_but_do_not_starve_it() {
        let gate = Gate::new(100);
        let tasks = vec![(80, 0), (30, 1), (30, 2), (30, 3)];
        let queue = Mutex::new(Queue::new(tasks));
        let go = || false;
        let busy = gate.acquire(40, &go).unwrap();
        let (a, first) = gate.next_task(&queue, 2, &go).unwrap();
        let (b, second) = gate.next_task(&queue, 2, &go).unwrap();
        assert_eq!((a, b), (1, 2));
        drop(first);
        // Task 3 would fit, but the large one has waited long enough.
        std::thread::scope(|s| {
            let waiter = s.spawn(|| gate.next_task(&queue, 2, &go).map(|t| t.0));
            std::thread::sleep(Duration::from_millis(50));
            assert_eq!(queue.lock().unwrap().tasks.len(), 2);
            drop((busy, second));
            assert_eq!(waiter.join().unwrap(), Some(0));
        });
        assert_eq!(gate.next_task(&queue, 2, &go).unwrap().0, 3);
        assert!(gate.next_task(&queue, 2, &go).is_none());
    }

    #[test]
    fn try_acquire_takes_only_free_memory_and_never_jumps_a_waiter() {
        let gate = Gate::new(100);
        let a = gate.try_acquire(60).unwrap();
        assert!(gate.try_acquire(41).is_none());
        let b = gate.try_acquire(40).unwrap();
        assert!(gate.try_acquire(1).is_none());
        drop(a);
        std::thread::scope(|s| {
            // A waiter for 80 while 60 are free: nobody takes the 60 from under it.
            let waiter = s.spawn(|| gate.acquire(80, &|| false).map(|_| ()));
            while gate.state.lock().unwrap().next_ticket == 0 {
                std::thread::yield_now();
            }
            assert!(gate.try_acquire(10).is_none());
            drop(b);
            waiter.join().unwrap().unwrap();
        });
        assert!(gate.try_acquire(100).is_some());
    }
}
