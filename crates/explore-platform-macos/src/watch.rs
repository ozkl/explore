//! Directory change notifications, backed by FSEvents through the `notify` crate.

use std::path::Path;
use std::sync::Arc;

use explore_platform::{PlatformError, Result, WatchHandle};
use notify::{Event, EventKind, RecursiveMode, Watcher};

pub(crate) fn watch(dir: &Path, on_change: Arc<dyn Fn() + Send + Sync>) -> Result<WatchHandle> {
    let mut watcher = notify::recommended_watcher(move |event: notify::Result<Event>| {
        // Opening or reading a file is not a listing change.
        if matches!(event, Ok(ref e) if !matches!(e.kind, EventKind::Access(_))) {
            on_change();
        }
    })
    .map_err(|e| PlatformError::Watch(e.to_string()))?;
    watcher
        .watch(dir, RecursiveMode::NonRecursive)
        .map_err(|e| PlatformError::Watch(e.to_string()))?;
    Ok(WatchHandle::new(watcher))
}

#[cfg(test)]
mod tests {
    use std::sync::mpsc;
    use std::time::Duration;

    use super::*;

    #[test]
    fn reports_a_file_created_in_the_watched_dir() {
        let dir = std::env::temp_dir().join(format!("explore-watch-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        // FSEvents reports canonical paths; resolve symlinks like /var -> /private/var.
        let dir = dir.canonicalize().unwrap();

        let (tx, rx) = mpsc::channel();
        let handle = watch(
            &dir,
            Arc::new(move || {
                let _ = tx.send(());
            }),
        )
        .unwrap();

        // FSEvents may still deliver the directory's own creation; let that settle so the
        // signal we wait for below can only come from the write.
        while rx.recv_timeout(Duration::from_millis(700)).is_ok() {}

        std::fs::write(dir.join("new.txt"), b"hi").unwrap();
        let got = rx.recv_timeout(Duration::from_secs(5));

        drop(handle);
        std::fs::remove_dir_all(&dir).ok();
        assert!(got.is_ok(), "no change notification within 5s of the write");
    }
}
