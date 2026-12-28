//! Minimal persistent thread pool for parallelizing a single `Model::run`.
//!
//! Workers park on a `Condvar` (0% CPU) between calls. Inside [`Team::session`], a mutex
//! serializes callers on this `Model` instance while workers spin on an atomic generation
//! counter so each per-layer barrier costs under a microsecond.

use std::panic::{catch_unwind, AssertUnwindSafe};
use std::sync::atomic::{AtomicBool, AtomicPtr, AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::thread::{self, JoinHandle};

type JobFn = unsafe fn(*const (), usize);

#[derive(Debug)]
struct Shared {
    n_threads: AtomicUsize,
    /// Bumped each time a new parallel job starts inside an active session.
    gen: AtomicUsize,
    /// Number of workers that have finished the current job (including main thread).
    done: AtomicUsize,
    /// Whether main thread is currently inside a session (workers spin instead of parking).
    active: AtomicBool,
    /// Set on drop so workers exit cleanly.
    shutdown: AtomicBool,
    /// Current job function pointer (valid only while `done < n_threads`).
    job_fn: AtomicPtr<()>,
    /// Current job context pointer (valid only while `done < n_threads`).
    job_ctx: AtomicPtr<()>,
    /// Park/wake lock used only at session start/end and startup.
    wake_lock: Mutex<usize>,
    wake_cv: Condvar,
}

/// Persistent worker pool owned by one [`crate::model::Model`] instance.
#[derive(Debug)]
pub struct Team {
    shared: Arc<Shared>,
    workers: Vec<JoinHandle<()>>,
    /// Serializes concurrent `Model::run` calls so only one session uses the pool at a time.
    session_lock: Mutex<()>,
}

impl Team {
    /// Creates a pool with up to `n_threads` total threads (`n_threads - 1` workers).
    /// When `n_threads <= 1`, no background threads are spawned.
    pub fn new(n_threads: usize) -> Self {
        let n_threads = n_threads.max(1);
        let shared = Arc::new(Shared {
            n_threads: AtomicUsize::new(1),
            gen: AtomicUsize::new(0),
            done: AtomicUsize::new(1),
            active: AtomicBool::new(false),
            shutdown: AtomicBool::new(false),
            job_fn: AtomicPtr::new(std::ptr::null_mut()),
            job_ctx: AtomicPtr::new(std::ptr::null_mut()),
            wake_lock: Mutex::new(0),
            wake_cv: Condvar::new(),
        });
        let mut workers = Vec::with_capacity(n_threads - 1);
        // Hold `wake_lock` while spawning so workers wait cleanly until `n_threads` is set.
        {
            let _lock = shared.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
            for tid in 1..n_threads {
                let s = Arc::clone(&shared);
                match thread::Builder::new()
                    .name(format!("tdt-corr-{tid}"))
                    .spawn(move || worker_loop(&s, tid))
                {
                    Ok(handle) => workers.push(handle),
                    Err(_) => break,
                }
            }
            let actual = workers.len() + 1;
            shared.n_threads.store(actual, Ordering::Release);
            shared.done.store(actual, Ordering::Release);
        }
        Self {
            shared,
            workers,
            session_lock: Mutex::new(()),
        }
    }

    /// Number of threads in this pool (including the calling thread).
    #[inline]
    pub fn n_threads(&self) -> usize {
        self.shared.n_threads.load(Ordering::Relaxed)
    }

    /// Exclusively enters a worker session for the duration of `f`, keeping workers awake
    /// so repeated [`Session::run`] calls avoid OS wake latency.
    pub fn session<R>(&self, f: impl FnOnce(&Session<'_>) -> R) -> R {
        let _serial: MutexGuard<'_, ()> =
            self.session_lock.lock().unwrap_or_else(|e| e.into_inner());
        let n = self.shared.n_threads.load(Ordering::Relaxed);
        if n <= 1 {
            return f(&Session {
                shared: &self.shared,
                n_threads: 1,
            });
        }
        self.shared.active.store(true, Ordering::Release);
        {
            let mut epoch = self
                .shared
                .wake_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *epoch = epoch.wrapping_add(1);
            self.shared.wake_cv.notify_all();
        }
        let guard = SessionGuard {
            shared: &self.shared,
        };
        f(&Session {
            shared: guard.shared,
            n_threads: n,
        })
    }
}

impl Drop for Team {
    fn drop(&mut self) {
        if self.workers.is_empty() {
            return;
        }
        let _serial = self.session_lock.lock().unwrap_or_else(|e| e.into_inner());
        self.shared.shutdown.store(true, Ordering::Release);
        self.shared.active.store(true, Ordering::Release);
        {
            let mut epoch = self
                .shared
                .wake_lock
                .lock()
                .unwrap_or_else(|e| e.into_inner());
            *epoch = epoch.wrapping_add(1);
            self.shared.wake_cv.notify_all();
        }
        for handle in self.workers.drain(..) {
            let _ = handle.join();
        }
    }
}

struct SessionGuard<'a> {
    shared: &'a Shared,
}

impl Drop for SessionGuard<'_> {
    fn drop(&mut self) {
        self.shared.active.store(false, Ordering::Release);
    }
}

/// Ensures main thread waits for all workers even if `f(0)` unwinds.
struct WaitGuard<'a> {
    shared: &'a Shared,
    n: usize,
}

impl Drop for WaitGuard<'_> {
    fn drop(&mut self) {
        self.shared.done.fetch_add(1, Ordering::Release);
        while self.shared.done.load(Ordering::Acquire) < self.n {
            std::hint::spin_loop();
        }
    }
}

/// Active session handle; workers are spinning and ready to execute work.
pub struct Session<'a> {
    shared: &'a Shared,
    n_threads: usize,
}

impl Session<'_> {
    /// Runs `f(tid)` for `tid` in `0..n_threads` synchronously; returns only after every
    /// thread finishes `f`.
    pub fn run<F: Fn(usize) + Sync>(&self, f: F) {
        let n = self.n_threads;
        if n <= 1 {
            f(0);
            return;
        }
        unsafe fn invoke<F: Fn(usize) + Sync>(ctx: *const (), tid: usize) {
            // SAFETY: caller holds `WaitGuard` and blocks until all threads finish before `f`
            // is dropped, even on unwind.
            let _ = catch_unwind(AssertUnwindSafe(|| unsafe { (*ctx.cast::<F>())(tid) }));
        }
        let fn_ptr = invoke::<F> as *const () as *mut ();
        let ctx_ptr = (&f as *const F).cast::<()>().cast_mut();
        self.shared.job_fn.store(fn_ptr, Ordering::Relaxed);
        self.shared.job_ctx.store(ctx_ptr, Ordering::Relaxed);
        self.shared.done.store(0, Ordering::Relaxed);
        self.shared.gen.fetch_add(1, Ordering::Release);

        let _wait = WaitGuard {
            shared: self.shared,
            n,
        };
        f(0);
    }
}

fn worker_loop(shared: &Shared, tid: usize) {
    // Always start at 0 so a late-starting worker never skips job 1.
    let mut last_gen = 0usize;
    loop {
        while shared.active.load(Ordering::Acquire) {
            if shared.shutdown.load(Ordering::Acquire) {
                return;
            }
            let cur_gen = shared.gen.load(Ordering::Acquire);
            if cur_gen != last_gen {
                last_gen = cur_gen;
                let fp = shared.job_fn.load(Ordering::Relaxed);
                let ctx = shared.job_ctx.load(Ordering::Relaxed);
                // SAFETY: main thread stored a valid `JobFn` before bumping `gen`.
                let f: JobFn = unsafe { std::mem::transmute::<*mut (), JobFn>(fp) };
                // SAFETY: `ctx` remains valid until `done == n_threads` (enforced by `WaitGuard`).
                unsafe { f(ctx, tid) };
                shared.done.fetch_add(1, Ordering::Release);
            } else {
                std::hint::spin_loop();
            }
        }
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }
        let mut epoch = shared.wake_lock.lock().unwrap_or_else(|e| e.into_inner());
        while !shared.active.load(Ordering::Acquire) && !shared.shutdown.load(Ordering::Acquire) {
            epoch = shared
                .wake_cv
                .wait(epoch)
                .unwrap_or_else(|e| e.into_inner());
        }
        if shared.shutdown.load(Ordering::Acquire) {
            return;
        }
    }
}

/// Default worker count: respects `CORRECTOR_THREADS`, otherwise up to 8 threads.
pub fn default_threads() -> usize {
    if let Some(v) = std::env::var("CORRECTOR_THREADS")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
    {
        return v.clamp(1, 32);
    }
    thread::available_parallelism().map_or(1, |n| n.get().clamp(1, 8))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;

    #[test]
    fn concurrent_sessions_are_serialized_and_exact() {
        let team = Arc::new(Team::new(4));
        let mut handles = Vec::new();
        for caller in 0..4usize {
            let t = Arc::clone(&team);
            handles.push(thread::spawn(move || {
                for iter in 0..25usize {
                    let sum = AtomicU64::new(0);
                    t.session(|session| {
                        session.run(|tid| {
                            sum.fetch_add((tid + 1 + caller + iter) as u64, Ordering::Relaxed);
                        });
                    });
                    let expected: u64 = (0..4).map(|tid| (tid + 1 + caller + iter) as u64).sum();
                    assert_eq!(sum.load(Ordering::Relaxed), expected);
                }
            }));
        }
        for h in handles {
            h.join().unwrap();
        }
    }
}
