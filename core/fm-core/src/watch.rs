//! 目录实时监听：FSEvents（经 notify crate）→ 100 ms 合并 → 回调变化路径。
//!
//! 只监听一层（不递归），因为界面一次只显示一个目录的直接子项。
//! 事件在后台线程合并，合并窗口固定 100 ms：窗口内同一路径只报一次，
//! 避免一次「生成 1 万个文件」把界面刷成幻灯片。

use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::thread::JoinHandle;
use std::time::Duration;

use notify::{RecursiveMode, Watcher};

use crate::entry::ListError;

/// 合并窗口：一次批量变化最多每 100 ms 汇报一次。
pub const MERGE_WINDOW: Duration = Duration::from_millis(100);

/// 监听事件。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum WatchEvent {
    /// 目录内这些路径发生了变化（新增 / 删除 / 修改，调用方自己 stat 判定）。
    Paths(Vec<PathBuf>),
    /// 变化范围无法确定（监听出错、事件被丢弃等），调用方应整目录重读。
    Rescan,
    /// 被监听的目录本身被删除或改名，界面应跳到上一级。
    DirectoryGone,
}

/// 一个目录的监听器。丢弃即停止监听。
#[derive(Debug)]
pub struct DirectoryWatcher {
    stop: mpsc::Sender<()>,
    thread: Option<JoinHandle<()>>,
}

impl DirectoryWatcher {
    /// 主动停止监听，并等后台线程退出。
    pub fn stop(mut self) {
        let _ = self.stop.send(());
        if let Some(handle) = self.thread.take() {
            let _ = handle.join();
        }
    }
}

impl Drop for DirectoryWatcher {
    fn drop(&mut self) {
        // 只通知退出，不 join：界面线程上 drop 时不能等（合并循环最长 50 ms
        // 才检查一次停止信号），线程会自己收尾退出。
        let _ = self.stop.send(());
        let _ = self.thread.take();
    }
}

/// 开始监听 `dir`（只一层）。
///
/// `on_event` 在后台线程被调用，界面层负责切回主线程。
pub fn watch_directory(
    dir: &Path,
    on_event: impl FnMut(WatchEvent) + Send + 'static,
) -> Result<DirectoryWatcher, ListError> {
    watch_directory_with_window(dir, MERGE_WINDOW, on_event)
}

/// 同 [`watch_directory`]，可指定合并窗口（测试用短窗口）。
pub fn watch_directory_with_window(
    dir: &Path,
    window: Duration,
    mut on_event: impl FnMut(WatchEvent) + Send + 'static,
) -> Result<DirectoryWatcher, ListError> {
    // FSEvents 给的是真实路径（/tmp 实际是 /private/tmp），
    // 不规范化的话 `path.parent() == Some(dir)` 永远不成立。
    let dir = std::fs::canonicalize(dir).map_err(ListError::from)?;
    let meta = std::fs::symlink_metadata(&dir).map_err(ListError::from)?;
    if !meta.is_dir() {
        return Err(ListError::NotADirectory);
    }

    let (raw_tx, raw_rx) = mpsc::channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(move |res| {
        // 接收端没了就静默丢弃。
        let _ = raw_tx.send(res);
    })
    .map_err(|err| ListError::Io(format!("创建监听失败：{err}")))?;

    watcher
        .watch(&dir, RecursiveMode::NonRecursive)
        .map_err(|err| ListError::Io(format!("监听目录失败：{err}")))?;

    let (stop_tx, stop_rx) = mpsc::channel::<()>();
    let watch_dir = dir.clone();
    let thread = std::thread::Builder::new()
        .name(format!("fm-watch {}", dir.display()))
        .spawn(move || {
            // watcher 必须活到线程结束，否则监听会停。
            let _watcher = watcher;
            run_merge_loop(&watch_dir, window, &raw_rx, &stop_rx, &mut on_event);
        })
        .map_err(|err| ListError::Io(format!("启动监听线程失败：{err}")))?;

    Ok(DirectoryWatcher {
        stop: stop_tx,
        thread: Some(thread),
    })
}

fn run_merge_loop(
    dir: &Path,
    window: Duration,
    raw_rx: &mpsc::Receiver<notify::Result<notify::Event>>,
    stop_rx: &mpsc::Receiver<()>,
    on_event: &mut impl FnMut(WatchEvent),
) {
    let mut pending: HashSet<PathBuf> = HashSet::new();
    let mut needs_rescan = false;

    loop {
        if !stop_rx.try_recv().is_err() {
            return;
        }

        let first = match raw_rx.recv_timeout(Duration::from_millis(50)) {
            Ok(res) => res,
            Err(RecvTimeoutError::Timeout) => continue,
            Err(RecvTimeoutError::Disconnected) => return,
        };
        collect_event(dir, first, &mut pending, &mut needs_rescan);

        // 合并窗口：把这段时间内到达的事件都并进来。
        let deadline = std::time::Instant::now() + window;
        loop {
            let remaining = deadline.saturating_duration_since(std::time::Instant::now());
            if remaining.is_zero() {
                break;
            }
            match raw_rx.recv_timeout(remaining) {
                Ok(res) => collect_event(dir, res, &mut pending, &mut needs_rescan),
                Err(RecvTimeoutError::Timeout) => break,
                Err(RecvTimeoutError::Disconnected) => break,
            }
        }

        if !stop_rx.try_recv().is_err() {
            return;
        }

        // 目录自己没了（被删或改名）：单独汇报一次并退出。
        // 这一步要在 pending 判空之前做 —— 目录被删时 FSEvents 可能只给一个
        // 空路径事件或一个错误，pending 里什么也没有。
        let dir_gone = match std::fs::symlink_metadata(dir) {
            Ok(meta) => !meta.is_dir(),
            Err(_) => true,
        };
        if dir_gone {
            on_event(WatchEvent::DirectoryGone);
            return;
        }

        if needs_rescan {
            needs_rescan = false;
            pending.clear();
            on_event(WatchEvent::Rescan);
            continue;
        }

        if pending.is_empty() {
            continue;
        }

        let mut paths: Vec<PathBuf> = pending.drain().collect();
        paths.sort();
        on_event(WatchEvent::Paths(paths));
    }
}

/// 只收被监听目录的直接子项；目录自身的事件单独判定。
fn collect_event(
    dir: &Path,
    res: notify::Result<notify::Event>,
    pending: &mut HashSet<PathBuf>,
    needs_rescan: &mut bool,
) {
    let Ok(event) = res else {
        // 监听出错（例如事件队列溢出）：范围不明，让调用方整目录重读。
        // 注意不能把 dir 自己塞进 pending —— 那会被当成一个子项插进列表。
        *needs_rescan = true;
        return;
    };
    // 事件可能带「需要重新扫描」的标记（部分后端用它表示批量变化）。
    if event.need_rescan() {
        *needs_rescan = true;
        return;
    }
    for path in event.paths {
        if path == dir {
            // 目录自身的属性变化：不当作子项变化，忽略。
            continue;
        }
        if path.parent() == Some(dir) {
            pending.insert(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::mpsc::channel;
    use std::time::Instant;

    fn wait_for_paths(rx: &mpsc::Receiver<WatchEvent>, timeout: Duration) -> Option<Vec<PathBuf>> {
        let deadline = Instant::now() + timeout;
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(50)) {
                Ok(WatchEvent::Paths(paths)) => return Some(paths),
                Ok(WatchEvent::Rescan) => continue,
                Ok(WatchEvent::DirectoryGone) => return None,
                Err(_) => continue,
            }
        }
        None
    }

    #[test]
    fn reports_new_file() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let (tx, rx) = channel();
        let _watcher = watch_directory(&dir, move |event| {
            let _ = tx.send(event);
        })
        .unwrap();

        // 给 FSEvents 一点启动时间。
        std::thread::sleep(Duration::from_millis(600));
        std::fs::write(dir.join("new.txt"), b"hi").unwrap();

        let paths = wait_for_paths(&rx, Duration::from_secs(20)).expect("应收到变化路径");
        assert!(
            paths.iter().any(|p| p.file_name().unwrap() == "new.txt"),
            "未包含 new.txt：{paths:?}"
        );
    }

    #[test]
    fn merges_many_files_into_few_events() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().to_path_buf();
        let (tx, rx) = channel();
        let _watcher = watch_directory(&dir, move |event| {
            let _ = tx.send(event);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(600));

        for i in 0..200 {
            std::fs::write(dir.join(format!("f{i}.txt")), b"x").unwrap();
        }

        let mut seen: HashSet<PathBuf> = HashSet::new();
        let mut batches = 0;
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline && seen.len() < 200 {
            match rx.recv_timeout(Duration::from_millis(200)) {
                Ok(WatchEvent::Paths(paths)) => {
                    batches += 1;
                    seen.extend(paths);
                }
                Ok(WatchEvent::Rescan) => continue,
                Ok(WatchEvent::DirectoryGone) => break,
                Err(_) => continue,
            }
        }
        assert!(seen.len() >= 200, "只收到 {} 个路径", seen.len());
        assert!(batches < 200, "没有合并：{batches} 批");
    }

    #[test]
    fn ignores_nested_paths() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("alias");
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        std::os::unix::fs::symlink(&real, &dir).unwrap();
        std::fs::create_dir(dir.join("sub")).unwrap();
        let (tx, rx) = channel();
        let _watcher = watch_directory(&dir, move |event| {
            let _ = tx.send(event);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(600));

        std::fs::write(dir.join("sub").join("deep.txt"), b"x").unwrap();
        std::fs::write(dir.join("sibling.txt"), b"x").unwrap();

        // FSEvents 返回规范路径。允许 sub 自身的变更，但不应收到 sub/deep.txt。
        let root = std::fs::canonicalize(&dir).unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            let paths = wait_for_paths(&rx, remaining).expect("应收到直接子项的事件");
            assert!(
                paths.iter().all(|path| path.parent() == Some(&root)),
                "不应汇报子目录里的路径：{paths:?}，监听目录 {root:?}"
            );
            if paths.contains(&root.join("sibling.txt")) {
                break;
            }
        }
    }

    /// 用符号链接路径监听时也要能收到子项变化（/tmp 实际是 /private/tmp）。
    #[test]
    fn works_through_symlinked_path() {
        let tmp = tempfile::tempdir().unwrap();
        let real = tmp.path().join("real");
        std::fs::create_dir(&real).unwrap();
        let link = tmp.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        let (tx, rx) = channel();
        // 用符号链接路径去监听。
        let _watcher = watch_directory(&link, move |event| {
            let _ = tx.send(event);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(600));

        // 通过真实路径写文件，事件里的路径是真实路径。
        std::fs::write(real.join("through-link.txt"), b"x").unwrap();

        let paths = wait_for_paths(&rx, Duration::from_secs(20)).expect("应收到变化路径");
        assert!(
            paths
                .iter()
                .any(|p| p.file_name().unwrap() == "through-link.txt"),
            "符号链接路径监听应能收到事件：{paths:?}"
        );
    }

    #[test]
    fn reports_directory_gone() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path().join("target");
        std::fs::create_dir(&dir).unwrap();
        let (tx, rx) = channel();
        let _watcher = watch_directory(&dir, move |event| {
            let _ = tx.send(event);
        })
        .unwrap();
        std::thread::sleep(Duration::from_millis(600));

        std::fs::remove_dir(&dir).unwrap();

        let mut gone = false;
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            match rx.recv_timeout(Duration::from_millis(100)) {
                Ok(WatchEvent::DirectoryGone) => {
                    gone = true;
                    break;
                }
                Ok(WatchEvent::Paths(_)) | Ok(WatchEvent::Rescan) => continue,
                Err(_) => continue,
            }
        }
        assert!(gone, "目录被删后应汇报 DirectoryGone");
    }

    #[test]
    fn missing_directory_is_rejected() {
        let tmp = tempfile::tempdir().unwrap();
        let missing = tmp.path().join("nope");
        let result = watch_directory(&missing, |_| {});
        assert!(
            matches!(result, Err(ListError::NotFound)),
            "缺失目录应返回 NotFound"
        );
    }
}
