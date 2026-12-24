//! The preferences file and the TypeR workspace are written off the window's thread.
//!
//! Each write is a durable file replace (a temporary file, fsync, rename, directory fsync). On
//! the window's thread it held a frame for 35 to 40 ms on the owner's NVMe PC, in the middle of
//! a Hand drag or a brush stroke a second after a tool or view change, and 300 ms to over a
//! second on users' disks (usage statistics, `prefs.persist`). Handing over only the write left
//! half of that there: reading the file back and merging 350 KB of it. Here the frame hands over
//! the whole save ([`StoreJob`]) and goes on; one thread runs the newest one handed over (a burst
//! is one write), and the app waits for it when it closes.
//!
//! A failed save is reported once ([`Writer::take_failure`]) so the app's retry and its "couldn't
//! save preferences" notice work as before, and the save after a failure is made on the caller's
//! thread: the retry then gets its real outcome instead of "handed over", and the app says
//! "saved" only when the file is. That fallback runs only while the disk is refusing writes.

use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};

use photocraft_ui_egui::{StoreJob, TextStore};

#[derive(Default)]
struct State {
    /// The newest save handed over and not yet picked up by the writing thread.
    pending: Option<StoreJob>,
    /// One is running there.
    running: bool,
    /// The error of a save made off the caller's thread, until it is reported.
    failure: Option<String>,
    /// The last save failed: the next is made on the caller's thread.
    failed: bool,
    started: bool,
}

struct Shared {
    state: Mutex<State>,
    changed: Condvar,
    store: Mutex<Box<dyn TextStore + Send>>,
}

impl Shared {
    fn lock(&self) -> MutexGuard<'_, State> {
        // Every field is whole between statements: a poisoned lock is still good to use.
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Wait until no save is waiting or running.
    fn idle(&self) -> MutexGuard<'_, State> {
        let mut st = self.lock();
        while st.pending.is_some() || st.running {
            st = self.changed.wait(st).unwrap_or_else(PoisonError::into_inner);
        }
        st
    }

    /// A panic is the save's error: with its thread gone, closing the app would wait forever.
    fn run(&self, job: StoreJob) -> Result<(), String> {
        let mut store = self.store.lock().unwrap_or_else(PoisonError::into_inner);
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| job(store.as_mut()))).unwrap_or_else(|_| Err("the save stopped unexpectedly".into()))
    }
}

/// Runs saves on a store off the caller's thread. Clones share one thread.
#[derive(Clone)]
pub struct Writer(Arc<Shared>);

impl Writer {
    pub fn new(store: impl TextStore + Send + 'static) -> Self {
        Self(Arc::new(Shared { state: Mutex::default(), changed: Condvar::new(), store: Mutex::new(Box::new(store)) }))
    }

    /// Hand `job` over; it replaces one still waiting. `Ok` means handed over. After a failed
    /// save, this one is made here and its own result returned.
    pub fn save(&self, job: StoreJob) -> Result<(), String> {
        let mut st = self.0.lock();
        if st.failed {
            drop(st);
            let mut st = self.0.idle();
            let result = self.0.run(job);
            st.failed = result.is_err();
            st.failure = None;
            return result;
        }
        st.pending = Some(job);
        if !st.started {
            st.started = true;
            let shared = self.0.clone();
            let spawned = std::thread::Builder::new().name("prefs-writer".into()).spawn(move || run(&shared));
            if spawned.is_err() {
                // No thread to be had: this save and the next are made on the caller's thread.
                st.started = false;
                let job = st.pending.take();
                drop(st);
                return job.map_or(Ok(()), |job| self.0.run(job));
            }
        }
        self.0.changed.notify_all();
        Ok(())
    }

    /// The error of a save that failed off the caller's thread, once.
    pub fn take_failure(&self) -> Option<String> {
        self.0.lock().failure.take()
    }

    /// Wait for everything handed over to be saved (the app is closing).
    pub fn flush(&self) {
        drop(self.0.idle());
    }
}

fn run(shared: &Shared) {
    let mut st = shared.lock();
    loop {
        let Some(job) = st.pending.take() else {
            st = shared.changed.wait(st).unwrap_or_else(PoisonError::into_inner);
            continue;
        };
        st.running = true;
        drop(st);
        let result = shared.run(job);
        st = shared.lock();
        st.running = false;
        if let Err(e) = result {
            st.failure = Some(e);
            st.failed = true;
        }
        shared.changed.notify_all();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicBool, Ordering};

    /// A file whose writes take `ms`; `fail` makes them fail, `on` says which threads wrote.
    #[derive(Clone, Default)]
    struct Slow {
        ms: u64,
        file: Arc<Mutex<Vec<String>>>,
        fail: Arc<AtomicBool>,
        on: Arc<Mutex<Vec<std::thread::ThreadId>>>,
    }

    impl TextStore for Slow {
        fn load(&mut self) -> Option<String> {
            self.file.lock().unwrap().last().cloned()
        }

        fn save(&mut self, text: &str) -> Result<(), String> {
            self.on.lock().unwrap().push(std::thread::current().id());
            std::thread::sleep(std::time::Duration::from_millis(self.ms));
            if self.fail.load(Ordering::Relaxed) {
                return Err("disk full".into());
            }
            self.file.lock().unwrap().push(text.to_string());
            Ok(())
        }
    }

    fn text(text: &str) -> StoreJob {
        let text = text.to_string();
        Box::new(move |store| store.save(&text))
    }

    #[test]
    fn a_save_returns_at_once_and_runs_on_another_thread() {
        let slow = Slow { ms: 150, ..Default::default() };
        let w = Writer::new(slow.clone());
        let t = std::time::Instant::now();
        w.save(text("one")).unwrap();
        let handed = t.elapsed();
        assert!(handed.as_millis() < 50, "handing the save over took {handed:?}: it ran on the caller's thread");
        w.flush();
        assert!(t.elapsed().as_millis() >= 150, "flush returned before the write ended");
        assert_eq!(*slow.file.lock().unwrap(), ["one"]);
        assert!(slow.on.lock().unwrap().iter().all(|id| *id != std::thread::current().id()), "the write ran on the caller's thread");
        assert_eq!(w.take_failure(), None);
    }

    #[test]
    fn a_burst_runs_the_newest_save_and_not_every_one() {
        let slow = Slow { ms: 60, ..Default::default() };
        let w = Writer::new(slow.clone());
        for i in 0..20 {
            w.save(text(&format!("text {i}"))).unwrap();
        }
        w.flush();
        let written = slow.file.lock().unwrap().clone();
        assert_eq!(written.last().map(String::as_str), Some("text 19"), "the file holds the last text");
        assert!(written.len() <= 3, "20 saves in a burst made {} writes", written.len());
    }

    #[test]
    fn a_failed_save_is_reported_once_and_the_retry_gets_its_own_result() {
        let slow = Slow { ms: 10, ..Default::default() };
        let w = Writer::new(slow.clone());
        slow.fail.store(true, Ordering::Relaxed);
        w.save(text("lost")).unwrap();
        w.flush();
        assert_eq!(w.take_failure().as_deref(), Some("disk full"));
        assert_eq!(w.take_failure(), None, "reported once");
        // Still failing: the retry is told so itself.
        assert_eq!(w.save(text("again")), Err("disk full".into()));
        // The disk is back: the retry writes, and later saves go off the thread again.
        slow.fail.store(false, Ordering::Relaxed);
        let writes = slow.on.lock().unwrap().len();
        assert_eq!(w.save(text("kept")), Ok(()));
        assert_eq!(*slow.file.lock().unwrap(), ["kept"], "the retry's Ok is a written file");
        assert_eq!(slow.on.lock().unwrap().last(), Some(&std::thread::current().id()));
        w.save(text("after")).unwrap();
        w.flush();
        assert_eq!(slow.file.lock().unwrap().last().map(String::as_str), Some("after"));
        assert!(slow.on.lock().unwrap().len() > writes);
        assert_ne!(slow.on.lock().unwrap().last(), Some(&std::thread::current().id()));
    }

    /// The save runs the merge now: if it broke, closing the app must not wait for it forever.
    #[test]
    fn a_save_that_panics_is_an_error_and_the_next_one_is_made() {
        let slow = Slow::default();
        let w = Writer::new(slow.clone());
        w.save(Box::new(|_| panic!("a bad merge"))).unwrap();
        w.flush();
        assert!(w.take_failure().is_some());
        assert_eq!(w.save(text("next")), Ok(()));
        w.save(text("after")).unwrap();
        w.flush();
        assert_eq!(*slow.file.lock().unwrap(), ["next", "after"]);
    }
}
