//! Finder sends file URLs through the macOS application lifecycle, including before the page listens.

use std::path::Path;
#[cfg(target_os = "macos")]
use std::sync::Mutex;
#[cfg(target_os = "macos")]
use tauri::{AppHandle, Emitter, Manager};

/// Returns true when a Finder-opened path is a supported Laylark design, GDSII stream,
/// workspace config/envelope, or workspace directory.
#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn is_supported_opened_path(path: &Path) -> bool {
    if path.is_dir() {
        return true;
    }
    if let Some(name) = path.file_name().and_then(|n| n.to_str())
        && (name.eq_ignore_ascii_case("eval-config.json")
            || name.eq_ignore_ascii_case("envelope.json"))
    {
        return true;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .is_some_and(|ext| {
            ext.eq_ignore_ascii_case("lyk")
                || ext.eq_ignore_ascii_case("gds")
                || ext.eq_ignore_ascii_case("gdsii")
                || ext.eq_ignore_ascii_case("gds2")
        })
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
fn filter_opened_urls(urls: Vec<tauri::Url>) -> Vec<String> {
    urls.into_iter()
        .filter_map(|url| url.to_file_path().ok())
        .filter(|path| is_supported_opened_path(path))
        .map(|path| path.to_string_lossy().into_owned())
        .collect()
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
#[derive(Default, Debug)]
struct OpenedQueue {
    ready: bool,
    paths: Vec<String>,
}

#[cfg_attr(not(target_os = "macos"), allow(dead_code))]
impl OpenedQueue {
    /// Take the first file queued before the page became ready, if any.
    fn take_initial(&mut self) -> Option<String> {
        if self.paths.is_empty() {
            None
        } else {
            Some(self.paths.remove(0))
        }
    }

    /// Mark the frontend listener ready and return any remaining queued paths to emit.
    fn mark_ready(&mut self) -> Vec<String> {
        self.ready = true;
        std::mem::take(&mut self.paths)
    }

    /// Record incoming paths; returns `Some(paths)` when ready to emit immediately,
    /// or `None` when buffered until the page finishes startup.
    fn push(&mut self, paths: Vec<String>) -> Option<Vec<String>> {
        if paths.is_empty() {
            return None;
        }
        if self.ready {
            Some(paths)
        } else {
            self.paths.extend(paths);
            None
        }
    }
}

#[cfg(target_os = "macos")]
#[derive(Default)]
pub struct OpenedFiles(Mutex<OpenedQueue>);

#[cfg(target_os = "macos")]
pub fn initial(app: &AppHandle) -> Option<String> {
    let state = app.state::<OpenedFiles>();
    let mut pending = state.0.lock().unwrap_or_else(|e| e.into_inner());
    pending.take_initial()
}

#[cfg(target_os = "macos")]
pub fn ready(app: &AppHandle) {
    let state = app.state::<OpenedFiles>();
    let paths = {
        let mut pending = state.0.lock().unwrap_or_else(|e| e.into_inner());
        pending.mark_ready()
    };
    if !paths.is_empty() {
        let _ = app.emit_to("main", "opened-files", paths);
    }
}

#[cfg(target_os = "macos")]
pub fn opened(app: &AppHandle, urls: Vec<tauri::Url>) {
    let paths = filter_opened_urls(urls);
    if paths.is_empty() {
        return;
    }
    let state = app.state::<OpenedFiles>();
    let emit_now = {
        let mut pending = state.0.lock().unwrap_or_else(|e| e.into_inner());
        pending.push(paths)
    };
    if let Some(paths) = emit_now {
        let _ = app.emit_to("main", "opened-files", paths);
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use super::{OpenedQueue, filter_opened_urls, is_supported_opened_path};

    #[test]
    fn opened_queue_buffers_before_ready_takes_initial_and_flushes_on_ready() {
        let mut q = OpenedQueue::default();
        assert_eq!(q.take_initial(), None);

        // Before ready: paths are buffered and nothing emits immediately.
        assert_eq!(q.push(vec!["/a/first.lyk".into(), "/a/second.gds".into()]), None);
        assert_eq!(q.push(vec!["/a/third.gdsii".into()]), None);
        assert_eq!(q.push(vec![]), None);

        // initial_target consumes the first queued path.
        assert_eq!(q.take_initial().as_deref(), Some("/a/first.lyk"));

        // mark_ready flushes the remaining buffered paths once and switches to immediate delivery.
        assert_eq!(
            q.mark_ready(),
            vec!["/a/second.gds".to_string(), "/a/third.gdsii".to_string()]
        );
        assert!(q.mark_ready().is_empty());
        assert_eq!(q.take_initial(), None);

        // After ready: incoming files emit immediately instead of buffering.
        assert_eq!(
            q.push(vec!["/b/live open.GDSII".into()]),
            Some(vec!["/b/live open.GDSII".to_string()])
        );
        assert_eq!(q.push(vec![]), None);
    }

    #[test]
    fn opened_path_filter_keeps_supported_files_and_dirs_and_drops_unrelated_extensions() {
        for ok in [
            "/ws/main.lyk",
            "/ws/TOP.LYK",
            "/ws/chip.gds",
            "/ws/chip.GDSII",
            "/ws/chip.gds2",
            "/ws/eval-config.json",
            "/ws/EVAL-CONFIG.JSON",
            "/ws/envelope.json",
        ] {
            assert!(is_supported_opened_path(Path::new(ok)), "expected supported: {ok}");
        }
        assert!(
            is_supported_opened_path(&std::env::temp_dir()),
            "existing directories must be accepted"
        );
        for bad in [
            "/ws/notes.txt",
            "/ws/settings.json",
            "/ws/readme.md",
            "/ws/preview.png",
        ] {
            assert!(!is_supported_opened_path(Path::new(bad)), "expected rejected: {bad}");
        }

        let dir_url = tauri::Url::from_file_path(std::env::temp_dir()).expect("temp dir URL");
        #[cfg(windows)]
        let (good_url, bad_url) = (
            tauri::Url::parse("file:///C:/Layouts/my%20cell.lyk").unwrap(),
            tauri::Url::parse("file:///C:/Layouts/notes.txt").unwrap(),
        );
        #[cfg(not(windows))]
        let (good_url, bad_url) = (
            tauri::Url::parse("file:///tmp/my%20cell.lyk").unwrap(),
            tauri::Url::parse("file:///tmp/notes.txt").unwrap(),
        );
        let http_url = tauri::Url::parse("https://example.com/chip.lyk").unwrap();
        let filtered = filter_opened_urls(vec![bad_url, http_url, good_url, dir_url]);
        assert_eq!(filtered.len(), 2);
        assert!(filtered[0].ends_with("my cell.lyk"), "unexpected decoded path: {}", filtered[0]);
        assert_eq!(Path::new(&filtered[1]), std::env::temp_dir().as_path());
    }
}
