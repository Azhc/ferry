//! 文件操作队列：复制、移动、重命名、新建、永久删除。
//!
//! 单线程顺序执行（并发多个大复制会互相抢磁盘，总体更慢）。
//! 每个任务可暂停、继续、取消，进度通过 `OpObserver` 回调。
//!
//! 移到废纸篓不在这里做：Swift 端用 `FileManager.trashItem` 更省事，
//! 而且能顺带记下原位置用于撤销。

use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// 要执行的操作。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpTask {
    /// 复制文件或目录到目标目录（或目标路径）。
    Copy { sources: Vec<PathBuf>, destination: PathBuf },
    /// 移动文件或目录到目标目录。
    Move { sources: Vec<PathBuf>, destination: PathBuf },
    /// 重命名（同目录内改名）。
    Rename { from: PathBuf, to_name: String },
    /// 新建文件夹。
    NewFolder { parent: PathBuf, name: String },
    /// 永久删除。
    Delete { targets: Vec<PathBuf> },
}

impl OpTask {
    /// 用于界面显示的一行描述。
    pub fn title(&self) -> String {
        match self {
            OpTask::Copy { sources, .. } => {
                if sources.len() == 1 {
                    format!("复制 {}", display_name(&sources[0]))
                } else {
                    format!("复制 {} 个项目", sources.len())
                }
            }
            OpTask::Move { sources, .. } => {
                if sources.len() == 1 {
                    format!("移动 {}", display_name(&sources[0]))
                } else {
                    format!("移动 {} 个项目", sources.len())
                }
            }
            OpTask::Rename { from, to_name } => {
                format!("重命名 {} → {}", display_name(from), to_name)
            }
            OpTask::NewFolder { name, .. } => format!("新建文件夹 {name}"),
            OpTask::Delete { targets } => {
                if targets.len() == 1 {
                    format!("删除 {}", display_name(&targets[0]))
                } else {
                    format!("删除 {} 个项目", targets.len())
                }
            }
        }
    }
}

fn display_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.to_string_lossy().into_owned())
}

/// 同名冲突时用户的选择。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConflictChoice {
    Replace,
    Skip,
    /// 保留两者，自动加「 2」后缀。
    KeepBoth,
    /// 替换，并对后续所有冲突执行同样操作。
    ReplaceAll,
    /// 跳过，并对后续所有冲突执行同样操作。
    SkipAll,
    /// 保留两者，并对后续所有冲突执行同样操作。
    KeepBothAll,
    /// 取消整个任务。
    Cancel,
}

impl ConflictChoice {
    /// 这个选择是否应当记住并应用到后续冲突。
    pub fn is_sticky(self) -> bool {
        matches!(
            self,
            ConflictChoice::ReplaceAll | ConflictChoice::SkipAll | ConflictChoice::KeepBothAll
        )
    }

    /// 记住后，后续冲突实际执行的简化选择。
    pub fn sticky_value(self) -> Option<ConflictChoice> {
        match self {
            ConflictChoice::ReplaceAll => Some(ConflictChoice::Replace),
            ConflictChoice::SkipAll => Some(ConflictChoice::Skip),
            ConflictChoice::KeepBothAll => Some(ConflictChoice::KeepBoth),
            _ => None,
        }
    }
}

/// 进度快照。限频在调用方做。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OpProgress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    /// 当前正在处理的文件。
    pub current: String,
    /// 字节/秒。
    pub bytes_per_second: u64,
}

impl OpProgress {
    pub fn fraction(&self) -> f64 {
        if self.total_bytes == 0 {
            0.0
        } else {
            (self.done_bytes as f64 / self.total_bytes as f64).clamp(0.0, 1.0)
        }
    }
}

/// 任务结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OpOutcome {
    /// 全部完成。`copied` 是实际处理的条目数，`skipped` 是被冲突跳过的条目数。
    Done { copied: u64, skipped: u64 },
    Cancelled,
    Failed(String),
}

/// 由调用方（Swift）实现。
pub trait OpObserver: Send + Sync {
    /// 任务开始，`total_bytes` 是预估总字节数。
    fn on_started(&self, title: String, total_bytes: u64);
    fn on_progress(&self, progress: OpProgress);
    /// 同名冲突，必须同步返回用户选择。
    fn on_conflict(&self, source: String, destination: String) -> ConflictChoice;
    fn on_finished(&self, outcome: OpOutcome);
}

/// 取消/暂停用的共享状态。
#[derive(Debug, Default)]
struct Control {
    cancelled: AtomicBool,
    paused: Mutex<bool>,
    condvar: Condvar,
}

impl Control {
    fn is_cancelled(&self) -> bool {
        self.cancelled.load(Ordering::Relaxed)
    }

    fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        // 唤醒可能卡在暂停里的线程，让它看到取消标志。
        let mut paused = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        *paused = false;
        self.condvar.notify_all();
    }

    fn set_paused(&self, value: bool) {
        let mut paused = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        *paused = value;
        if !value {
            self.condvar.notify_all();
        }
    }

    /// 在暂停时阻塞，取消时返回 false。
    fn wait_if_paused(&self) -> bool {
        let mut paused = self.paused.lock().unwrap_or_else(|e| e.into_inner());
        while *paused {
            if self.is_cancelled() {
                return false;
            }
            let (guard, _) = self
                .condvar
                .wait_timeout(paused, Duration::from_millis(100))
                .unwrap_or_else(|e| e.into_inner());
            paused = guard;
        }
        !self.is_cancelled()
    }
}

/// 一个任务的运行句柄。
pub struct TaskHandle {
    control: Arc<Control>,
}

impl TaskHandle {
    pub fn cancel(&self) {
        self.control.cancel();
    }

    pub fn pause(&self) {
        self.control.set_paused(true);
    }

    pub fn resume(&self) {
        self.control.set_paused(false);
    }

    pub fn is_cancelled(&self) -> bool {
        self.control.is_cancelled()
    }
}

/// 进度回调的最小间隔（≤20 次/秒）。
const PROGRESS_INTERVAL: Duration = Duration::from_millis(50);

/// 执行单个任务（阻塞）。`handle` 由调用方持有以便从别的线程取消/暂停。
pub fn run_task(task: &OpTask, observer: &dyn OpObserver, handle: &TaskHandle) -> OpOutcome {
    let control = Arc::clone(&handle.control);
    let total = estimate_total_bytes(task);
    observer.on_started(task.title(), total);

    let mut state = RunState {
        control,
        observer,
        done_bytes: 0,
        total_bytes: total,
        copied: 0,
        skipped: 0,
        sticky: None,
        last_report: Instant::now() - PROGRESS_INTERVAL,
        started: Instant::now(),
        current: String::new(),
    };

    let outcome = match task {
        OpTask::Copy {
            sources,
            destination,
        } => run_transfer(sources, destination, false, &mut state),
        OpTask::Move {
            sources,
            destination,
        } => run_transfer(sources, destination, true, &mut state),
        OpTask::Rename { from, to_name } => run_rename(from, to_name, &mut state),
        OpTask::NewFolder { parent, name } => run_new_folder(parent, name, &mut state),
        OpTask::Delete { targets } => run_delete(targets, &mut state),
    };

    observer.on_finished(outcome.clone());
    outcome
}

struct RunState<'a> {
    control: Arc<Control>,
    observer: &'a dyn OpObserver,
    done_bytes: u64,
    total_bytes: u64,
    copied: u64,
    skipped: u64,
    /// 用户选择「对所有冲突执行同样操作」后记住的选择。
    sticky: Option<ConflictChoice>,
    last_report: Instant,
    started: Instant,
    current: String,
}

impl RunState<'_> {
    fn cancelled(&self) -> bool {
        self.control.is_cancelled()
    }

    /// 检查取消与暂停；返回 false 表示应当中止。
    fn tick(&self) -> bool {
        self.control.wait_if_paused()
    }

    fn report(&mut self, force: bool) {
        if !force && self.last_report.elapsed() < PROGRESS_INTERVAL {
            return;
        }
        self.last_report = Instant::now();
        let elapsed = self.started.elapsed().as_secs_f64().max(0.001);
        let progress = OpProgress {
            done_bytes: self.done_bytes,
            total_bytes: self.total_bytes,
            current: self.current.clone(),
            bytes_per_second: (self.done_bytes as f64 / elapsed) as u64,
        };
        self.observer.on_progress(progress);
    }

    /// 询问冲突处理方式；记住粘性选择。
    ///
    /// 「对所有冲突执行同样操作」的三种选择会先被简化成基础选择再返回，
    /// 调用方只需处理 Replace / Skip / KeepBoth / Cancel 四种。
    fn resolve_conflict(&mut self, source: &Path, destination: &Path) -> ConflictChoice {
        if let Some(sticky) = self.sticky {
            return sticky;
        }
        let answer = self.observer.on_conflict(
            source.to_string_lossy().into_owned(),
            destination.to_string_lossy().into_owned(),
        );
        match answer.sticky_value() {
            Some(base) => {
                self.sticky = Some(base);
                base
            }
            None => answer,
        }
    }
}

// MARK: - 各任务的实现

fn run_transfer(
    sources: &[PathBuf],
    destination: &Path,
    move_it: bool,
    state: &mut RunState<'_>,
) -> OpOutcome {
    // 目标已存在且是目录 → 复制到它里面；否则目标当作新的完整路径。
    let dest_is_dir = destination.is_dir();
    if !dest_is_dir && sources.len() > 1 {
        return OpOutcome::Failed("多个项目必须复制到已存在的文件夹".to_string());
    }

    for source in sources {
        if !state.tick() {
            return OpOutcome::Cancelled;
        }
        let target = if dest_is_dir {
            match source.file_name() {
                Some(name) => destination.join(name),
                None => return OpOutcome::Failed("源路径没有文件名".to_string()),
            }
        } else {
            destination.to_path_buf()
        };

        let mut final_target = target.clone();
        if path_exists(&target) {
            // 源与目标是同一个文件：跳过（Finder 也不做任何事）。
            if same_file(source, &target) {
                state.skipped += 1;
                continue;
            }
            match state.resolve_conflict(source, &target) {
                ConflictChoice::Skip => {
                    state.skipped += 1;
                    continue;
                }
                ConflictChoice::Cancel => return OpOutcome::Cancelled,
                ConflictChoice::KeepBoth => {
                    final_target = unique_path(&target);
                }
                ConflictChoice::Replace => {
                    if let Err(message) = remove_existing(&target) {
                        return OpOutcome::Failed(message);
                    }
                }
                // 粘性选择已在 resolve_conflict 里简化成基础值，这里防御性兜底。
                ConflictChoice::ReplaceAll
                | ConflictChoice::SkipAll
                | ConflictChoice::KeepBothAll => {
                    final_target = unique_path(&target);
                }
            }
        }

        let result = if move_it {
            move_path(source, &final_target, state)
        } else {
            copy_path(source, &final_target, state)
        };
        match result {
            Ok(()) => state.copied += 1,
            Err(TransferError::Cancelled) => return OpOutcome::Cancelled,
            Err(TransferError::Failed(message)) => return OpOutcome::Failed(message),
        }
    }

    state.report(true);
    OpOutcome::Done {
        copied: state.copied,
        skipped: state.skipped,
    }
}

fn run_rename(from: &Path, to_name: &str, state: &mut RunState<'_>) -> OpOutcome {
    let trimmed = to_name.trim();
    if trimmed.is_empty() {
        return OpOutcome::Failed("名称不能为空".to_string());
    }
    if trimmed.contains('/') || trimmed.contains(':') {
        return OpOutcome::Failed("名称不能包含 / 或 :".to_string());
    }
    if trimmed == "." || trimmed == ".." {
        return OpOutcome::Failed("名称无效".to_string());
    }
    let parent = match from.parent() {
        Some(parent) => parent,
        None => return OpOutcome::Failed("无法确定所在文件夹".to_string()),
    };
    let to = parent.join(trimmed);
    if to == from {
        return OpOutcome::Done {
            copied: 0,
            skipped: 0,
        };
    }

    // 只改大小写：先改成临时名再改回来，大小写不敏感的 APFS 才能生效。
    let only_case_changed = trimmed.to_lowercase() == display_name(from).to_lowercase();
    if only_case_changed {
        let temp = parent.join(format!(".ferry-rename-{}", std::process::id()));
        if let Err(e) = fs::rename(from, &temp) {
            return OpOutcome::Failed(format!("重命名失败：{e}"));
        }
        if let Err(e) = fs::rename(&temp, &to) {
            // 尽力回滚。
            let _ = fs::rename(&temp, from);
            return OpOutcome::Failed(format!("重命名失败：{e}"));
        }
        state.copied += 1;
        return OpOutcome::Done {
            copied: 1,
            skipped: 0,
        };
    }

    if path_exists(&to) {
        return OpOutcome::Failed("同名项目已存在".to_string());
    }
    if !state.tick() {
        return OpOutcome::Cancelled;
    }
    match fs::rename(from, &to) {
        Ok(()) => {
            state.copied += 1;
            OpOutcome::Done {
                copied: 1,
                skipped: 0,
            }
        }
        Err(e) => OpOutcome::Failed(format!("重命名失败：{e}")),
    }
}

fn run_new_folder(parent: &Path, name: &str, state: &mut RunState<'_>) -> OpOutcome {
    let trimmed = name.trim();
    if trimmed.is_empty() || trimmed.contains('/') || trimmed.contains(':') {
        return OpOutcome::Failed("名称无效".to_string());
    }
    let target = parent.join(trimmed);
    if path_exists(&target) {
        return OpOutcome::Failed("同名项目已存在".to_string());
    }
    if !state.tick() {
        return OpOutcome::Cancelled;
    }
    match fs::create_dir(&target) {
        Ok(()) => OpOutcome::Done {
            copied: 1,
            skipped: 0,
        },
        Err(e) => OpOutcome::Failed(format!("新建失败：{e}")),
    }
}

fn run_delete(targets: &[PathBuf], state: &mut RunState<'_>) -> OpOutcome {
    for target in targets {
        if !state.tick() {
            return OpOutcome::Cancelled;
        }
        let result = if target.is_dir() && !target.is_symlink() {
            fs::remove_dir_all(target)
        } else {
            fs::remove_file(target)
        };
        match result {
            Ok(()) => state.copied += 1,
            Err(e) => return OpOutcome::Failed(format!("删除失败：{e}")),
        }
    }
    OpOutcome::Done {
        copied: state.copied,
        skipped: 0,
    }
}

// MARK: - 复制/移动底层

enum TransferError {
    Cancelled,
    Failed(String),
}

fn copy_path(source: &Path, target: &Path, state: &mut RunState<'_>) -> Result<(), TransferError> {
    let meta = fs::symlink_metadata(source)
        .map_err(|e| TransferError::Failed(format!("读取源失败：{e}")))?;

    if meta.is_dir() && !meta.file_type().is_symlink() {
        // 目录：先建目录并复制元数据，再递归子项。
        copy_metadata_only(source, target)
            .map_err(|e| TransferError::Failed(format!("创建目录失败：{e}")))?;
        let children = fs::read_dir(source)
            .map_err(|e| TransferError::Failed(format!("读取目录失败：{e}")))?;
        for child in children {
            if !state.tick() {
                // 取消：清掉本次创建的目录。
                let _ = fs::remove_dir_all(target);
                return Err(TransferError::Cancelled);
            }
            let child = child.map_err(|e| TransferError::Failed(format!("读取目录失败：{e}")))?;
            let child_target = target.join(child.file_name());
            copy_path(&child.path(), &child_target, state)?;
        }
        return Ok(());
    }

    if meta.file_type().is_symlink() {
        // 符号链接：复制链接本身，不跟随。
        let link_target = fs::read_link(source)
            .map_err(|e| TransferError::Failed(format!("读取链接失败：{e}")))?;
        std::os::unix::fs::symlink(&link_target, target)
            .map_err(|e| TransferError::Failed(format!("创建链接失败：{e}")))?;
        state.done_bytes += meta.len();
        state.current = target.to_string_lossy().into_owned();
        state.report(false);
        return Ok(());
    }

    state.current = target.to_string_lossy().into_owned();
    state.report(false);

    // 普通文件：优先 clonefile（同 APFS 卷瞬间完成），失败退回 copyfile。
    match clone_file(source, target) {
        Ok(()) => {
            state.done_bytes += meta.len();
            state.report(false);
            Ok(())
        }
        Err(_) => {
            if state.cancelled() {
                let _ = fs::remove_file(target);
                return Err(TransferError::Cancelled);
            }
            copy_file_with_metadata(source, target, state)
        }
    }
}

// copyfile / clonefile 来自 libc（macOS 系统库），Rust 的 libc crate 没有导出，
// 这里直接声明。
#[cfg(target_os = "macos")]
extern "C" {
    /// `int copyfile(const char *from, const char *to, copyfile_state_t state, copyfile_flags_t flags)`
    fn copyfile(
        from: *const libc::c_char,
        to: *const libc::c_char,
        state: *mut libc::c_void,
        flags: u32,
    ) -> libc::c_int;

    /// `int clonefile(const char *src, const char *dst, uint32_t flags)`
    fn clonefile(
        src: *const libc::c_char,
        dst: *const libc::c_char,
        flags: u32,
    ) -> libc::c_int;
}

/// 是否允许用 clonefile。
///
/// APFS 同卷复制用 clonefile 是瞬时的（写时复制），这也是 Finder 的行为。
/// 但这样就无法在界面上观察复制进度与取消，所以留一个环境变量
/// `FERRY_NO_CLONE=1` 强制走 copyfile 逐字节复制，仅用于手工验收与调试。
fn clone_allowed() -> bool {
    std::env::var_os("FERRY_NO_CLONE").is_none()
}

/// 同卷复制用 clonefile，失败返回错误让调用方退回 copyfile。
fn clone_file(source: &Path, target: &Path) -> io::Result<()> {
    if !clone_allowed() {
        return Err(io::Error::new(io::ErrorKind::Unsupported, "已禁用 clonefile"));
    }
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let from = CString::new(source.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "路径含 NUL"))?;
        let to = CString::new(target.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "路径含 NUL"))?;
        // SAFETY: 两个路径都是以 NUL 结尾的有效 C 字符串。
        let rc = unsafe { clonefile(from.as_ptr(), to.as_ptr(), 0) };
        if rc == 0 {
            return Ok(());
        }
        Err(io::Error::last_os_error())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (source, target);
        Err(io::Error::new(io::ErrorKind::Unsupported, "非 macOS"))
    }
}

/// 用 copyfile(COPYFILE_ALL) 复制单个文件，保留 xattr / ACL / 权限。
fn copy_file_with_metadata(
    source: &Path,
    target: &Path,
    state: &mut RunState<'_>,
) -> Result<(), TransferError> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        const COPYFILE_ALL: u32 = 0b1111; // ACL | STAT | XATTR | DATA

        let from = CString::new(source.as_os_str().as_bytes())
            .map_err(|_| TransferError::Failed("路径含 NUL".to_string()))?;
        let to = CString::new(target.as_os_str().as_bytes())
            .map_err(|_| TransferError::Failed("路径含 NUL".to_string()))?;

        // SAFETY: 路径有效；state 传 NULL 是当前实现的唯一支持值。
        let rc = unsafe { copyfile(from.as_ptr(), to.as_ptr(), std::ptr::null_mut(), COPYFILE_ALL) };
        if rc != 0 {
            let err = io::Error::last_os_error();
            return Err(TransferError::Failed(format!("复制失败：{err}")));
        }
        let len = fs::metadata(target).map(|m| m.len()).unwrap_or(0);
        state.done_bytes += len;
        state.report(false);
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let bytes = fs::copy(source, target)
            .map_err(|e| TransferError::Failed(format!("复制失败：{e}")))?;
        state.done_bytes += bytes;
        state.report(false);
        Ok(())
    }
}

/// 只复制目录本身的元数据（不递归）。
fn copy_metadata_only(source: &Path, target: &Path) -> io::Result<()> {
    fs::create_dir(target)?;
    // 尽力保留权限；失败不影响主流程。
    if let Ok(meta) = fs::metadata(source) {
        let _ = fs::set_permissions(target, meta.permissions());
    }
    Ok(())
}

fn move_path(source: &Path, target: &Path, state: &mut RunState<'_>) -> Result<(), TransferError> {
    // 同卷 rename 是原子的；跨卷会返回 EXDEV。
    match fs::rename(source, target) {
        Ok(()) => {
            state.done_bytes += estimate_size(source);
            state.report(false);
            Ok(())
        }
        Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
            // 跨卷：先完整复制，成功后再删源。
            copy_path(source, target, state)?;
            let removed = if source.is_dir() && !source.is_symlink() {
                fs::remove_dir_all(source)
            } else {
                fs::remove_file(source)
            };
            removed.map_err(|e| TransferError::Failed(format!("复制成功但删除源失败：{e}")))
        }
        Err(e) => Err(TransferError::Failed(format!("移动失败：{e}"))),
    }
}

// MARK: - 工具

fn path_exists(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok()
}

/// 两个路径是否指向同一个文件（inode 相同）。
fn same_file(a: &Path, b: &Path) -> bool {
    use std::os::unix::fs::MetadataExt;
    match (fs::symlink_metadata(a), fs::symlink_metadata(b)) {
        (Ok(ma), Ok(mb)) => ma.dev() == mb.dev() && ma.ino() == mb.ino(),
        _ => false,
    }
}

fn remove_existing(path: &Path) -> Result<(), String> {
    let meta = fs::symlink_metadata(path).map_err(|e| format!("读取目标失败：{e}"))?;
    let result = if meta.is_dir() && !meta.file_type().is_symlink() {
        fs::remove_dir_all(path)
    } else {
        fs::remove_file(path)
    };
    result.map_err(|e| format!("删除已存在的目标失败：{e}"))
}

/// 「保留两者」用的新路径：`name.txt` → `name 2.txt` → `name 3.txt`。
pub fn unique_path(path: &Path) -> PathBuf {
    if !path_exists(path) {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = display_name(path);
    let (stem, ext) = split_name(&name);
    for index in 2..10_000u32 {
        let candidate = if ext.is_empty() {
            format!("{stem} {index}")
        } else {
            format!("{stem} {index}.{ext}")
        };
        let full = parent.join(candidate);
        if !path_exists(&full) {
            return full;
        }
    }
    // 理论上到不了这里；兜底加进程号避免死循环。
    parent.join(format!("{stem} {}{}", std::process::id(), if ext.is_empty() { String::new() } else { format!(".{ext}") }))
}

/// 拆成「主干」和「扩展名」。以 `.` 开头的隐藏文件不当作有扩展名。
fn split_name(name: &str) -> (String, String) {
    if name.starts_with('.') && !name[1..].contains('.') {
        return (name.to_string(), String::new());
    }
    match name.rfind('.') {
        Some(index) if index > 0 => (name[..index].to_string(), name[index + 1..].to_string()),
        _ => (name.to_string(), String::new()),
    }
}

/// 预估任务总字节数（目录递归求和；读不到就当 0）。
pub fn estimate_total_bytes(task: &OpTask) -> u64 {
    match task {
        OpTask::Copy { sources, .. } | OpTask::Move { sources, .. } => {
            sources.iter().map(|p| estimate_size(p)).sum()
        }
        OpTask::Delete { targets } => targets.iter().map(|p| estimate_size(p)).sum(),
        OpTask::Rename { .. } | OpTask::NewFolder { .. } => 0,
    }
}

fn estimate_size(path: &Path) -> u64 {
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => return 0,
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        let mut total = 0u64;
        if let Ok(entries) = fs::read_dir(path) {
            for entry in entries.flatten() {
                total = total.saturating_add(estimate_size(&entry.path()));
            }
        }
        total
    } else {
        meta.len()
    }
}

/// 把路径规范化成绝对路径（不解析符号链接，`..` 也保留语义）。
pub fn normalize_path(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"));
    cwd.join(path)
        .components()
        .filter(|c| !matches!(c, Component::CurDir))
        .collect()
}

/// 路径所在卷的设备号（同一卷上的文件 `st_dev` 相同）。
///
/// 拖拽的默认操作要用它判断「同卷移动、跨卷复制」；`stat` 是磁盘访问，
/// 界面线程不能做，所以由 Rust 提供、Swift 在后台队列调用并缓存。
#[cfg(unix)]
pub fn volume_id(path: &Path) -> Option<u64> {
    use std::os::unix::fs::MetadataExt;
    fs::metadata(path).ok().map(|meta| meta.dev())
}

/// 非 Unix 平台没有 st_dev 概念。
#[cfg(not(unix))]
pub fn volume_id(_path: &Path) -> Option<u64> {
    None
}

/// 由调用方驱动队列的最小实现：一次跑一个任务，阻塞直到完成。
///
/// 真正的队列（多任务排队、暂停/取消整个队列）在 FFI 层用线程池封装。
pub struct TaskRunner {
    control: Arc<Control>,
}

impl Default for TaskRunner {
    fn default() -> Self {
        Self::new()
    }
}

impl TaskRunner {
    pub fn new() -> Self {
        TaskRunner {
            control: Arc::new(Control::default()),
        }
    }

    pub fn handle(&self) -> TaskHandle {
        TaskHandle {
            control: Arc::clone(&self.control),
        }
    }

    pub fn run(&self, task: &OpTask, observer: &dyn OpObserver) -> OpOutcome {
        let handle = self.handle();
        run_task(task, observer, &handle)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// 记录所有回调，并预设冲突选择。
    struct Recorder {
        conflicts: Mutex<Vec<(String, String)>>,
        choice: ConflictChoice,
        progresses: Mutex<Vec<OpProgress>>,
        started: Mutex<Vec<(String, u64)>>,
        finished: Mutex<Option<OpOutcome>>,
    }

    impl Recorder {
        fn new(choice: ConflictChoice) -> Self {
            Recorder {
                conflicts: Mutex::new(Vec::new()),
                choice,
                progresses: Mutex::new(Vec::new()),
                started: Mutex::new(Vec::new()),
                finished: Mutex::new(None),
            }
        }
    }

    impl OpObserver for Recorder {
        fn on_started(&self, title: String, total_bytes: u64) {
            self.started.lock().unwrap().push((title, total_bytes));
        }
        fn on_progress(&self, progress: OpProgress) {
            self.progresses.lock().unwrap().push(progress);
        }
        fn on_conflict(&self, source: String, destination: String) -> ConflictChoice {
            self.conflicts.lock().unwrap().push((source, destination));
            self.choice
        }
        fn on_finished(&self, outcome: OpOutcome) {
            *self.finished.lock().unwrap() = Some(outcome);
        }
    }

    fn tmp() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn copy_file() {
        let dir = tmp();
        let src = dir.path().join("a.txt");
        fs::write(&src, b"hello").unwrap();
        let dst_dir = dir.path().join("out");
        fs::create_dir(&dst_dir).unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        let runner = TaskRunner::new();
        let outcome = runner.run(
            &OpTask::Copy {
                sources: vec![src.clone()],
                destination: dst_dir.clone(),
            },
            &rec,
        );
        assert_eq!(
            outcome,
            OpOutcome::Done {
                copied: 1,
                skipped: 0
            }
        );
        assert_eq!(fs::read_to_string(dst_dir.join("a.txt")).unwrap(), "hello");
        assert!(src.exists(), "复制不应删除源");
    }

    #[test]
    fn copy_directory_recursively() {
        let dir = tmp();
        let src = dir.path().join("tree");
        fs::create_dir_all(src.join("a/b")).unwrap();
        fs::write(src.join("a/one.txt"), b"1").unwrap();
        fs::write(src.join("a/b/two.txt"), b"22").unwrap();
        let dst = dir.path().join("copy");

        let rec = Recorder::new(ConflictChoice::Replace);
        TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src],
                destination: dst.clone(),
            },
            &rec,
        );
        assert_eq!(fs::read_to_string(dst.join("a/one.txt")).unwrap(), "1");
        assert_eq!(fs::read_to_string(dst.join("a/b/two.txt")).unwrap(), "22");
    }

    #[test]
    fn copy_preserves_permissions() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let src = dir.path().join("run.sh");
        fs::write(&src, b"#!/bin/sh\n").unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o755)).unwrap();
        let dst = dir.path().join("copy.sh");

        let rec = Recorder::new(ConflictChoice::Replace);
        TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src],
                destination: dst.clone(),
            },
            &rec,
        );
        let mode = fs::metadata(&dst).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o755);
    }

    #[test]
    fn conflict_replace() {
        let dir = tmp();
        let src = dir.path().join("f.txt");
        fs::write(&src, b"new").unwrap();
        let dst = dir.path().join("out");
        fs::create_dir(&dst).unwrap();
        fs::write(dst.join("f.txt"), b"old").unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src],
                destination: dst.clone(),
            },
            &rec,
        );
        assert_eq!(fs::read_to_string(dst.join("f.txt")).unwrap(), "new");
        assert_eq!(rec.conflicts.lock().unwrap().len(), 1);
    }

    #[test]
    fn conflict_skip() {
        let dir = tmp();
        let src = dir.path().join("f.txt");
        fs::write(&src, b"new").unwrap();
        let dst = dir.path().join("out");
        fs::create_dir(&dst).unwrap();
        fs::write(dst.join("f.txt"), b"old").unwrap();

        let rec = Recorder::new(ConflictChoice::Skip);
        let outcome = TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src],
                destination: dst.clone(),
            },
            &rec,
        );
        assert_eq!(fs::read_to_string(dst.join("f.txt")).unwrap(), "old");
        assert_eq!(
            outcome,
            OpOutcome::Done {
                copied: 0,
                skipped: 1
            }
        );
    }

    #[test]
    fn conflict_keep_both() {
        let dir = tmp();
        let src = dir.path().join("f.txt");
        fs::write(&src, b"new").unwrap();
        let dst = dir.path().join("out");
        fs::create_dir(&dst).unwrap();
        fs::write(dst.join("f.txt"), b"old").unwrap();

        let rec = Recorder::new(ConflictChoice::KeepBoth);
        TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src],
                destination: dst.clone(),
            },
            &rec,
        );
        assert_eq!(fs::read_to_string(dst.join("f.txt")).unwrap(), "old");
        assert_eq!(fs::read_to_string(dst.join("f 2.txt")).unwrap(), "new");
    }

    #[test]
    fn conflict_replace_all_asks_once() {
        let dir = tmp();
        let dst = dir.path().join("out");
        fs::create_dir(&dst).unwrap();
        let mut sources = Vec::new();
        for name in ["a.txt", "b.txt"] {
            let src = dir.path().join(name);
            fs::write(&src, b"new").unwrap();
            fs::write(dst.join(name), b"old").unwrap();
            sources.push(src);
        }

        let rec = Recorder::new(ConflictChoice::ReplaceAll);
        TaskRunner::new().run(
            &OpTask::Copy {
                sources,
                destination: dst.clone(),
            },
            &rec,
        );
        assert_eq!(rec.conflicts.lock().unwrap().len(), 1, "只应询问一次");
        assert_eq!(fs::read_to_string(dst.join("a.txt")).unwrap(), "new");
        assert_eq!(fs::read_to_string(dst.join("b.txt")).unwrap(), "new");
    }

    #[test]
    fn move_within_volume() {
        let dir = tmp();
        let src = dir.path().join("m.txt");
        fs::write(&src, b"x").unwrap();
        let dst_dir = dir.path().join("out");
        fs::create_dir(&dst_dir).unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        TaskRunner::new().run(
            &OpTask::Move {
                sources: vec![src.clone()],
                destination: dst_dir.clone(),
            },
            &rec,
        );
        assert!(!src.exists(), "移动后源应消失");
        assert!(dst_dir.join("m.txt").exists());
    }

    #[test]
    fn rename_file() {
        let dir = tmp();
        let src = dir.path().join("old.txt");
        fs::write(&src, b"x").unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        TaskRunner::new().run(
            &OpTask::Rename {
                from: src.clone(),
                to_name: "new.txt".to_string(),
            },
            &rec,
        );
        assert!(!src.exists());
        assert!(dir.path().join("new.txt").exists());
    }

    #[test]
    fn rename_case_only() {
        let dir = tmp();
        let src = dir.path().join("case.txt");
        fs::write(&src, b"x").unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Rename {
                from: src.clone(),
                to_name: "CASE.txt".to_string(),
            },
            &rec,
        );
        assert_eq!(
            outcome,
            OpOutcome::Done {
                copied: 1,
                skipped: 0
            }
        );
        // APFS 默认大小写不敏感，`case.txt` 与 `CASE.txt` 指向同一个文件，
        // 所以只能通过目录里的实际名字来断言。
        let names: Vec<String> = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .map(|e| e.file_name().to_string_lossy().into_owned())
            .collect();
        assert!(names.contains(&"CASE.txt".to_string()), "实际：{names:?}");
        assert!(!names.contains(&"case.txt".to_string()), "实际：{names:?}");
    }

    #[test]
    fn rename_rejects_bad_names() {
        let dir = tmp();
        let src = dir.path().join("x.txt");
        fs::write(&src, b"x").unwrap();
        let rec = Recorder::new(ConflictChoice::Replace);
        let runner = TaskRunner::new();
        for bad in ["", "  ", "a/b", "a:b", ".", ".."] {
            let outcome = runner.run(
                &OpTask::Rename {
                    from: src.clone(),
                    to_name: bad.to_string(),
                },
                &rec,
            );
            assert!(
                matches!(outcome, OpOutcome::Failed(_)),
                "{bad:?} 应被拒绝，实际 {outcome:?}"
            );
        }
        assert!(src.exists());
    }

    #[test]
    fn rename_refuses_existing_target() {
        let dir = tmp();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Rename {
                from: a.clone(),
                to_name: "b.txt".to_string(),
            },
            &rec,
        );
        assert!(matches!(outcome, OpOutcome::Failed(_)));
        assert_eq!(fs::read_to_string(&a).unwrap(), "a");
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");
    }

    #[test]
    fn new_folder() {
        let dir = tmp();
        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::NewFolder {
                parent: dir.path().to_path_buf(),
                name: "新建文件夹".to_string(),
            },
            &rec,
        );
        assert_eq!(
            outcome,
            OpOutcome::Done {
                copied: 1,
                skipped: 0
            }
        );
        assert!(dir.path().join("新建文件夹").is_dir());
    }

    #[test]
    fn new_folder_conflict() {
        let dir = tmp();
        fs::create_dir(dir.path().join("dup")).unwrap();
        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::NewFolder {
                parent: dir.path().to_path_buf(),
                name: "dup".to_string(),
            },
            &rec,
        );
        assert!(matches!(outcome, OpOutcome::Failed(_)));
    }

    #[test]
    fn delete_file_and_directory() {
        let dir = tmp();
        let file = dir.path().join("d.txt");
        fs::write(&file, b"x").unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir_all(sub.join("deep")).unwrap();
        fs::write(sub.join("deep/f"), b"x").unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Delete {
                targets: vec![file.clone(), sub.clone()],
            },
            &rec,
        );
        assert_eq!(
            outcome,
            OpOutcome::Done {
                copied: 2,
                skipped: 0
            }
        );
        assert!(!file.exists());
        assert!(!sub.exists());
    }

    #[test]
    fn cancel_removes_partial_target() {
        let dir = tmp();
        let src = dir.path().join("big");
        fs::create_dir(&src).unwrap();
        for i in 0..200 {
            fs::write(src.join(format!("f{i:03}")), vec![0u8; 4096]).unwrap();
        }
        let dst = dir.path().join("out");

        struct Canceller {
            handle: Mutex<Option<TaskHandle>>,
            calls: Mutex<u32>,
        }
        impl OpObserver for Canceller {
            fn on_started(&self, _title: String, _total: u64) {}
            fn on_progress(&self, _progress: OpProgress) {
                let mut calls = self.calls.lock().unwrap();
                *calls += 1;
                // 复制开始后立刻取消。
                if *calls >= 1 {
                    if let Some(handle) = self.handle.lock().unwrap().as_ref() {
                        handle.cancel();
                    }
                }
            }
            fn on_conflict(&self, _source: String, _destination: String) -> ConflictChoice {
                ConflictChoice::Replace
            }
            fn on_finished(&self, _outcome: OpOutcome) {}
        }

        let runner = TaskRunner::new();
        let observer = Canceller {
            handle: Mutex::new(Some(runner.handle())),
            calls: Mutex::new(0),
        };
        let outcome = runner.run(
            &OpTask::Copy {
                sources: vec![src],
                destination: dst.clone(),
            },
            &observer,
        );
        assert_eq!(outcome, OpOutcome::Cancelled);
        assert!(!dst.exists(), "取消后不应留下半截目标");
    }

    #[test]
    fn unique_path_appends_number() {
        let dir = tmp();
        let base = dir.path().join("photo.jpg");
        fs::write(&base, b"x").unwrap();
        let second = unique_path(&base);
        assert_eq!(second.file_name().unwrap(), "photo 2.jpg");
        fs::write(&second, b"x").unwrap();
        let third = unique_path(&base);
        assert_eq!(third.file_name().unwrap(), "photo 3.jpg");
    }

    #[test]
    fn unique_path_keeps_hidden_names() {
        let dir = tmp();
        let base = dir.path().join(".env");
        fs::write(&base, b"x").unwrap();
        let second = unique_path(&base);
        assert_eq!(second.file_name().unwrap(), ".env 2");
    }

    #[test]
    fn progress_reports_bytes() {
        let dir = tmp();
        let src = dir.path().join("p.txt");
        fs::write(&src, vec![0u8; 1024]).unwrap();
        let dst_dir = dir.path().join("out");
        fs::create_dir(&dst_dir).unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src],
                destination: dst_dir,
            },
            &rec,
        );
        let started = rec.started.lock().unwrap();
        assert_eq!(started.len(), 1);
        assert_eq!(started[0].1, 1024, "预估总字节数应为 1024");
    }

    #[test]
    fn copy_multiple_sources() {
        let dir = tmp();
        let dst = dir.path().join("out");
        fs::create_dir(&dst).unwrap();
        let mut sources = Vec::new();
        for name in ["one.txt", "two.txt"] {
            let src = dir.path().join(name);
            fs::write(&src, name.as_bytes()).unwrap();
            sources.push(src);
        }
        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Copy {
                sources,
                destination: dst.clone(),
            },
            &rec,
        );
        assert_eq!(
            outcome,
            OpOutcome::Done {
                copied: 2,
                skipped: 0
            }
        );
        assert!(dst.join("one.txt").exists());
        assert!(dst.join("two.txt").exists());
    }

    #[test]
    fn multiple_sources_require_directory_target() {
        let dir = tmp();
        let src = dir.path().join("a.txt");
        fs::write(&src, b"x").unwrap();
        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src.clone(), src],
                destination: dir.path().join("不存在.txt"),
            },
            &rec,
        );
        assert!(matches!(outcome, OpOutcome::Failed(_)));
    }

    #[test]
    fn pause_then_resume_finishes() {
        let dir = tmp();
        let src = dir.path().join("s.txt");
        fs::write(&src, b"x").unwrap();
        let dst_dir = dir.path().join("out");
        fs::create_dir(&dst_dir).unwrap();

        let runner = TaskRunner::new();
        let handle = runner.handle();
        handle.pause();
        let paused = handle.is_cancelled();
        assert!(!paused);
        handle.resume();

        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = runner.run(
            &OpTask::Copy {
                sources: vec![src],
                destination: dst_dir.clone(),
            },
            &rec,
        );
        assert!(matches!(outcome, OpOutcome::Done { .. }));
        assert!(dst_dir.join("s.txt").exists());
    }

    #[test]
    fn volume_id_is_same_for_directory_and_child() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("a.txt");
        fs::write(&file, "x").unwrap();
        let dir_id = volume_id(dir.path()).expect("目录应有卷号");
        let file_id = volume_id(&file).expect("文件应有卷号");
        assert_eq!(dir_id, file_id);
    }

    #[test]
    fn volume_id_of_missing_path_is_none() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(volume_id(&dir.path().join("nope")), None);
    }
}
