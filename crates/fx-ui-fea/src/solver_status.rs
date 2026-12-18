//! The Simulation panel's upfront solver check: whether `fea-worker` is installed and speaks this
//! SolidCraft's protocol, probed once off the window thread when the panel opens (the same probe
//! `sim.ping` reports) and cached until the panel closes or the user checks again.

/// What the last solver check found.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SolverStatus {
    /// A compatible `fea-worker` was found.
    Ready { worker_path: String, worker_version: String },
    /// No `fea-worker` was found.
    Missing,
    /// A `fea-worker` was found but cannot be used (wrong protocol, fails to run).
    Incompatible { worker_path: String, reason: String },
    /// This build cannot run a native worker (the browser).
    Unsupported,
    /// The check itself could not run (its thread failed to start or stopped): the solver's
    /// state is unknown, not known to be bad.
    CheckFailed,
}

impl SolverStatus {
    /// The panel's warning for this status, or `None` when Solve can work.
    #[must_use]
    pub fn banner(&self) -> Option<String> {
        match self {
            Self::Ready { .. } | Self::Unsupported => None,
            Self::Missing => Some(format!(
                "Solver not found: fea-worker is not next to SolidCraft, on PATH or in {}. Solve will not work until it is installed.",
                fx_engine_fea::worker::WORKER_BIN_ENV
            )),
            Self::Incompatible { worker_path, reason } => {
                Some(format!("The solver at {worker_path} cannot be used: {reason}. Solve will not work until it is updated."))
            }
            Self::CheckFailed => Some("Could not check the solver. Solve may still work; use Check Again to retry.".to_owned()),
        }
    }
}

/// Probe the solver now. Blocking (it may run `fea-worker version --json`): call it only off the
/// window thread, through [`SolverCheckJob`].
#[must_use]
pub fn probe_solver() -> SolverStatus {
    #[cfg(target_arch = "wasm32")]
    {
        SolverStatus::Unsupported
    }
    #[cfg(not(target_arch = "wasm32"))]
    {
        let probe = fx_engine_fea::worker::probe_runtime(None);
        classify(probe.worker_path, probe.worker_info.map(|i| i.worker_version), |path| {
            fx_engine_fea::worker::probe_worker_info(std::path::Path::new(path)).err()
        })
    }
}

/// Turn a probe into a status: no path is missing, a path without verified worker info is
/// incompatible (`why` asks the worker again for the reason).
#[cfg(not(target_arch = "wasm32"))]
fn classify(worker_path: Option<String>, version: Option<String>, why: impl FnOnce(&str) -> Option<String>) -> SolverStatus {
    match (worker_path, version) {
        (None, _) => SolverStatus::Missing,
        (Some(worker_path), Some(worker_version)) => SolverStatus::Ready { worker_path, worker_version },
        (Some(worker_path), None) => {
            let reason = why(&worker_path).unwrap_or_else(|| "it did not report a compatible version".to_owned());
            SolverStatus::Incompatible { worker_path, reason }
        }
    }
}

/// A solver check running off the window thread.
pub struct SolverCheckJob {
    #[cfg(not(target_arch = "wasm32"))]
    rx: std::sync::mpsc::Receiver<SolverStatus>,
}

impl SolverCheckJob {
    /// Start a check; `ctx` repaints once it reports, so an idle window shows the result without
    /// polling. In the browser there is no worker to find: the result is ready at once.
    #[must_use]
    pub fn start(ctx: &egui::Context) -> Self {
        #[cfg(not(target_arch = "wasm32"))]
        {
            let ctx = ctx.clone();
            Self::start_with(probe_solver, move || ctx.request_repaint())
        }
        #[cfg(target_arch = "wasm32")]
        {
            let _ = ctx;
            Self {}
        }
    }

    /// Start a check that runs `probe` on a background thread, then calls `done`.
    #[cfg(not(target_arch = "wasm32"))]
    #[must_use]
    pub fn start_with(probe: impl FnOnce() -> SolverStatus + Send + 'static, done: impl FnOnce() + Send + 'static) -> Self {
        let (tx, rx) = std::sync::mpsc::channel();
        // A failed spawn drops `tx`, which `try_poll` reports as a check that could not run.
        let _ = std::thread::Builder::new().name("fx-fea-solver-check".into()).spawn(move || {
            let _ = tx.send(probe());
            done();
        });
        Self { rx }
    }

    /// Non-blocking poll: the status once the check finished.
    pub fn try_poll(&mut self) -> Option<SolverStatus> {
        #[cfg(not(target_arch = "wasm32"))]
        {
            match self.rx.try_recv() {
                Ok(status) => Some(status),
                Err(std::sync::mpsc::TryRecvError::Empty) => None,
                Err(std::sync::mpsc::TryRecvError::Disconnected) => Some(SolverStatus::CheckFailed),
            }
        }
        #[cfg(target_arch = "wasm32")]
        {
            Some(SolverStatus::Unsupported)
        }
    }
}

#[cfg(all(test, not(target_arch = "wasm32")))]
mod tests {
    use super::*;

    #[test]
    fn probes_classify_into_ready_missing_and_incompatible() {
        assert_eq!(classify(None, None, |_| panic!("nothing to ask")), SolverStatus::Missing);
        assert_eq!(
            classify(Some("/w/fea-worker".into()), Some("0.3.0".into()), |_| panic!("ready needs no reason")),
            SolverStatus::Ready { worker_path: "/w/fea-worker".into(), worker_version: "0.3.0".into() }
        );
        let old = classify(Some("/w/fea-worker".into()), None, |p| Some(format!("{p} reports protocol_version 2, expected 3")));
        assert_eq!(
            old,
            SolverStatus::Incompatible { worker_path: "/w/fea-worker".into(), reason: "/w/fea-worker reports protocol_version 2, expected 3".into() }
        );
        let silent = classify(Some("/w/fea-worker".into()), None, |_| None);
        assert!(matches!(silent, SolverStatus::Incompatible { ref reason, .. } if reason.contains("compatible version")));
    }

    #[test]
    fn only_a_usable_solver_has_no_banner() {
        let ready = SolverStatus::Ready { worker_path: "/w".into(), worker_version: "1".into() };
        assert_eq!(ready.banner(), None);
        assert_eq!(SolverStatus::Unsupported.banner(), None);
        let unknown = SolverStatus::CheckFailed.banner().unwrap_or_default();
        assert!(unknown.contains("Could not check") && !unknown.contains("cannot be used"), "{unknown}");
        let missing = SolverStatus::Missing.banner().unwrap_or_default();
        assert!(missing.contains("Solver not found") && missing.contains("Solve will not work"), "{missing}");
        assert!(missing.contains(fx_engine_fea::worker::WORKER_BIN_ENV), "{missing}");
        let bad = SolverStatus::Incompatible { worker_path: "/w/fea-worker".into(), reason: "protocol mismatch".into() }.banner().unwrap_or_default();
        assert!(bad.contains("/w/fea-worker") && bad.contains("protocol mismatch") && bad.contains("Solve will not work"), "{bad}");
    }

    #[test]
    fn the_check_runs_off_thread_and_reports_once_done() {
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let (done_tx, done_rx) = std::sync::mpsc::channel::<()>();
        let mut job = SolverCheckJob::start_with(
            move || {
                let _ = go_rx.recv();
                SolverStatus::Missing
            },
            move || {
                let _ = done_tx.send(());
            },
        );
        // The probe is held: polling never waits for it.
        assert_eq!(job.try_poll(), None);
        go_tx.send(()).unwrap();
        let mut got = None;
        for _ in 0..500 {
            got = job.try_poll();
            if got.is_some() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert_eq!(got, Some(SolverStatus::Missing));
        // The window is asked to repaint once the status is in.
        assert!(done_rx.recv_timeout(std::time::Duration::from_secs(5)).is_ok());
    }
}
