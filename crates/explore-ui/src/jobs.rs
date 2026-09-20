//! Runs copy/move/delete on a worker thread, one job at a time, and relays progress and
//! name-clash questions to the UI. No egui in here.

use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use explore_core::ops::{self, Conflict, Observer, Outcome, Progress, Resolution, TransferKind};

use crate::Repaint;

/// Progress messages closer together than this are dropped, so a folder of 100k small
/// files doesn't flood the UI thread.
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

#[derive(Debug, Clone)]
pub enum JobSpec {
    Transfer {
        kind: TransferKind,
        sources: Vec<PathBuf>,
        dest_dir: PathBuf,
    },
    Delete {
        paths: Vec<PathBuf>,
    },
}

impl JobSpec {
    pub fn title(&self) -> String {
        let items = |n: usize| format!("{n} item{}", if n == 1 { "" } else { "s" });
        match self {
            Self::Transfer { kind, sources, .. } => {
                let verb = if *kind == TransferKind::Copy {
                    "Copying"
                } else {
                    "Moving"
                };
                format!("{verb} {}", items(sources.len()))
            }
            Self::Delete { paths } => format!("Deleting {}", items(paths.len())),
        }
    }
}

pub struct Finished {
    pub spec: JobSpec,
    pub outcome: Outcome,
    pub deleted: usize,
    pub error: Option<io::Error>,
}

/// A name clash waiting for the user's answer.
pub struct PendingConflict {
    pub conflict: Conflict,
    /// The "apply to all remaining" checkbox.
    pub apply_to_all: bool,
    reply: Sender<(Resolution, bool)>,
}

enum Event {
    Progress(Progress),
    Conflict(Conflict, Sender<(Resolution, bool)>),
    Done(Finished),
}

pub struct ActiveJob {
    pub title: String,
    pub progress: Progress,
    pub conflict: Option<PendingConflict>,
    pub started: Instant,
    rx: Receiver<Event>,
    cancel: Arc<AtomicBool>,
}

pub struct JobManager {
    repaint: Repaint,
    queue: VecDeque<JobSpec>,
    active: Option<ActiveJob>,
}

impl JobManager {
    pub fn new(repaint: Repaint) -> Self {
        Self {
            repaint,
            queue: VecDeque::new(),
            active: None,
        }
    }

    pub fn submit(&mut self, spec: JobSpec) {
        self.queue.push_back(spec);
        (self.repaint)();
    }

    pub fn is_busy(&self) -> bool {
        self.active.is_some() || !self.queue.is_empty()
    }

    pub fn active(&self) -> Option<&ActiveJob> {
        self.active.as_ref()
    }

    pub fn active_mut(&mut self) -> Option<&mut ActiveJob> {
        self.active.as_mut()
    }

    /// Ask the running job to stop after the current item.
    pub fn cancel(&mut self) {
        if let Some(a) = &self.active {
            a.cancel.store(true, Ordering::Relaxed);
            // A job blocked on a question would never notice; answer it.
            if let Some(c) = &a.conflict {
                let _ = c.reply.send((Resolution::Cancel, false));
            }
        }
        if let Some(a) = &mut self.active {
            a.conflict = None;
        }
        self.queue.clear();
    }

    /// Answer the pending name clash, using the dialog's "apply to all" state.
    pub fn answer_conflict(&mut self, resolution: Resolution) {
        if let Some(a) = &mut self.active
            && let Some(c) = a.conflict.take()
        {
            let _ = c.reply.send((resolution, c.apply_to_all));
        }
    }

    /// Pull in worker messages and start queued jobs. Returns the jobs that finished.
    pub fn poll(&mut self) -> Vec<Finished> {
        let mut finished = Vec::new();
        loop {
            if self.active.is_none() {
                match self.queue.pop_front() {
                    Some(spec) => self.active = Some(self.start(spec)),
                    None => return finished,
                }
            }
            let Some(active) = self.active.as_mut() else {
                continue;
            };
            loop {
                match active.rx.try_recv() {
                    Ok(Event::Progress(p)) => active.progress = p,
                    Ok(Event::Conflict(conflict, reply)) => {
                        active.conflict = Some(PendingConflict {
                            conflict,
                            apply_to_all: false,
                            reply,
                        });
                    }
                    Ok(Event::Done(done)) => {
                        finished.push(done);
                        self.active = None;
                        break;
                    }
                    Err(mpsc::TryRecvError::Empty) => return finished,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        // The worker died without reporting (it panicked).
                        self.active = None;
                        break;
                    }
                }
            }
        }
    }

    fn start(&self, spec: JobSpec) -> ActiveJob {
        let (tx, rx) = mpsc::channel();
        let cancel = Arc::new(AtomicBool::new(false));
        let mut observer = WorkerObserver {
            tx: tx.clone(),
            cancel: cancel.clone(),
            repaint: self.repaint.clone(),
            sticky: None,
            last_sent: None,
        };
        let title = spec.title();
        let repaint = self.repaint.clone();
        std::thread::spawn(move || {
            let done = match spec.clone() {
                JobSpec::Transfer {
                    kind,
                    sources,
                    dest_dir,
                } => {
                    let (outcome, error) = ops::transfer(kind, &sources, &dest_dir, &mut observer);
                    Finished {
                        spec,
                        outcome,
                        deleted: 0,
                        error,
                    }
                }
                JobSpec::Delete { paths } => {
                    let (deleted, error) = ops::delete_permanently(&paths, &mut observer);
                    Finished {
                        spec,
                        outcome: Outcome::default(),
                        deleted,
                        error,
                    }
                }
            };
            let _ = tx.send(Event::Done(done));
            repaint();
        });
        ActiveJob {
            title,
            progress: Progress::default(),
            conflict: None,
            started: Instant::now(),
            rx,
            cancel,
        }
    }
}

struct WorkerObserver {
    tx: Sender<Event>,
    cancel: Arc<AtomicBool>,
    repaint: Repaint,
    /// "Apply to all": the answer to reuse for every later clash.
    sticky: Option<Resolution>,
    last_sent: Option<Instant>,
}

impl Observer for WorkerObserver {
    fn progress(&mut self, progress: &Progress) {
        let done = progress.items_done == progress.items_total;
        if !done
            && self
                .last_sent
                .is_some_and(|t| t.elapsed() < PROGRESS_INTERVAL)
        {
            return;
        }
        self.last_sent = Some(Instant::now());
        let _ = self.tx.send(Event::Progress(progress.clone()));
        (self.repaint)();
    }

    fn conflict(&mut self, conflict: &Conflict) -> Resolution {
        if let Some(sticky) = self.sticky {
            return sticky;
        }
        let (reply_tx, reply_rx) = mpsc::channel();
        let _ = self.tx.send(Event::Conflict(conflict.clone(), reply_tx));
        (self.repaint)();
        match reply_rx.recv() {
            Ok((resolution, apply_to_all)) => {
                if apply_to_all && resolution != Resolution::Cancel {
                    self.sticky = Some(resolution);
                }
                resolution
            }
            Err(_) => Resolution::Cancel,
        }
    }

    fn cancelled(&self) -> bool {
        self.cancel.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::time::Duration;

    use super::*;

    fn run_to_end(
        jobs: &mut JobManager,
        mut on_conflict: impl FnMut(&mut JobManager),
    ) -> Vec<Finished> {
        let start = Instant::now();
        let mut out = Vec::new();
        while jobs.is_busy() {
            out.extend(jobs.poll());
            if jobs.active().is_some_and(|a| a.conflict.is_some()) {
                on_conflict(jobs);
            }
            assert!(start.elapsed() < Duration::from_secs(5), "timed out");
            std::thread::sleep(Duration::from_millis(2));
        }
        out.extend(jobs.poll());
        out
    }

    fn copy_job(src: Vec<PathBuf>, dest: PathBuf) -> JobSpec {
        JobSpec::Transfer {
            kind: TransferKind::Copy,
            sources: src,
            dest_dir: dest,
        }
    }

    fn manager() -> JobManager {
        JobManager::new(Arc::new(|| {}))
    }

    #[test]
    fn runs_a_copy_and_reports_the_outcome() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a.txt"), "a").unwrap();
        fs::create_dir(t.path().join("d")).unwrap();
        let mut jobs = manager();
        jobs.submit(copy_job(vec![t.path().join("a.txt")], t.path().join("d")));
        let done = run_to_end(&mut jobs, |_| {});
        assert_eq!(done.len(), 1);
        assert!(done[0].error.is_none());
        assert_eq!(done[0].outcome.copied, [t.path().join("d/a.txt")]);
        assert!(t.path().join("d/a.txt").exists());
    }

    #[test]
    fn jobs_run_one_after_another() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a"), "").unwrap();
        fs::write(t.path().join("b"), "").unwrap();
        fs::create_dir(t.path().join("d")).unwrap();
        let mut jobs = manager();
        jobs.submit(copy_job(vec![t.path().join("a")], t.path().join("d")));
        jobs.submit(copy_job(vec![t.path().join("b")], t.path().join("d")));
        let done = run_to_end(&mut jobs, |_| {});
        assert_eq!(done.len(), 2);
        assert!(t.path().join("d/a").exists() && t.path().join("d/b").exists());
    }

    #[test]
    fn a_clash_pauses_the_job_until_answered() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a.txt"), "new").unwrap();
        fs::create_dir(t.path().join("d")).unwrap();
        fs::write(t.path().join("d/a.txt"), "old").unwrap();
        let mut jobs = manager();
        jobs.submit(copy_job(vec![t.path().join("a.txt")], t.path().join("d")));
        let mut asked = 0;
        let done = run_to_end(&mut jobs, |j| {
            asked += 1;
            assert!(
                j.active()
                    .unwrap()
                    .conflict
                    .as_ref()
                    .unwrap()
                    .conflict
                    .replaceable
            );
            j.answer_conflict(Resolution::Replace);
        });
        assert_eq!(asked, 1);
        assert_eq!(done[0].outcome.replaced, 1);
        assert_eq!(fs::read_to_string(t.path().join("d/a.txt")).unwrap(), "new");
    }

    #[test]
    fn apply_to_all_answers_later_clashes_without_asking() {
        let t = tempfile::tempdir().unwrap();
        fs::create_dir(t.path().join("d")).unwrap();
        for n in ["a", "b", "c"] {
            fs::write(t.path().join(n), "new").unwrap();
            fs::write(t.path().join("d").join(n), "old").unwrap();
        }
        let srcs = ["a", "b", "c"].map(|n| t.path().join(n)).to_vec();
        let mut jobs = manager();
        jobs.submit(copy_job(srcs, t.path().join("d")));
        let mut asked = 0;
        let done = run_to_end(&mut jobs, |j| {
            asked += 1;
            j.active_mut()
                .unwrap()
                .conflict
                .as_mut()
                .unwrap()
                .apply_to_all = true;
            j.answer_conflict(Resolution::Skip);
        });
        assert_eq!(asked, 1, "asked once, then reused the answer");
        assert_eq!(done[0].outcome.skipped, 3);
    }

    #[test]
    fn cancelling_while_a_question_is_open_ends_the_job() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("a"), "n").unwrap();
        fs::create_dir(t.path().join("d")).unwrap();
        fs::write(t.path().join("d/a"), "o").unwrap();
        let mut jobs = manager();
        jobs.submit(copy_job(vec![t.path().join("a")], t.path().join("d")));
        let done = run_to_end(&mut jobs, |j| j.cancel());
        assert!(done[0].outcome.cancelled);
        assert_eq!(fs::read_to_string(t.path().join("d/a")).unwrap(), "o");
    }

    #[test]
    fn delete_job_removes_items() {
        let t = tempfile::tempdir().unwrap();
        fs::write(t.path().join("x"), "").unwrap();
        let mut jobs = manager();
        jobs.submit(JobSpec::Delete {
            paths: vec![t.path().join("x")],
        });
        let done = run_to_end(&mut jobs, |_| {});
        assert_eq!(done[0].deleted, 1);
        assert!(!t.path().join("x").exists());
    }

    #[test]
    fn a_failing_job_reports_its_error() {
        let t = tempfile::tempdir().unwrap();
        let mut jobs = manager();
        jobs.submit(copy_job(
            vec![t.path().join("missing")],
            t.path().to_path_buf(),
        ));
        let done = run_to_end(&mut jobs, |_| {});
        assert!(done[0].error.is_some());
    }
}
