//! Background work for an immediate-mode UI: run blocking work (git, gh, claude, HTTP)
//! on a worker thread and hand the UI thread a closure that applies the result.

use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::{Arc, atomic::{AtomicBool, AtomicUsize, Ordering}};

use crate::app::AppState;

/// A state change computed off the UI thread, applied on it.
pub type Job = Box<dyn FnOnce(&mut AppState) + Send>;

/// Signals the frontend after a background worker publishes a result.
#[derive(Clone, Default)]
pub struct Wake(Option<Arc<dyn Fn() + Send + Sync>>);

impl Wake {
    pub fn new(f: impl Fn() + Send + Sync + 'static) -> Self {
        Self(Some(Arc::new(f)))
    }

    #[cfg(feature = "egui-ui")]
    pub fn from_egui(ctx: &egui::Context) -> Self {
        let ctx = ctx.clone();
        Self::new(move || ctx.request_repaint())
    }

    pub fn signal(&self) {
        if let Some(f) = &self.0 {
            f();
        }
    }
}

#[derive(Clone)]
pub struct Spawner {
    tx: Sender<Job>,
    wake: Wake,
    /// Tests: run work on the calling thread so results are deterministic.
    inline: bool,
    activity: Option<Arc<Activity>>,
}

#[derive(Default)]
struct Activity {
    pending: AtomicUsize,
    closed: AtomicBool,
}

struct Pending(Arc<Activity>);

impl Drop for Pending {
    fn drop(&mut self) {
        self.0.pending.fetch_sub(1, Ordering::AcqRel);
    }
}

impl Spawner {
    pub fn new(wake: Option<Wake>) -> (Spawner, Receiver<Job>) {
        let (tx, rx) = channel();
        (Spawner { tx, wake: wake.unwrap_or_default(), inline: false, activity: None }, rx)
    }

    /// A spawner that runs work synchronously; jobs still queue until drained.
    #[allow(dead_code)]
    pub fn inline() -> (Spawner, Receiver<Job>) {
        let (tx, rx) = channel();
        (Spawner { tx, wake: Wake::default(), inline: true, activity: None }, rx)
    }

    pub fn tracked(mut self) -> Self {
        self.activity = Some(Arc::new(Activity::default()));
        self
    }

    pub fn is_busy(&self) -> bool {
        self.activity.as_ref().is_some_and(|p| p.pending.load(Ordering::Acquire) > 0)
    }

    pub fn close(&self) {
        if let Some(p) = &self.activity {
            p.closed.store(true, Ordering::Release);
        }
    }

    fn track(&self) -> Option<Pending> {
        self.activity.as_ref().map(|p| {
            p.pending.fetch_add(1, Ordering::AcqRel);
            Pending(p.clone())
        })
    }

    /// Runs `work` on a new thread; the job it returns is applied on the UI thread.
    pub fn spawn<F>(&self, work: F)
    where
        F: FnOnce() -> Job + Send + 'static,
    {
        let pending = self.track();
        let work = move || {
            let apply = work();
            job(move |app| {
                let _pending = pending;
                apply(app);
            })
        };
        if self.inline {
            let job = work();
            self.post(job);
            return;
        }
        let me = self.clone();
        std::thread::spawn(move || {
            let job = work();
            me.post(job);
        });
    }

    /// Queues a job for the UI thread (callable from any thread).
    pub fn post(&self, job: Job) {
        let pending = self.track();
        if self.tx.send(Box::new(move |app| {
            if !pending.as_ref().is_some_and(|p| p.0.closed.load(Ordering::Acquire)) {
                job(app);
            }
        })).is_ok() {
            self.repaint();
        }
    }

    pub fn repaint(&self) {
        self.wake().signal();
    }

    pub fn wake(&self) -> &Wake {
        &self.wake
    }
}

/// Builds a `Job` from a closure with less boxing noise.
pub fn job(f: impl FnOnce(&mut AppState) + Send + 'static) -> Job {
    Box::new(f)
}
