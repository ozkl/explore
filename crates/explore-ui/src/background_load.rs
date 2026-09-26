//! A small off-the-UI-thread loader, shared by anything that fetches something from the
//! platform that's safe to call off the UI thread (see
//! `Platform::icons_may_load_in_background`) — today that's icons and thumbnails.
//!
//! One worker thread pulls requests off a channel, runs `work`, and sends the result
//! back paired with the request that produced it (so the caller knows which one it is);
//! the caller polls for finished work each frame rather than blocking on it. The thread
//! exits on its own once the loader (and both channel halves) are dropped.

use std::sync::mpsc::{self, Receiver, Sender};

use crate::Repaint;

pub(crate) struct BackgroundLoader<Req, Res> {
    tx: Sender<Req>,
    rx: Receiver<(Req, Res)>,
}

impl<Req, Res> BackgroundLoader<Req, Res>
where
    Req: Send + 'static,
    Res: Send + 'static,
{
    /// `work` runs on the worker thread, once per request, in submission order.
    /// `repaint` is called after each result so the UI picks it up promptly.
    pub(crate) fn new(repaint: Repaint, work: impl Fn(&Req) -> Res + Send + 'static) -> Self {
        let (req_tx, req_rx) = mpsc::channel::<Req>();
        let (res_tx, res_rx) = mpsc::channel::<(Req, Res)>();
        std::thread::spawn(move || {
            for req in req_rx {
                let result = work(&req);
                if res_tx.send((req, result)).is_err() {
                    break; // the loader (and its receiver) was dropped
                }
                repaint();
            }
        });
        Self {
            tx: req_tx,
            rx: res_rx,
        }
    }

    /// Ask for `req` to be loaded. Callers are responsible for not asking twice for the
    /// same thing while it's still pending (the loader itself doesn't dedupe).
    pub(crate) fn request(&self, req: Req) {
        // Only fails if the worker thread panicked; nothing to do about that here beyond
        // not panicking ourselves — the request just never resolves.
        let _ = self.tx.send(req);
    }

    /// Every request that's finished since the last call.
    pub(crate) fn poll(&self) -> impl Iterator<Item = (Req, Res)> {
        self.rx.try_iter()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::{Duration, Instant};

    fn no_repaint() -> Repaint {
        Arc::new(|| {})
    }

    /// Poll `loader` until at least `min` results have arrived in total, up to a few
    /// seconds (this is a real background thread, not something we control the timing of).
    fn wait_for<Req: Send + 'static, Res: Send + 'static>(
        loader: &BackgroundLoader<Req, Res>,
        min: usize,
    ) -> Vec<(Req, Res)> {
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut results = Vec::new();
        while results.len() < min {
            results.extend(loader.poll());
            if results.len() < min {
                assert!(
                    Instant::now() < deadline,
                    "only {} of {min} within 5s",
                    results.len()
                );
                std::thread::sleep(Duration::from_millis(5));
            }
        }
        results
    }

    #[test]
    fn a_request_resolves_on_a_different_thread_than_it_was_made_on() {
        let requester = std::thread::current().id();
        let loader = BackgroundLoader::new(no_repaint(), move |_: &()| std::thread::current().id());
        loader.request(());
        let (_, worker) = wait_for(&loader, 1).remove(0);
        assert_ne!(worker, requester);
    }

    #[test]
    fn results_come_back_paired_with_their_own_request() {
        let loader = BackgroundLoader::new(no_repaint(), |n: &u32| n * 10);
        loader.request(1);
        loader.request(2);
        let mut results = wait_for(&loader, 2);
        results.sort();
        assert_eq!(results, [(1, 10), (2, 20)]);
    }

    #[test]
    fn repaint_fires_once_per_finished_request() {
        let count = Arc::new(AtomicUsize::new(0));
        let repaint_count = count.clone();
        let repaint: Repaint = Arc::new(move || {
            repaint_count.fetch_add(1, Ordering::SeqCst);
        });
        let loader = BackgroundLoader::new(repaint, |n: &u32| *n);
        loader.request(1);
        loader.request(2);
        wait_for(&loader, 2);
        // The repaint call and the result landing in the channel aren't atomic together,
        // so allow the count to still be catching up by a moment.
        std::thread::sleep(Duration::from_millis(50));
        assert_eq!(count.load(Ordering::SeqCst), 2);
    }
}
