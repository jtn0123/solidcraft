//! Background command jobs for the long `sim.*` commands (`sim.solve`, `sim.converge`,
//! `sim.sweep`, `sim.optimize`, and the exports `sim.export.vtu`, `sim.export.stl` and
//! `sim.report.html`, which may solve when the cache lacks the result).
//!
//! A command reaches the engine on the thread that calls `Session::execute`: in the desktop app,
//! a control-channel or MCP request runs on the window thread, which must never wait on a solve.
//! So with `wait: false` (the desktop app's default, see [`waits_by_default`]) such a command
//! checks its parameters, starts its work here on a thread of its own and returns a job id at
//! once. `sim.status` reports the job's progress and, once finished, the reply the command gives
//! when it waits; `sim.cancel` stops it. The Simulation panel adopts a job a command started
//! (its progress, Stop and results), reading the finished solve from here instead of from disk.
//!
//! The registry only ever polls a channel, so asking about a job never blocks.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

use fx_fea_types::{WireProgress, WireStage};
use serde_json::Value;

use crate::schema::SimJobState;
use crate::worker::{CancelHandle, CompletedSolve, ProgressSlot};

/// `sim.status`: a background job's state, progress and, once done, its result.
pub const STATUS_CMD: &str = "sim.status";
/// `sim.cancel`: stop a background job.
pub const CANCEL_CMD: &str = "sim.cancel";

/// Most jobs running at once: each runs its own worker processes.
pub const MAX_RUNNING: usize = 4;
/// Most jobs remembered; the oldest finished ones are forgotten first.
#[cfg(not(target_arch = "wasm32"))]
const MAX_KEPT: usize = 16;

/// Set while a window draws the app (the desktop app's Simulation panel ticks it).
static WINDOW: AtomicBool = AtomicBool::new(false);

static JOBS: Mutex<Registry> = Mutex::new(Registry::new());

thread_local! {
    /// Whether the current thread already holds one of the [`MAX_RUNNING`] execution slots
    /// (either a background command job thread started by [`start`], or an outer synchronous
    /// [`SyncPermit`] guard).
    static THREAD_HOLDS_SLOT: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

fn busy_message() -> String {
    format!("{MAX_RUNNING} simulation jobs are already running: wait for one (`{STATUS_CMD}`) or stop one (`{CANCEL_CMD}`)")
}

/// Tell the engine whether a window is drawing the app: there, a long `sim.*` command given no
/// `wait` starts a background job rather than holding the window thread.
pub fn set_window_present(present: bool) {
    WINDOW.store(present, Ordering::Relaxed);
}

/// Whether a long `sim.*` command given no `wait` waits for its result: everywhere but a window
/// (the command line, headless MCP, scripts). The browser build always waits (it has no worker,
/// so the command fails at once).
#[must_use]
pub fn waits_by_default() -> bool {
    cfg!(target_arch = "wasm32") || !WINDOW.load(Ordering::Relaxed)
}

/// Whether a command given `wait` waits ([`waits_by_default`] when omitted).
pub(crate) fn resolve_wait(wait: Option<bool>) -> bool {
    cfg!(target_arch = "wasm32") || wait.unwrap_or_else(waits_by_default)
}

/// What a finished job produced.
#[derive(Debug, Clone)]
pub struct JobDone {
    /// The reply the command gives when it waits.
    pub reply: Value,
    /// The solve on screen afterwards (a solve's, or a mesh study's Fine level), for the panel.
    pub completed: Option<Arc<CompletedSolve>>,
}

/// A job's work: run with the job's cancel handle and progress slot, on its own thread.
pub(crate) type Outcome = Result<JobDone, String>;

/// A job as `sim.status` and the panel see it.
#[derive(Debug, Clone)]
pub struct JobSnapshot {
    pub job_id: String,
    pub command: String,
    pub study_id: String,
    pub state: SimJobState,
    pub elapsed_ms: u64,
    pub progress: Option<WireProgress>,
    /// Once [`SimJobState::Done`].
    pub done: Option<JobDone>,
    /// Once [`SimJobState::Failed`].
    pub error: Option<String>,
}

/// Drop guard keeping a background job's active concurrency slot occupied until its thread
/// actually exits (including on cancellation cleanup or unwind).
#[cfg(not(target_arch = "wasm32"))]
struct ActiveThreadGuard {
    alive: Arc<AtomicBool>,
}

#[cfg(not(target_arch = "wasm32"))]
impl ActiveThreadGuard {
    fn enter(alive: Arc<AtomicBool>) -> Self {
        THREAD_HOLDS_SLOT.with(|held| held.set(true));
        Self { alive }
    }
}

#[cfg(not(target_arch = "wasm32"))]
impl Drop for ActiveThreadGuard {
    fn drop(&mut self) {
        THREAD_HOLDS_SLOT.with(|held| held.set(false));
        self.alive.store(false, Ordering::SeqCst);
    }
}

/// Drop guard reserving one of the shared [`MAX_RUNNING`] solver execution slots for synchronous
/// solver work. Re-entrant on threads that already hold a slot (background job threads or outer
/// synchronous callers): only the outermost owner releases the slot on drop (including on unwind).
///
/// Bound to the acquiring thread (`!Send`, `!Sync`) so [`THREAD_HOLDS_SLOT`] is always cleared on
/// the same thread that set it.
#[must_use]
pub(crate) struct SyncPermit {
    owns_slot: bool,
    _not_send_sync: std::marker::PhantomData<std::rc::Rc<()>>,
}

impl Drop for SyncPermit {
    fn drop(&mut self) {
        if self.owns_slot {
            THREAD_HOLDS_SLOT.with(|held| held.set(false));
            registry().release_sync();
        }
    }
}

struct Entry {
    id: String,
    command: String,
    study_id: String,
    cancel: CancelHandle,
    progress: ProgressSlot,
    rx: Option<std::sync::mpsc::Receiver<Outcome>>,
    thread_alive: Option<Arc<AtomicBool>>,
    started: Option<std::time::Instant>,
    elapsed_ms: Option<u64>,
    outcome: Option<Outcome>,
    cancelled: bool,
}

impl Entry {
    /// Take the job's outcome if its thread has sent it; never waits.
    fn poll(&mut self) {
        let Some(rx) = self.rx.as_ref() else { return };
        let outcome = match rx.try_recv() {
            Ok(outcome) => outcome,
            Err(std::sync::mpsc::TryRecvError::Empty) => return,
            Err(std::sync::mpsc::TryRecvError::Disconnected) => Err("the simulation job's thread ended unexpectedly".to_owned()),
        };
        self.rx = None;
        if self.elapsed_ms.is_none() {
            self.elapsed_ms = Some(self.elapsed_now());
        }
        self.outcome = Some(outcome);
    }

    fn elapsed_now(&self) -> u64 {
        self.started.map_or(0, |t| u64::try_from(t.elapsed().as_millis()).unwrap_or(u64::MAX))
    }

    /// A cancelled job stays cancelled, even when its thread finished just as it was stopped.
    fn state(&self) -> SimJobState {
        match &self.outcome {
            _ if self.cancelled => SimJobState::Cancelled,
            Some(Ok(_)) => SimJobState::Done,
            Some(Err(_)) => SimJobState::Failed,
            None => SimJobState::Running,
        }
    }

    fn finished(&self) -> bool {
        self.state() != SimJobState::Running
    }

    /// Whether this job still holds one of the [`MAX_RUNNING`] active slots: a real background
    /// thread keeps its slot until the thread actually exits (even after cancellation has been
    /// requested), so cancellation never frees a slot prematurely while work or cleanup runs.
    fn occupies_slot(&self) -> bool {
        match &self.thread_alive {
            Some(alive) => alive.load(Ordering::SeqCst) || self.outcome.is_none(),
            None => !self.finished(),
        }
    }

    fn snapshot(&self) -> JobSnapshot {
        let state = self.state();
        JobSnapshot {
            job_id: self.id.clone(),
            command: self.command.clone(),
            study_id: self.study_id.clone(),
            state,
            elapsed_ms: self.elapsed_ms.unwrap_or_else(|| self.elapsed_now()),
            progress: (state == SimJobState::Running).then(|| self.progress.get()).flatten(),
            done: match (&self.outcome, state) {
                (Some(Ok(done)), SimJobState::Done) => Some(done.clone()),
                _ => None,
            },
            error: match (&self.outcome, state) {
                (Some(Err(why)), SimJobState::Failed) => Some(why.clone()),
                _ => None,
            },
        }
    }
}

/// The jobs started in this process, oldest first.
struct Registry {
    #[cfg(not(target_arch = "wasm32"))]
    next: u64,
    entries: Vec<Entry>,
    /// Number of synchronous solver commands currently holding an execution slot.
    sync_active: usize,
}

impl Registry {
    const fn new() -> Self {
        Self {
            #[cfg(not(target_arch = "wasm32"))]
            next: 1,
            entries: Vec::new(),
            sync_active: 0,
        }
    }

    fn find(&mut self, job_id: Option<&str>) -> Option<&mut Entry> {
        match job_id {
            Some(id) => self.entries.iter_mut().find(|e| e.id == id.trim()),
            None => self.entries.last_mut(),
        }
    }

    fn running(&mut self) -> usize {
        for e in &mut self.entries {
            e.poll();
        }
        self.entries.iter().filter(|e| e.occupies_slot()).count().saturating_add(self.sync_active)
    }

    fn reserve_sync(&mut self) -> Result<(), String> {
        if self.running() >= MAX_RUNNING {
            return Err(busy_message());
        }
        self.sync_active = self.sync_active.saturating_add(1);
        Ok(())
    }

    fn release_sync(&mut self) {
        self.sync_active = self.sync_active.saturating_sub(1);
    }

    /// Room for one more job, or why there is none.
    #[cfg(not(target_arch = "wasm32"))]
    fn make_room(&mut self) -> Result<(), String> {
        if self.running() >= MAX_RUNNING {
            return Err(busy_message());
        }
        while self.entries.len() >= MAX_KEPT {
            let Some(oldest) = self.entries.iter().position(|e| !e.occupies_slot() && e.finished()) else { break };
            self.entries.remove(oldest);
        }
        Ok(())
    }

    #[cfg(not(target_arch = "wasm32"))]
    fn add(
        &mut self,
        command: &str,
        study_id: &str,
        cancel: CancelHandle,
        progress: ProgressSlot,
        rx: Option<std::sync::mpsc::Receiver<Outcome>>,
        thread_alive: Option<Arc<AtomicBool>>,
    ) -> String {
        let id = format!("job-{}", self.next);
        self.next += 1;
        let started = rx.as_ref().map(|_| std::time::Instant::now());
        self.entries.push(Entry {
            id: id.clone(),
            command: command.to_owned(),
            study_id: study_id.to_owned(),
            cancel,
            progress,
            rx,
            thread_alive,
            started,
            elapsed_ms: None,
            outcome: None,
            cancelled: false,
        });
        id
    }
}

fn registry() -> std::sync::MutexGuard<'static, Registry> {
    JOBS.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Number of solver jobs (background and synchronous) currently occupying an active execution
/// slot, including cancelled background jobs whose thread has not yet finished exiting.
#[must_use]
pub fn active_slots() -> usize {
    registry().running()
}

/// Unit tests that launch jobs share one process-wide registry. Serialize the
/// test cases at their boundaries, leaving the real scheduler and all threads
/// within each case untouched (including cancellation and concurrent writers).
#[cfg(all(test, not(target_arch = "wasm32")))]
pub(crate) fn test_exclusive_slot_budget() -> std::sync::MutexGuard<'static, ()> {
    static SERIAL: std::sync::Mutex<()> = std::sync::Mutex::new(());
    let guard = SERIAL.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
    while active_slots() > 0 {
        assert!(std::time::Instant::now() < deadline, "previous test left a simulation job running");
        std::thread::sleep(std::time::Duration::from_millis(2));
    }
    guard
}

/// Reserve one of the shared [`MAX_RUNNING`] execution slots for synchronous solver work.
///
/// If the calling thread already holds a slot (a background command job thread started by
/// [`start`], or an outer synchronous [`SyncPermit`]), returns an inherited permit without
/// consuming a second slot.
///
/// # Errors
/// [`MAX_RUNNING`] solver jobs (background and/or synchronous) are already active.
pub(crate) fn try_acquire_sync_slot() -> Result<SyncPermit, String> {
    if THREAD_HOLDS_SLOT.with(std::cell::Cell::get) {
        return Ok(SyncPermit { owns_slot: false, _not_send_sync: std::marker::PhantomData });
    }
    registry().reserve_sync()?;
    THREAD_HOLDS_SLOT.with(|held| held.set(true));
    Ok(SyncPermit { owns_slot: true, _not_send_sync: std::marker::PhantomData })
}

/// Start `run` on a thread of its own as a job of `command` on `study_id`, returning its id at once.
///
/// # Errors
/// [`MAX_RUNNING`] jobs are already running, the thread could not start, or this build has no
/// worker (the browser).
pub(crate) fn start(
    command: &str,
    study_id: &str,
    run: impl FnOnce(&CancelHandle, &ProgressSlot) -> Outcome + Send + 'static,
) -> Result<String, String> {
    #[cfg(target_arch = "wasm32")]
    {
        let _ = (study_id, run);
        Err(format!("{command} requires the native fea-worker process and is not available in the browser build yet"))
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let mut jobs = registry();
        jobs.make_room()?;
        let cancel = CancelHandle::new();
        let progress = ProgressSlot::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let thread_alive = Arc::new(AtomicBool::new(true));
        let (cancel_bg, progress_bg, alive_bg) = (cancel.clone(), progress.clone(), Arc::clone(&thread_alive));
        std::thread::Builder::new()
            .name("fx-fea-command-job".into())
            .spawn(move || {
                // Declared first so `_guard` drops LAST — after `run` finishes (or unwinds) and
                // `tx` has sent its outcome or disconnected.
                let _guard = ActiveThreadGuard::enter(alive_bg);
                let tx = tx;
                let outcome = run(&cancel_bg, &progress_bg);
                let _ = tx.send(outcome);
                drop(tx);
            })
            .map_err(|e| format!("{command}: the background job could not start: {e}"))?;
        Ok(jobs.add(command, study_id, cancel, progress, Some(rx), Some(thread_alive)))
    }
}

/// Job `job_id` (the latest when `None`) as it is now; `None` when there is no such job.
#[must_use]
pub fn snapshot(job_id: Option<&str>) -> Option<JobSnapshot> {
    let mut jobs = registry();
    let entry = jobs.find(job_id)?;
    entry.poll();
    Some(entry.snapshot())
}

/// Stop job `job_id` (the latest when `None`): its worker is stopped and its result dropped.
///
/// Synchronizes with [`CancelHandle::try_begin_commit`]: once a job has entered its final atomic
/// file-publication critical section, this returns `cancelled == false` rather than falsely
/// claiming cancellation succeeded while publication proceeds. Active concurrency slots stay
/// occupied until the job's background thread actually exits.
#[must_use]
pub fn cancel(job_id: Option<&str>) -> Option<(String, SimJobState, bool)> {
    let mut jobs = registry();
    let entry = jobs.find(job_id)?;
    entry.poll();
    if entry.finished() {
        return Some((entry.id.clone(), entry.state(), false));
    }
    let stopped = entry.cancel.try_cancel();
    if stopped {
        entry.cancelled = true;
        entry.elapsed_ms = Some(entry.elapsed_now());
    }
    Some((entry.id.clone(), entry.state(), stopped))
}

/// A sweep's or optimization's progress after design `index` of `count`.
pub(crate) fn design_progress(progress: &ProgressSlot, index: usize, count: usize) {
    let count = count.max(1);
    let done = (index + 1).min(count);
    progress.set(WireProgress {
        stage: WireStage::Solving,
        message: format!("design {done} of {count}"),
        fraction: Some(done as f32 / count as f32),
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, Instant};

    /// Poll `job_id` until it leaves `Running` (or 10 s pass).
    fn settle(job_id: &str) -> JobSnapshot {
        let until = Instant::now() + Duration::from_secs(10);
        loop {
            let snap = snapshot(Some(job_id)).expect("the job is known");
            if snap.state != SimJobState::Running || Instant::now() > until {
                return snap;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// A job's work that reports progress, then waits for `gate` (or a cancel) before finishing.
    fn gated(gate: std::sync::mpsc::Receiver<()>) -> impl FnOnce(&CancelHandle, &ProgressSlot) -> Outcome + Send + 'static {
        move |cancel, progress| {
            progress.set(WireProgress { stage: WireStage::Meshing, message: "meshing".into(), fraction: Some(0.25) });
            loop {
                if cancel.is_cancelled() {
                    return Err("cancelled".into());
                }
                if gate.recv_timeout(Duration::from_millis(5)).is_ok() {
                    return Ok(JobDone { reply: serde_json::json!({"answer": 42}), completed: None });
                }
            }
        }
    }

    /// Starting returns at once while the work runs on; status reports its progress, then its result.
    #[test]
    fn a_started_job_returns_at_once_and_reports_progress_then_its_result() {
        let _budget = test_exclusive_slot_budget();
        let (open, gate) = std::sync::mpsc::channel();
        let t0 = Instant::now();
        let id = start("sim.solve", "bar", gated(gate)).expect("starts");
        assert!(t0.elapsed() < Duration::from_secs(2), "starting must not wait on the work");
        let until = Instant::now() + Duration::from_secs(10);
        let running = loop {
            let snap = snapshot(Some(&id)).expect("known");
            if snap.progress.is_some() || Instant::now() > until {
                break snap;
            }
            std::thread::sleep(Duration::from_millis(5));
        };
        assert_eq!(running.state, SimJobState::Running);
        assert_eq!((running.command.as_str(), running.study_id.as_str()), ("sim.solve", "bar"));
        assert_eq!(running.progress.map(|p| p.stage), Some(WireStage::Meshing));
        assert!(running.done.is_none() && running.error.is_none());
        open.send(()).expect("the job waits on the gate");
        let done = settle(&id);
        assert_eq!(done.state, SimJobState::Done);
        assert_eq!(done.done.map(|d| d.reply), Some(serde_json::json!({"answer": 42})));
        assert!(done.progress.is_none(), "a finished job reports no stage");
        // Asking again gives the same answer; cancelling a finished job changes nothing.
        assert_eq!(snapshot(Some(&id)).map(|s| s.state), Some(SimJobState::Done));
        assert_eq!(cancel(Some(&id)), Some((id.clone(), SimJobState::Done, false)));
    }

    /// Cancel stops a running job's work and reports it cancelled.
    #[test]
    fn cancel_stops_a_running_job() {
        let _budget = test_exclusive_slot_budget();
        let (_open, gate) = std::sync::mpsc::channel();
        let id = start("sim.converge", "bar", gated(gate)).expect("starts");
        assert_eq!(snapshot(Some(&id)).map(|s| s.state), Some(SimJobState::Running));
        assert_eq!(cancel(Some(&id)), Some((id.clone(), SimJobState::Cancelled, true)));
        let after = settle(&id);
        assert_eq!(after.state, SimJobState::Cancelled);
        assert!(after.done.is_none() && after.error.is_none(), "{after:?}");
        assert_eq!(cancel(Some(&id)).map(|c| c.2), Some(false), "a second cancel stops nothing");
    }

    /// A job whose work fails reports why; a panicking one reports that its thread ended.
    #[test]
    fn failed_and_lost_jobs_say_why() {
        let _budget = test_exclusive_slot_budget();
        let id = start("sim.sweep", "bar", |_, _| Err("no worker".into())).expect("starts");
        let snap = settle(&id);
        assert_eq!((snap.state, snap.error.as_deref()), (SimJobState::Failed, Some("no worker")));
        let id = start("sim.optimize", "bar", |_, _| panic!("lost")).expect("starts");
        let snap = settle(&id);
        assert_eq!(snap.state, SimJobState::Failed);
        assert!(snap.error.is_some_and(|e| e.contains("ended unexpectedly")));
        assert!(snapshot(Some("job-0")).is_none() && cancel(Some("no-such-job")).is_none());
    }

    /// No `job_id` means the latest job; finished jobs make room, running ones are capped.
    #[test]
    fn the_registry_finds_the_latest_job_and_keeps_a_bounded_history() {
        let mut jobs = Registry::new();
        assert!(jobs.find(None).is_none());
        let a = jobs.add("sim.solve", "a", CancelHandle::new(), ProgressSlot::new(), None, None);
        let b = jobs.add("sim.solve", "b", CancelHandle::new(), ProgressSlot::new(), None, None);
        assert_ne!(a, b);
        assert_eq!(jobs.find(None).map(|e| e.id.clone()), Some(b.clone()));
        assert_eq!(jobs.find(Some(&format!(" {a} "))).map(|e| e.study_id.clone()), Some("a".into()));
        // Entries without a thread never finish: they count as running.
        for _ in 2..MAX_RUNNING {
            jobs.add("sim.solve", "c", CancelHandle::new(), ProgressSlot::new(), None, None);
        }
        assert!(jobs.make_room().is_err_and(|e| e.contains("already running")));
        for e in &mut jobs.entries {
            e.outcome = Some(Err("done".into()));
        }
        for _ in 0..MAX_KEPT {
            assert!(jobs.make_room().is_ok());
            let id = jobs.add("sim.solve", "d", CancelHandle::new(), ProgressSlot::new(), None, None);
            if let Some(e) = jobs.find(Some(&id)) {
                e.outcome = Some(Err("done".into()));
            }
        }
        assert!(jobs.entries.len() <= MAX_KEPT);
        assert!(jobs.find(Some(&a)).is_none(), "the oldest finished job is forgotten first");
    }

    #[test]
    fn design_progress_counts_designs() {
        let slot = ProgressSlot::new();
        design_progress(&slot, 2, 4);
        let p = slot.get().expect("set");
        assert_eq!((p.message.as_str(), p.fraction), ("design 3 of 4", Some(0.75)));
        design_progress(&slot, 9, 0);
        assert_eq!(slot.get().map(|p| p.fraction), Some(Some(1.0)));
    }

    /// E2: cancelling a job does NOT free its active slot until its background thread actually
    /// exits, preventing a cancelling worker/cleanup thread from escaping the `MAX_RUNNING` cap.
    #[test]
    fn cancelling_a_job_holds_its_active_slot_until_the_thread_exits() {
        let mut local = Registry::new();
        let entered = Arc::new(std::sync::Barrier::new(2));
        let allow_exit = Arc::new(std::sync::Barrier::new(2));

        let cancel_handle = CancelHandle::new();
        let progress = ProgressSlot::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));

        let handle = {
            let entered = Arc::clone(&entered);
            let allow_exit = Arc::clone(&allow_exit);
            let alive_bg = Arc::clone(&alive);
            let cancel_bg = cancel_handle.clone();
            std::thread::spawn(move || {
                let _guard = ActiveThreadGuard { alive: alive_bg };
                let tx = tx;
                entered.wait();
                // Wait until test has asserted the slot is still held after cancel.
                allow_exit.wait();
                assert!(cancel_bg.is_cancelled());
                let _ = tx.send(Err("simulation cancelled".into()));
                drop(tx);
            })
        };

        let id = local.add("sim.export.vtu", "bar", cancel_handle, progress, Some(rx), Some(alive));
        // Fill remaining slots with synthetic active entries so we are right at MAX_RUNNING.
        for _ in 1..MAX_RUNNING {
            local.add("sim.solve", "other", CancelHandle::new(), ProgressSlot::new(), None, None);
        }
        entered.wait();
        assert_eq!(local.running(), MAX_RUNNING);
        assert!(local.make_room().is_err());

        // Cancel the first job while its thread is still running cleanup.
        let entry = local.find(Some(&id)).expect("known");
        assert!(entry.cancel.try_cancel());
        entry.cancelled = true;
        assert_eq!(entry.state(), SimJobState::Cancelled);
        assert!(entry.occupies_slot(), "slot must stay held while background thread is still alive");
        assert_eq!(local.running(), MAX_RUNNING, "cancelled job still occupies its slot before thread exit");
        assert!(local.make_room().is_err(), "cannot start a new job until the cancelling thread exits");

        // Now let the thread exit and join it; the drop guard releases the slot.
        allow_exit.wait();
        handle.join().expect("clean thread exit");
        assert_eq!(local.running(), MAX_RUNNING - 1, "slot is freed once the thread has exited");
        assert!(local.make_room().is_ok());
    }

    /// E2: deterministic barrier test for cancellation BEFORE commit (existing file untouched,
    /// `cancelled == true`) AND cancellation ONCE commit begins (`cancelled == false`, file
    /// published cleanly).
    #[test]
    fn cancel_before_and_during_commit_matches_file_publication() {
        let _budget = test_exclusive_slot_budget();
        let dir = std::env::temp_dir().join(format!("fx-jobs-e2-commit-gate-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        // 1. Cancel BEFORE commit: existing file stays intact, cancel returns true, no temp files.
        let path_before = dir.join("before.vtu");
        std::fs::write(&path_before, b"<keep-original/>").unwrap();
        let at_pre_commit = Arc::new(std::sync::Barrier::new(2));
        let release_pre_commit = Arc::new(std::sync::Barrier::new(2));
        let id_before = {
            let p = path_before.clone();
            let at = Arc::clone(&at_pre_commit);
            let rel = Arc::clone(&release_pre_commit);
            start("sim.export.vtu", "bar", move |cancel, _| {
                // Pause before entering commit so `jobs::cancel` wins deterministically.
                at.wait();
                rel.wait();
                crate::exports::publish_with_cancel(None, Some(&p), "bar", "h1", "vtu", b"<must-not-replace/>", Some(cancel))?;
                Ok(JobDone { reply: serde_json::json!({"published": true}), completed: None })
            })
            .expect("starts")
        };
        at_pre_commit.wait();
        let (cid, state, cancelled) = cancel(Some(&id_before)).expect("known");
        assert_eq!((cid, state, cancelled), (id_before.clone(), SimJobState::Cancelled, true));
        release_pre_commit.wait();
        // Wait for the thread to actually exit so cleanup has finished.
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            let held = registry().find(Some(&id_before)).is_some_and(|e| {
                e.poll();
                e.occupies_slot()
            });
            if !held {
                break;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(std::fs::read(&path_before).unwrap(), b"<keep-original/>", "existing file must stay untouched");
        assert_eq!(snapshot(Some(&id_before)).map(|s| s.state), Some(SimJobState::Cancelled));

        // 2. Cancel ONCE commit has begun: cancel returns false, file IS published, job ends Done.
        let path_during = dir.join("during.vtu");
        std::fs::write(&path_during, b"<old-version/>").unwrap();
        let entered_commit = Arc::new(std::sync::Barrier::new(2));
        let finish_commit = Arc::new(std::sync::Barrier::new(2));
        let id_during = {
            let p = path_during.clone();
            let entered = Arc::clone(&entered_commit);
            let finish = Arc::clone(&finish_commit);
            start("sim.export.vtu", "bar", move |cancel, _| {
                let _guard = cancel.try_begin_commit().ok_or_else(|| crate::exports::EXPORT_CANCELLED.to_owned())?;
                entered.wait();
                finish.wait();
                crate::exports::publish_with_cancel(None, Some(&p), "bar", "h2", "vtu", b"<new-version/>", Some(cancel))?;
                Ok(JobDone { reply: serde_json::json!({"published": true}), completed: None })
            })
            .expect("starts")
        };
        entered_commit.wait();
        let (cid2, state2, cancelled2) = cancel(Some(&id_during)).expect("known");
        assert_eq!(cid2, id_during);
        assert!(!cancelled2, "cancel must return false once commit has started (state={state2:?})");
        assert_eq!(state2, SimJobState::Running);
        finish_commit.wait();
        let done = settle(&id_during);
        assert_eq!(done.state, SimJobState::Done);
        assert_eq!(std::fs::read(&path_during).unwrap(), b"<new-version/>", "committed export must publish cleanly");

        let leftover: Vec<_> = std::fs::read_dir(&dir)
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .filter(|n| n.starts_with('.') || n.ends_with(".tmp"))
            .collect();
        assert!(leftover.is_empty(), "zero leftover staging files: {leftover:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// G1: synchronous and asynchronous solver work share the exact same `MAX_RUNNING` budget,
    /// including cancelled background jobs whose cleanup thread has not yet exited.
    #[test]
    fn g1_sync_and_async_jobs_share_the_same_slot_budget_including_cancel_cleanup() {
        let mut local = Registry::new();
        let entered = Arc::new(std::sync::Barrier::new(2));
        let allow_exit = Arc::new(std::sync::Barrier::new(2));
        let cancel_handle = CancelHandle::new();
        let (tx, rx) = std::sync::mpsc::channel();
        let alive = Arc::new(AtomicBool::new(true));

        let handle = {
            let entered = Arc::clone(&entered);
            let allow_exit = Arc::clone(&allow_exit);
            let alive_bg = Arc::clone(&alive);
            std::thread::spawn(move || {
                let _guard = ActiveThreadGuard::enter(alive_bg);
                let tx = tx;
                entered.wait();
                allow_exit.wait();
                let _ = tx.send(Err("simulation cancelled".into()));
                drop(tx);
            })
        };

        let async_id = local.add("sim.solve", "slow", cancel_handle, ProgressSlot::new(), Some(rx), Some(alive));
        for _ in 1..MAX_RUNNING {
            local.add("sim.solve", "slow", CancelHandle::new(), ProgressSlot::new(), None, None);
        }
        entered.wait();
        assert_eq!(local.running(), MAX_RUNNING);
        // With 4 background jobs running, a 5th synchronous solve is refused.
        assert!(local.reserve_sync().is_err_and(|e| e.contains("already running")));

        // Cancelling one background job while its thread is still running cleanup still refuses
        // the synchronous solve until the thread actually exits.
        let entry = local.find(Some(&async_id)).expect("known");
        assert!(entry.cancel.try_cancel());
        entry.cancelled = true;
        assert_eq!(local.running(), MAX_RUNNING);
        assert!(local.reserve_sync().is_err_and(|e| e.contains("already running")));

        // Once the cancelled thread exits, a synchronous solve takes the freed slot and blocks
        // both another synchronous solve and another background job until released.
        allow_exit.wait();
        handle.join().expect("clean thread exit");
        assert_eq!(local.running(), MAX_RUNNING - 1);
        assert!(local.reserve_sync().is_ok());
        assert_eq!(local.running(), MAX_RUNNING);
        assert!(local.make_room().is_err_and(|e| e.contains("already running")));
        assert!(local.reserve_sync().is_err_and(|e| e.contains("already running")));

        // Releasing the synchronous slot frees room for another background or synchronous job.
        local.release_sync();
        assert_eq!(local.running(), MAX_RUNNING - 1);
        assert!(local.make_room().is_ok());
        assert!(local.reserve_sync().is_ok());
        local.release_sync();
    }

    /// G1: `SyncPermit` is re-entrant on the same thread, releases cleanly on drop or unwind, and
    /// is inherited without consuming a second slot inside a background job started by `start`.
    #[test]
    fn g1_sync_permit_is_reentrant_releases_on_unwind_and_inherits_in_background_jobs() {
        let _exclusive = test_exclusive_slot_budget();
        {
            let outer = try_acquire_sync_slot().expect("outer sync slot");
            assert!(outer.owns_slot);
            assert!(THREAD_HOLDS_SLOT.with(std::cell::Cell::get));
            let inner = try_acquire_sync_slot().expect("nested sync slot on same thread");
            assert!(!inner.owns_slot, "nested call on same thread must not consume a second slot");
            drop(inner);
            assert!(THREAD_HOLDS_SLOT.with(std::cell::Cell::get), "dropping inner permit must keep outer slot held");
            drop(outer);
            assert!(!THREAD_HOLDS_SLOT.with(std::cell::Cell::get), "dropping outer permit clears thread marker");
        }

        // Unwinding while holding a SyncPermit must still release the slot and thread marker.
        let res = std::panic::catch_unwind(|| {
            let _permit = try_acquire_sync_slot().expect("permit before unwind");
            assert!(THREAD_HOLDS_SLOT.with(std::cell::Cell::get));
            panic!("simulated failure");
        });
        assert!(res.is_err());
        assert!(!THREAD_HOLDS_SLOT.with(std::cell::Cell::get), "unwind must release thread slot marker");

        // Inside a background job started by `start`, `try_acquire_sync_slot` inherits the job's
        // existing slot rather than consuming a second one.
        let id = start("sim.solve", "bar", |_, _| {
            let inherited = try_acquire_sync_slot()?;
            if inherited.owns_slot {
                return Err("background job unexpectedly consumed a second slot".into());
            }
            Ok(JobDone { reply: serde_json::json!({"inherited": true}), completed: None })
        })
        .expect("starts");
        let done = settle(&id);
        assert_eq!(done.state, SimJobState::Done, "error: {:?}", done.error);
    }
}
