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
    Copy {
        sources: Vec<PathBuf>,
        destination: PathBuf,
    },
    /// 移动文件或目录到目标目录。
    Move {
        sources: Vec<PathBuf>,
        destination: PathBuf,
    },
    /// 重命名（同目录内改名）。
    Rename { from: PathBuf, to_name: String },
    BatchRename {
        directory: PathBuf,
        pairs: Vec<(String, String)>,
    },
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
            OpTask::BatchRename { pairs, .. } => format!("批量重命名 {} 个项目", pairs.len()),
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
    Done {
        copied: u64,
        skipped: u64,
    },
    /// 任务主体完成，但有非致命问题需要告诉用户（例如跨卷移动后删源失败）。
    PartiallyDone {
        copied: u64,
        skipped: u64,
        warnings: Vec<String>,
    },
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

/// 实际使用的进度回调间隔。
///
/// 默认 [`PROGRESS_INTERVAL`]；测试可以用环境变量
/// `FERRY_PROGRESS_INTERVAL_MS=0` 关掉限频，从而稳定地观察中间进度。
fn progress_interval() -> Duration {
    #[cfg(test)]
    if TEST_COPY_PROGRESS.get() {
        return Duration::ZERO;
    }
    match std::env::var("FERRY_PROGRESS_INTERVAL_MS")
        .ok()
        .and_then(|v| v.parse::<u64>().ok())
    {
        Some(ms) => Duration::from_millis(ms),
        None => PROGRESS_INTERVAL,
    }
}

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
        last_report: Instant::now() - progress_interval(),
        started: Instant::now(),
        current: String::new(),
        current_bytes: 0,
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
        OpTask::BatchRename { directory, pairs } => run_batch_rename(directory, pairs, &mut state),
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
    /// 当前文件已复制的字节数（大文件进度用，不算进 done_bytes）。
    current_bytes: u64,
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
        if !force && self.last_report.elapsed() < progress_interval() {
            return;
        }
        self.last_report = Instant::now();
        let elapsed = self.started.elapsed().as_secs_f64().max(0.001);
        // 大文件复制期间 `done_bytes` 还没加上这个文件，
        // 把已写字节一起算进去，进度条才会动。
        let done_bytes = self.done_bytes.saturating_add(self.current_bytes);
        let progress = OpProgress {
            done_bytes,
            total_bytes: self.total_bytes,
            current: self.current.clone(),
            bytes_per_second: (done_bytes as f64 / elapsed) as u64,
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
    let mut warnings = Vec::new();
    let result = transfer_items(sources, destination, move_it, state, &mut warnings);
    if warnings.is_empty() {
        return result;
    }
    match result {
        OpOutcome::Failed(message) => {
            OpOutcome::Failed(format!("{message}；{}", warnings.join("；")))
        }
        OpOutcome::Done { copied, skipped } => OpOutcome::PartiallyDone {
            copied,
            skipped,
            warnings,
        },
        other => other,
    }
}

fn transfer_items(
    sources: &[PathBuf],
    destination: &Path,
    move_it: bool,
    state: &mut RunState<'_>,
    warnings: &mut Vec<String>,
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

        // 目录复制/移动到它自己里面会无限递归，必须先拒绝。
        let source_is_dir = fs::symlink_metadata(source)
            .map(|meta| meta.is_dir())
            .unwrap_or(false);
        if source_is_dir && is_same_or_inside(&target, source) {
            return OpOutcome::Failed("不能把文件夹复制或移动到它自己里面".to_string());
        }

        let mut final_target = target.clone();
        let mut replacing = false;
        if path_exists(&target) {
            // 源与目标是同一个文件：跳过（Finder 也不做任何事）。
            if same_file(source, &target) {
                state.skipped += 1;
                continue;
            }
            // 目标在源里面（例如把 a 移动到 p 而 p/a 正是源）：
            // 替换会先删掉 p/a，等于删掉源本身。
            if source_is_dir && is_same_or_inside(&target, source) {
                return OpOutcome::Failed("不能把文件夹复制或移动到它自己里面".to_string());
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
                    // 目标是源的上级目录时，删掉目标就等于删掉源。
                    if is_ancestor_of_source(&target, source) {
                        return OpOutcome::Failed(
                            "目标文件夹里包含要复制的项目，不能替换".to_string(),
                        );
                    }
                    // 旧目标删不掉（被锁定 / 所在目录不可写）就直接失败，
                    // 不能先把源搬走再发现替换不了。
                    if let Some(reason) = replace_blocker(&target) {
                        return OpOutcome::Failed(format!(
                            "无法替换「{}」：{reason}",
                            display_name(&target)
                        ));
                    }
                    replacing = true;
                }
                // 粘性选择已在 resolve_conflict 里简化成基础值，这里防御性兜底。
                ConflictChoice::ReplaceAll
                | ConflictChoice::SkipAll
                | ConflictChoice::KeepBothAll => {
                    final_target = unique_path(&target);
                }
            }
        }

        // 先写到同目录下的临时名：中途取消或失败只需删掉这一个路径，
        // 不会碰到冲突前就已存在的旧目标。
        let staging = temp_sibling(&final_target);

        // 移动的两种落法：
        // - 同卷：fs::rename(source, staging) 把源改名走（源路径立刻清空）→ 源的数据只剩 staging 这一份
        // - 跨卷（EXDEV）：copy_path(source, staging)，源还在 → 落正式名成功后才删源
        let mut moved_away = false;
        let mut cross_volume_copied = false;
        let staged: Result<(), TransferError> = if move_it {
            // 先在 rename 之前算源的大小：rename 之后源已不在，estimate_size 得 0。
            let source_size = estimate_size(source);
            let rename_result = if force_cross_volume() {
                Err(io::Error::from_raw_os_error(libc::EXDEV))
            } else {
                fs::rename(source, &staging)
            };
            match rename_result {
                Ok(()) => {
                    moved_away = true;
                    state.done_bytes += source_size;
                    state.report(false);
                    Ok(())
                }
                Err(e) if e.raw_os_error() == Some(libc::EXDEV) => {
                    cross_volume_copied = true;
                    copy_path(source, &staging, state)
                }
                Err(e) => Err(TransferError::Failed(format!("移动失败：{e}"))),
            }
        } else {
            copy_path(source, &staging, state)
        };
        match staged {
            Ok(()) => {}
            Err(TransferError::Cancelled) => {
                remove_path(&staging);
                return OpOutcome::Cancelled;
            }
            Err(TransferError::Failed(message)) => {
                remove_path(&staging);
                return OpOutcome::Failed(message);
            }
        }

        // 全部写完再落正式名。
        let landed = if fail_landing() {
            Err("落名失败（测试注入）".to_string())
        } else if replacing {
            swap_in(&staging, &final_target)
        } else {
            fs::rename(&staging, &final_target).map_err(|e| format!("改名失败：{e}"))
        };
        if let Err(message) = landed {
            if moved_away {
                // 数据只在 staging 里（同卷移动已经把源改名走）：必须放回源路径，不能删。
                match fs::rename(&staging, source) {
                    Ok(()) => return OpOutcome::Failed(message),
                    Err(e) => {
                        return OpOutcome::Failed(format!(
                            "{message}；无法放回原处：{e}（文件现在在 {}）",
                            staging.display()
                        ))
                    }
                }
            }
            remove_path(&staging);
            return OpOutcome::Failed(message);
        }

        if cross_volume_copied {
            // 跨卷移动：目标已经就位，现在才删源；删不掉就保留目标并记警告。
            if let Err(e) = remove_source(source) {
                warnings.push(format!(
                    "已移动到目标，但原位置有 {} 个项目没能删除：{e}",
                    count_remaining(source)
                ));
            }
        }
        state.copied += 1;
    }

    state.report(true);
    OpOutcome::Done {
        copied: state.copied,
        skipped: state.skipped,
    }
}

fn run_batch_rename(
    directory: &Path,
    pairs: &[(String, String)],
    state: &mut RunState<'_>,
) -> OpOutcome {
    let valid = |name: &str| {
        !name.trim().is_empty() && !matches!(name, "." | "..") && !name.contains(['/', ':', '\0'])
    };
    let mut plan = Vec::with_capacity(pairs.len());
    for (old, new) in pairs {
        if !valid(old) || !valid(new) {
            return OpOutcome::Failed(format!("重命名「{old}」失败，名称无效"));
        }
        let temp = directory.join(format!(".ferry-batch-{}", temp_id()));
        plan.push((directory.join(old), temp, directory.join(new)));
    }

    // 先腾出所有原名。失败时逆序撤回两阶段的改动，互换名字的文件也能归位。
    let staging = plan.iter().map(|(old, temp, _)| (old, old, temp));
    let landing = plan.iter().map(|(old, temp, new)| (old, temp, new));
    let mut undo = Vec::new();
    for (old, from, to) in staging.chain(landing) {
        let failure = if !state.tick() {
            None
        } else if let Err(error) = rename_exclusive(from, to) {
            Some(format!("「{}」重命名失败（{error}）", display_name(old)))
        } else {
            undo.push((to, from));
            continue;
        };
        let mut errors = Vec::new();
        for (current, previous) in undo.into_iter().rev() {
            if let Err(error) = rename_exclusive(current, previous) {
                errors.push(format!(
                    "无法恢复「{}」，文件保留在 {}（{error}）",
                    display_name(previous),
                    current.display()
                ));
            }
        }
        if !errors.is_empty() {
            let reason = failure.unwrap_or_else(|| "批量重命名已取消".into());
            return OpOutcome::Failed(format!("{reason}；{}", errors.join("；")));
        }
        return match failure {
            Some(reason) => OpOutcome::Failed(format!("{reason}，本批文件已恢复原名")),
            None => OpOutcome::Cancelled,
        };
    }
    OpOutcome::Done {
        copied: pairs.len() as u64,
        skipped: 0,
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

    // 目标已存在时：同一个文件（大小写不敏感卷上改大小写）走两步改名，
    // 否则一律拒绝，绝不静默覆盖。
    let to_exists = path_exists(&to);
    if to_exists && !same_file(from, &to) {
        return OpOutcome::Failed("同名项目已存在".to_string());
    }
    if !state.tick() {
        return OpOutcome::Cancelled;
    }

    if to_exists {
        // 只改大小写：先改成带随机数的临时名，再改到目标名。
        let temp = temp_sibling(from);
        if let Err(e) = rename_exclusive(from, &temp) {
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

    match rename_exclusive(from, &to) {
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
        // 目录：先用默认权限建目录（保证子项写得进去），递归复制子项，
        // 最后再把权限 / 标签 / 修改时间等元数据写回去。
        fs::create_dir(target).map_err(|e| TransferError::Failed(format!("创建目录失败：{e}")))?;
        let children = fs::read_dir(source)
            .map_err(|e| TransferError::Failed(format!("读取目录失败：{e}")))?;
        for child in children {
            if !state.tick() {
                return Err(TransferError::Cancelled);
            }
            let child = child.map_err(|e| TransferError::Failed(format!("读取目录失败：{e}")))?;
            let child_target = target.join(child.file_name());
            copy_path(&child.path(), &child_target, state)?;
        }
        copy_dir_metadata(source, target)
            .map_err(|e| TransferError::Failed(format!("复制目录元数据失败：{e}")))?;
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
    fn clonefile(src: *const libc::c_char, dst: *const libc::c_char, flags: u32) -> libc::c_int;

    /// `copyfile_state_t copyfile_state_alloc(void)`
    fn copyfile_state_alloc() -> *mut libc::c_void;

    /// `int copyfile_state_free(copyfile_state_t)`
    fn copyfile_state_free(state: *mut libc::c_void) -> libc::c_int;

    /// `int copyfile_state_set(copyfile_state_t, uint32_t flag, const void *src)`
    fn copyfile_state_set(
        state: *mut libc::c_void,
        flag: u32,
        src: *const libc::c_void,
    ) -> libc::c_int;

    /// `int copyfile_state_get(copyfile_state_t, uint32_t flag, void *dst)`
    fn copyfile_state_get(
        state: *mut libc::c_void,
        flag: u32,
        dst: *mut libc::c_void,
    ) -> libc::c_int;

    /// `int renamex_np(const char *from, const char *to, unsigned int flags)`
    ///
    /// 支持 `RENAME_SWAP`（原子交换）与 `RENAME_EXCL`（目标存在则失败）。
    fn renamex_np(from: *const libc::c_char, to: *const libc::c_char, flags: u32) -> libc::c_int;
}

/// 是否允许用 clonefile。
///
/// APFS 同卷复制用 clonefile 是瞬时的（写时复制），这也是 Finder 的行为。
/// 但这样就无法在界面上观察复制进度与取消，所以留一个环境变量
/// `FERRY_NO_CLONE=1` 强制走 copyfile 逐字节复制，仅用于手工验收与调试。
fn clone_allowed() -> bool {
    #[cfg(test)]
    if TEST_COPY_PROGRESS.get() {
        return false;
    }
    std::env::var_os("FERRY_NO_CLONE").is_none()
}

/// 同卷复制用 clonefile，失败返回错误让调用方退回 copyfile。
fn clone_file(source: &Path, target: &Path) -> io::Result<()> {
    if !clone_allowed() {
        return Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "已禁用 clonefile",
        ));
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

/// copyfile 状态回调的上下文（传进 C 回调的 user data）。
///
/// 用裸指针指向 `RunState`：C 回调在 copyfile 内部被调用，
/// 借用检查器无法表达「这段时间内 RunState 不再被别处借用」。
struct CopyContext {
    /// 指向 `RunState` 的裸指针（生命周期由调用方保证覆盖整次 copyfile）。
    state: *mut libc::c_void,
    written: u64,
}

/// copyfile 的进度回调。
///
/// 返回 `COPYFILE_QUIT` 可以让 copyfile 立刻停下（用户取消），
/// 暂停时在这里阻塞（与其它路径的暂停语义一致）。
#[cfg(target_os = "macos")]
extern "C" fn copyfile_progress(
    what: libc::c_int,
    stage: libc::c_int,
    cstate: *mut libc::c_void,
    _src: *const libc::c_char,
    _dst: *const libc::c_char,
    ctx: *mut libc::c_void,
) -> libc::c_int {
    // what：操作类型（COPYFILE_COPY_DATA=4，COPYFILE_COPY_XATTR=5）。
    // stage：阶段（COPYFILE_START=1、FINISH=2、ERR=3、PROGRESS=4）。
    const COPYFILE_COPY_DATA: libc::c_int = 4;
    const COPYFILE_PROGRESS: libc::c_int = 4;
    const COPYFILE_STATE_COPIED: u32 = 8;
    const COPYFILE_CONTINUE: libc::c_int = 0;
    const COPYFILE_QUIT: libc::c_int = 2;

    if ctx.is_null() || what != COPYFILE_COPY_DATA || stage != COPYFILE_PROGRESS {
        return COPYFILE_CONTINUE;
    }
    // SAFETY: 上下文由 copy_file_with_metadata 传入，生命周期覆盖整次 copyfile 调用。
    let context = unsafe { &mut *(ctx as *mut CopyContext) };
    // 已复制字节数要从 copyfile_state 里读（stage 是阶段常量，不是字节数）。
    let mut copied: u64 = 0;
    // SAFETY: cstate 是本次 copyfile 的状态对象，查询 COPIED 是公开用法。
    let rc = unsafe {
        copyfile_state_get(
            cstate,
            COPYFILE_STATE_COPIED,
            &mut copied as *mut u64 as *mut libc::c_void,
        )
    };
    if rc == 0 {
        context.written = copied;
    }
    // SAFETY: 指针在 copyfile 调用期间有效，且没有别的借用。
    let state = unsafe { &mut *(context.state as *mut RunState<'_>) };
    state.current_bytes = context.written;
    state.report(false);
    // 取消与暂停都在 tick 里处理：取消返回 false。
    if !state.tick() {
        return COPYFILE_QUIT;
    }
    COPYFILE_CONTINUE
}

/// 用 copyfile(COPYFILE_ALL) 复制单个文件，保留 xattr / ACL / 权限。
///
/// 带状态回调：大文件复制过程中能更新进度、响应暂停与取消。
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
        const COPYFILE_STATE_STATUS_CB: u32 = 6;
        const COPYFILE_STATE_STATUS_CTX: u32 = 7;

        let from = CString::new(source.as_os_str().as_bytes())
            .map_err(|_| TransferError::Failed("路径含 NUL".to_string()))?;
        let to = CString::new(target.as_os_str().as_bytes())
            .map_err(|_| TransferError::Failed("路径含 NUL".to_string()))?;

        let size = fs::metadata(source).map(|m| m.len()).unwrap_or(0);
        let mut context = CopyContext {
            state: state as *mut RunState<'_> as *mut libc::c_void,
            written: 0,
        };

        // SAFETY: copyfile_state 由 alloc 创建、free 释放；
        // 回调指针与上下文指针在调用期间都有效。
        unsafe {
            let cstate = copyfile_state_alloc();
            if cstate.is_null() {
                return Err(TransferError::Failed("无法创建 copyfile 状态".to_string()));
            }
            copyfile_state_set(
                cstate,
                COPYFILE_STATE_STATUS_CB,
                copyfile_progress as *const libc::c_void,
            );
            copyfile_state_set(
                cstate,
                COPYFILE_STATE_STATUS_CTX,
                &mut context as *mut CopyContext as *const libc::c_void,
            );
            let rc = copyfile(from.as_ptr(), to.as_ptr(), cstate, COPYFILE_ALL);
            let err = io::Error::last_os_error();
            copyfile_state_free(cstate);

            if state.cancelled() {
                return Err(TransferError::Cancelled);
            }
            if rc != 0 {
                return Err(TransferError::Failed(format!("复制失败：{err}")));
            }
        }

        let len = fs::metadata(target).map(|m| m.len()).unwrap_or(size);
        state.current_bytes = 0;
        state.done_bytes += len;
        state.report(true);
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

/// 生成同目录下的临时路径：`.ferry-tmp-<pid>-<counter>-<随机>-<原名>`。
///
/// 放在目标同目录里，落正式名时才是同卷 rename（原子），不会出现跨卷复制。
fn temp_sibling(path: &Path) -> PathBuf {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    parent.join(format!(".ferry-tmp-{}-{}", temp_id(), display_name(path)))
}

fn temp_id() -> String {
    use std::sync::atomic::AtomicU64;
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.subsec_nanos())
        .unwrap_or(0);
    format!("{}-{n}-{nanos:08x}", std::process::id())
}

/// 删除一个路径（文件或目录），忽略错误。
fn remove_path(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path) {
        let _ = if meta.is_dir() && !meta.file_type().is_symlink() {
            fs::remove_dir_all(path)
        } else {
            fs::remove_file(path)
        };
    }
}

/// 解析真实路径：尽量 `fs::canonicalize`（解析符号链接、统一大小写不敏感卷的写法）。
///
/// 目标还不存在时 canonicalize 它的父目录再把文件名拼回去；
/// 连父目录都不行就退回词法规范化。
fn resolved_path(path: &Path) -> PathBuf {
    if let Ok(real) = fs::canonicalize(path) {
        return real;
    }
    if let (Some(parent), Some(name)) = (path.parent(), path.file_name()) {
        if let Ok(real_parent) = fs::canonicalize(parent) {
            return real_parent.join(name);
        }
    }
    normalize_path(path)
}

/// `target` 是否等于 `source` 或在 `source` 之下（都先解析成真实路径）。
fn is_same_or_inside(target: &Path, source: &Path) -> bool {
    let target = resolved_path(target);
    let source = resolved_path(source);
    target == source || target.starts_with(&source)
}

/// `target` 是否是 `source` 的上级目录（替换它会连源一起删掉）。
fn is_ancestor_of_source(target: &Path, source: &Path) -> bool {
    let target = resolved_path(target);
    let source = resolved_path(source);
    target != source && source.starts_with(&target)
}

/// 独占改名：目标已存在时失败（`renamex_np(RENAME_EXCL)`）。
fn rename_exclusive(from: &Path, to: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        const RENAME_EXCL: u32 = 0x0000_0004;

        let src = CString::new(from.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "路径含 NUL"))?;
        let dst = CString::new(to.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "路径含 NUL"))?;
        // SAFETY: 两个路径都是以 NUL 结尾的有效 C 字符串。
        let rc = unsafe { renamex_np(src.as_ptr(), dst.as_ptr(), RENAME_EXCL) };
        if rc == 0 {
            Ok(())
        } else {
            Err(io::Error::last_os_error())
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        // 没有 RENAME_EXCL 时退化为「先检查再改名」，仍有竞争窗口。
        if fs::symlink_metadata(to).is_ok() {
            return Err(io::Error::new(io::ErrorKind::AlreadyExists, "目标已存在"));
        }
        fs::rename(from, to)
    }
}

/// 把 `staging` 换成 `target`：同卷用 RENAME_SWAP 原子交换，然后删掉换出来的旧目标。
fn swap_in(staging: &Path, target: &Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        const RENAME_SWAP: u32 = 0x0000_0002;

        let src =
            CString::new(staging.as_os_str().as_bytes()).map_err(|_| "路径含 NUL".to_string())?;
        let dst =
            CString::new(target.as_os_str().as_bytes()).map_err(|_| "路径含 NUL".to_string())?;
        // SAFETY: 两个路径都是以 NUL 结尾的有效 C 字符串。
        let rc = unsafe { renamex_np(src.as_ptr(), dst.as_ptr(), RENAME_SWAP) };
        if rc == 0 {
            // 交换后 staging 这个名字下面是旧目标，删掉。
            remove_path(staging);
            return Ok(());
        }
        let err = io::Error::last_os_error();
        // 只有 EXDEV / ENOTSUP 才退回「先删后改名」（新数据已写完，丢旧目标可接受）；
        // 其他错误（如权限不足）保持旧目标原样不动。
        let code = err.raw_os_error().unwrap_or(0);
        if code != libc::EXDEV && code != libc::ENOTSUP {
            return Err(format!("替换失败：{err}"));
        }
        remove_path(target);
        fs::rename(staging, target).map_err(|e| format!("替换失败：{err} / {e}"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        remove_path(target);
        fs::rename(staging, target).map_err(|e| format!("替换失败：{e}"))
    }
}

/// 复制目录本身的元数据（不递归）：权限、ACL、扩展属性（含访达标签）与修改时间。
///
/// 必须在子项都复制完之后再调用：源目录可能是 0555 只读，
/// 先设权限再写子项会写不进去。
fn copy_dir_metadata(source: &Path, target: &Path) -> io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        const COPYFILE_METADATA: u32 = 0b0111; // ACL | STAT | XATTR

        let from = CString::new(source.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "路径含 NUL"))?;
        let to = CString::new(target.as_os_str().as_bytes())
            .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "路径含 NUL"))?;
        // SAFETY: 两个路径都是以 NUL 结尾的有效 C 字符串。
        let rc = unsafe {
            copyfile(
                from.as_ptr(),
                to.as_ptr(),
                std::ptr::null_mut(),
                COPYFILE_METADATA,
            )
        };
        if rc != 0 {
            return Err(io::Error::last_os_error());
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        if let Ok(meta) = fs::metadata(source) {
            let _ = fs::set_permissions(target, meta.permissions());
        }
    }

    // copyfile 的 STAT 不一定带上修改时间，这里显式设一次（子项写完后再设）。
    if let Ok(meta) = fs::metadata(source) {
        if let Ok(modified) = meta.modified() {
            if let Ok(file) = fs::File::open(target) {
                let times = fs::FileTimes::new().set_modified(modified);
                let _ = file.set_times(times);
            }
        }
    }
    Ok(())
}

// 测试只在当前线程注入故障，避免并行用例相互影响。
#[cfg(test)]
thread_local! {
    static TEST_COPY_PROGRESS: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    static CROSS_VOLUME: std::cell::Cell<bool> = std::cell::Cell::new(std::env::var_os("FERRY_FORCE_CROSS_VOLUME").is_some());
    static FAIL_LANDING: std::cell::Cell<bool> = std::cell::Cell::new(std::env::var_os("FERRY_FAIL_LANDING").is_some());
}

fn force_cross_volume() -> bool {
    #[cfg(test)]
    {
        CROSS_VOLUME.get()
    }
    #[cfg(not(test))]
    {
        false
    }
}

fn fail_landing() -> bool {
    #[cfg(test)]
    {
        FAIL_LANDING.get()
    }
    #[cfg(not(test))]
    {
        false
    }
}

/// 删除见底的源（跨卷移动的最后一步）。
fn remove_source(source: &Path) -> io::Result<()> {
    if source.is_dir() && !source.is_symlink() {
        fs::remove_dir_all(source)
    } else {
        fs::remove_file(source)
    }
}

/// 源下还剩多少项（删源失败时给用户的计数）。
fn count_remaining(source: &Path) -> u64 {
    let Ok(meta) = fs::symlink_metadata(source) else {
        return 0;
    };
    if meta.is_dir() && !meta.file_type().is_symlink() {
        let mut n = 1u64;
        if let Ok(rd) = fs::read_dir(source) {
            for e in rd.flatten() {
                n += count_remaining(&e.path());
            }
        }
        n
    } else {
        1
    }
}

/// 替换旧目标前检查它能不能删：不可变标志（chflags uchg/schg）或父目录不可写。
fn replace_blocker(target: &Path) -> Option<String> {
    #[cfg(target_os = "macos")]
    {
        use std::os::macos::fs::MetadataExt;
        const UF_IMMUTABLE: u32 = 0x0000_0002;
        const SF_IMMUTABLE: u32 = 0x0002_0000;
        if let Ok(meta) = fs::symlink_metadata(target) {
            if meta.st_flags() & (UF_IMMUTABLE | SF_IMMUTABLE) != 0 {
                return Some("目标文件被锁定（不可修改）".to_string());
            }
        }
    }
    if !parent_writable(target) {
        return Some("目标所在文件夹不可写".to_string());
    }
    None
}

/// 父目录是否可写（`access(W_OK)`）。
fn parent_writable(path: &Path) -> bool {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;
    let Some(parent) = path.parent() else {
        return true;
    };
    let Ok(c) = CString::new(parent.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: c 是有效的以 NUL 结尾的 C 字符串。
    unsafe { libc::access(c.as_ptr(), libc::W_OK) == 0 }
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
    parent.join(format!(
        "{stem} {}{}",
        std::process::id(),
        if ext.is_empty() {
            String::new()
        } else {
            format!(".{ext}")
        }
    ))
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
        OpTask::Rename { .. } | OpTask::BatchRename { .. } | OpTask::NewFolder { .. } => 0,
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

    // MARK: - 数据安全（第一批）

    /// 把文件夹复制到它自己的子目录里必须被拒绝，否则会无限递归。
    #[test]
    fn copy_directory_into_itself_is_rejected() {
        let dir = tmp();
        let src = dir.path().join("a");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("data.txt"), b"x").unwrap();
        let inner = src.join("sub");
        fs::create_dir(&inner).unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src.clone()],
                destination: inner.clone(),
            },
            &rec,
        );
        match outcome {
            OpOutcome::Failed(message) => assert!(
                message.contains("它自己"),
                "错误信息应说明不能复制到自身，实际：{message}"
            ),
            other => panic!("应拒绝复制到自身，实际 {other:?}"),
        }
        // 源目录没有被破坏。
        assert!(src.join("data.txt").exists());
        assert!(!inner.join("a").exists());
    }

    /// 把文件夹移动到它自己里面同样要拒绝。
    #[test]
    fn move_directory_into_itself_is_rejected() {
        let dir = tmp();
        let src = dir.path().join("a");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("data.txt"), b"x").unwrap();
        let inner = src.join("sub");
        fs::create_dir(&inner).unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Move {
                sources: vec![src.clone()],
                destination: inner,
            },
            &rec,
        );
        assert!(matches!(outcome, OpOutcome::Failed(_)));
        assert!(src.join("data.txt").exists(), "移动失败后源必须还在");
    }

    /// 目标等于源本身时也要拒绝（不是「跳过」，而是明确失败）。
    #[test]
    fn copy_directory_onto_itself_is_rejected() {
        let dir = tmp();
        let src = dir.path().join("a");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("data.txt"), b"x").unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src.clone()],
                destination: src.clone(),
            },
            &rec,
        );
        assert!(matches!(outcome, OpOutcome::Failed(_)));
        assert!(src.join("data.txt").exists());
    }

    /// 「替换」不能把源本身删掉：p/a/a/data.txt 把内层 a 移到 p 时，
    /// 目标 p/a 是源的上级目录，删掉它就等于删掉源。
    #[test]
    fn replace_refuses_when_target_contains_source() {
        let dir = tmp();
        let outer = dir.path().join("a");
        let inner = outer.join("a");
        fs::create_dir_all(&inner).unwrap();
        fs::write(inner.join("data.txt"), b"keep me").unwrap();

        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Move {
                sources: vec![inner.clone()],
                destination: dir.path().to_path_buf(),
            },
            &rec,
        );
        assert!(
            matches!(outcome, OpOutcome::Failed(_)),
            "目标是源的上级目录时必须拒绝，实际 {outcome:?}"
        );
        assert!(inner.join("data.txt").exists(), "数据不能被删掉");
    }

    /// 替换失败时旧目标必须还在（不能先删后复制）。
    #[test]
    fn failed_replace_keeps_old_target() {
        let dir = tmp();
        let dst = dir.path().join("out");
        fs::create_dir(&dst).unwrap();
        fs::write(dst.join("f.txt"), b"old").unwrap();

        // 源不存在 → 复制必然失败。
        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![dir.path().join("missing.txt")],
                destination: dst.clone(),
            },
            &rec,
        );
        assert!(matches!(outcome, OpOutcome::Failed(_)));
        assert_eq!(
            fs::read_to_string(dst.join("f.txt")).unwrap(),
            "old",
            "复制失败时旧目标不能被删掉"
        );
    }

    /// 目录复制中途某个子项失败时，不能留下半截目标目录。
    #[test]
    fn failed_copy_leaves_no_partial_directory() {
        let dir = tmp();
        let src = dir.path().join("src");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("ok.txt"), b"fine").unwrap();
        // 造一个读不了的子目录：目录权限 000。
        let blocked = src.join("blocked");
        fs::create_dir(&blocked).unwrap();
        fs::write(blocked.join("secret.txt"), b"x").unwrap();
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&blocked, fs::Permissions::from_mode(0o000)).unwrap();

        let dst = dir.path().join("out");
        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src.clone()],
                destination: dst.clone(),
            },
            &rec,
        );
        // 恢复权限，避免临时目录删不掉。
        let _ = fs::set_permissions(&blocked, fs::Permissions::from_mode(0o755));

        assert!(
            matches!(outcome, OpOutcome::Failed(_)),
            "应失败，实际 {outcome:?}"
        );
        assert!(!dst.exists(), "失败后不能留下半截目标目录");
    }

    /// 跨卷移动失败（源不存在）时目标不能留半截。
    #[test]
    fn failed_move_leaves_no_partial_target() {
        let dir = tmp();
        let dst = dir.path().join("out");
        fs::create_dir(&dst).unwrap();
        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Move {
                sources: vec![dir.path().join("missing")],
                destination: dst.clone(),
            },
            &rec,
        );
        assert!(matches!(outcome, OpOutcome::Failed(_)));
        let left: Vec<_> = fs::read_dir(&dst).unwrap().filter_map(|e| e.ok()).collect();
        assert!(left.is_empty(), "目标目录里不应有残留：{left:?}");
    }

    /// 取消复制后不能留下半截顶层目录（含大量子项）。
    #[test]
    fn cancel_leaves_no_partial_directory_tree() {
        let dir = tmp();
        let src = dir.path().join("tree");
        let nested = src.join("nested");
        fs::create_dir_all(&nested).unwrap();
        for i in 0..80 {
            fs::write(nested.join(format!("f{i:03}.bin")), vec![0u8; 8192]).unwrap();
        }
        let dst = dir.path().join("out");
        fs::create_dir(&dst).unwrap();

        struct Canceller {
            handle: Mutex<Option<TaskHandle>>,
            calls: Mutex<u32>,
        }
        impl OpObserver for Canceller {
            fn on_started(&self, _title: String, _total: u64) {}
            fn on_progress(&self, _progress: OpProgress) {
                let mut calls = self.calls.lock().unwrap();
                *calls += 1;
                // 进度回调被限频到 50 ms 一次，第一个回调就取消。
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
        assert!(!dst.join("tree").exists(), "取消后不能留下半截目录");
    }

    /// 只读目录（0555）也要能复制进去，且权限、修改时间要保留。
    /// 独占改名：目标已存在时必须失败，且两个文件都原样保留。
    #[test]
    fn rename_exclusive_refuses_existing_target() {
        let dir = tmp();
        let a = dir.path().join("a.txt");
        let b = dir.path().join("b.txt");
        fs::write(&a, b"a").unwrap();
        fs::write(&b, b"b").unwrap();
        assert!(
            rename_exclusive(&a, &b).is_err(),
            "目标存在时 RENAME_EXCL 应失败"
        );
        assert_eq!(fs::read_to_string(&a).unwrap(), "a");
        assert_eq!(fs::read_to_string(&b).unwrap(), "b");

        let c = dir.path().join("c.txt");
        assert!(rename_exclusive(&a, &c).is_ok());
        assert!(!a.exists());
        assert!(c.exists());
    }

    /// 大文件复制过程中要能收到递增的进度，取消能立刻停下。
    #[test]
    fn large_file_reports_progress_and_cancels() {
        // 关掉进度限频，才能稳定观察到中间进度。
        // 同时禁用 clonefile：同卷 clone 是瞬时的，不会有中间进度可观察。
        TEST_COPY_PROGRESS.set(true);
        let dir = tmp();
        let src = dir.path().join("big.bin");
        // 8 MB，足够触发多次 COPYFILE_PROGRESS 回调。
        fs::write(&src, vec![7u8; 8 * 1024 * 1024]).unwrap();
        let dst = dir.path().join("out");
        fs::create_dir(&dst).unwrap();

        struct Watcher {
            handle: Mutex<Option<TaskHandle>>,
            fractions: Mutex<Vec<f64>>,
            cancel_after: f64,
        }
        impl OpObserver for Watcher {
            fn on_started(&self, _title: String, _total: u64) {}
            fn on_progress(&self, progress: OpProgress) {
                let mut fractions = self.fractions.lock().unwrap();
                let fraction = if progress.total_bytes > 0 {
                    progress.done_bytes as f64 / progress.total_bytes as f64
                } else {
                    0.0
                };
                fractions.push(fraction);
                if fraction >= self.cancel_after {
                    if let Some(handle) = self.handle.lock().unwrap().as_ref() {
                        handle.cancel();
                    }
                }
            }
            fn on_conflict(&self, _s: String, _d: String) -> ConflictChoice {
                ConflictChoice::Replace
            }
            fn on_finished(&self, _outcome: OpOutcome) {}
        }

        let runner = TaskRunner::new();
        let observer = Watcher {
            handle: Mutex::new(Some(runner.handle())),
            fractions: Mutex::new(Vec::new()),
            cancel_after: 0.3,
        };
        let outcome = runner.run(
            &OpTask::Copy {
                sources: vec![src],
                destination: dst.clone(),
            },
            &observer,
        );
        assert_eq!(outcome, OpOutcome::Cancelled, "应在 30% 处取消");
        assert!(!dst.join("big.bin").exists(), "取消后不能留下半截文件");
        let fractions = observer.fractions.lock().unwrap();
        assert!(
            fractions.iter().any(|&f| f > 0.0 && f < 1.0),
            "应有中间进度，实际 {fractions:?}"
        );
        TEST_COPY_PROGRESS.set(false);
    }

    #[test]
    fn copies_readonly_directory_and_keeps_metadata() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let src = dir.path().join("ro");
        fs::create_dir(&src).unwrap();
        fs::write(src.join("inner.txt"), b"data").unwrap();
        // 子目录也是只读，复现「先设 0555 再写子项」的失败场景。
        let sub = src.join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("deep.txt"), b"deep").unwrap();
        fs::set_permissions(&sub, fs::Permissions::from_mode(0o555)).unwrap();
        fs::set_permissions(&src, fs::Permissions::from_mode(0o555)).unwrap();

        let dst = dir.path().join("out");
        fs::create_dir(&dst).unwrap();
        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src.clone()],
                destination: dst.clone(),
            },
            &rec,
        );

        // 先把源改回可写，免得临时目录清不掉。
        let _ = fs::set_permissions(&src, fs::Permissions::from_mode(0o755));
        let _ = fs::set_permissions(&sub, fs::Permissions::from_mode(0o755));

        assert!(
            matches!(outcome, OpOutcome::Done { .. }),
            "只读目录应能复制，实际 {outcome:?}"
        );
        let copied = dst.join("ro");
        assert_eq!(
            fs::read_to_string(copied.join("inner.txt")).unwrap(),
            "data"
        );
        assert_eq!(
            fs::read_to_string(copied.join("sub/deep.txt")).unwrap(),
            "deep"
        );
        // 权限要跟源一致（0555）。
        let mode = fs::metadata(&copied).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o555, "目录权限应保留");
        // 修改时间也要保留（秒级精度足够）。
        let src_time = fs::metadata(&src).unwrap().modified().unwrap();
        let dst_time = fs::metadata(&copied).unwrap().modified().unwrap();
        let delta = src_time
            .duration_since(dst_time)
            .or_else(|_| dst_time.duration_since(src_time))
            .unwrap();
        assert!(delta.as_secs() < 2, "修改时间应保留，差值 {:?}", delta);
        // 清理：复制出来的目录是 0555，tempfile 删不掉，先改权限。
        let _ = fs::set_permissions(&copied, fs::Permissions::from_mode(0o755));
        let _ = fs::set_permissions(copied.join("sub"), fs::Permissions::from_mode(0o755));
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

    // MARK: - 第一批：移动失败不丢数据

    /// 递归收集目录下所有文件的内容（用于「每个文件至少还存在一份」的断言）。
    fn collect_contents(root: &Path) -> Vec<String> {
        fn walk(dir: &Path, out: &mut Vec<String>) {
            let Ok(rd) = fs::read_dir(dir) else { return };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    walk(&p, out);
                } else if let Ok(s) = fs::read_to_string(&p) {
                    out.push(s);
                }
            }
        }
        let mut out = Vec::new();
        if root.is_dir() {
            walk(root, &mut out);
        } else if let Ok(s) = fs::read_to_string(root) {
            out.push(s);
        }
        out
    }

    fn assert_all_present(roots: &[&Path], expected: &[String]) {
        let mut all = Vec::new();
        for r in roots {
            all.extend(collect_contents(r));
        }
        for e in expected {
            assert!(
                all.iter().any(|c| c == e),
                "内容 {e:?} 丢失了（找到 {all:?}）"
            );
        }
    }

    /// 跨卷移动：删源失败时目标必须保留，并返回带警告的 PartiallyDone。
    /// 通过符号链接路径复制进自身：canonicalize 后能认出是同一个目录。
    #[test]
    fn copy_through_symlink_into_itself_is_rejected() {
        let dir = tmp();
        let real = dir.path().join("real");
        let src = real.join("a");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("data.txt"), b"keep").unwrap();
        let link = dir.path().join("link");
        std::os::unix::fs::symlink(&real, &link).unwrap();

        // destination 是符号链接 → 实际是 real；复制 a 进去 = 复制到 a 里面。
        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Copy {
                sources: vec![src.clone()],
                destination: link.clone(),
            },
            &rec,
        );
        match outcome {
            OpOutcome::Failed(message) => {
                assert!(message.contains("它自己"), "错误信息应说明原因：{message}")
            }
            other => panic!("应拒绝，实际 {other:?}"),
        }
        assert!(src.join("data.txt").exists());
    }

    #[test]
    fn failed_batch_restores_names_without_overwriting_an_existing_file() {
        let dir = tmp();
        let root = dir.path();
        for name in ["first", "second", "taken"] {
            fs::write(root.join(name), name).unwrap();
        }
        let rec = Recorder::new(ConflictChoice::Replace);
        let result = TaskRunner::new().run(
            &OpTask::BatchRename {
                directory: root.into(),
                pairs: vec![
                    ("first".into(), "second".into()),
                    ("second".into(), "taken".into()),
                ],
            },
            &rec,
        );
        for name in ["first", "second", "taken"] {
            assert_eq!(
                fs::read_to_string(root.join(name)).as_deref().ok(),
                Some(name)
            );
        }
        assert_eq!(fs::read_dir(root).unwrap().count(), 3);
        assert!(
            matches!(result, OpOutcome::Failed(msg) if msg.contains("second") && msg.contains("已恢复"))
        );
    }

    #[test]
    fn batch_rename_swaps_names_and_reverts_incomplete_staging() {
        let dir = tmp();
        let root = dir.path();
        fs::write(root.join("a"), b"first").unwrap();
        fs::write(root.join("b"), b"second").unwrap();
        let run = |second: &str| {
            TaskRunner::new().run(
                &OpTask::BatchRename {
                    directory: root.into(),
                    pairs: vec![("a".into(), "b".into()), (second.into(), "a".into())],
                },
                &Recorder::new(ConflictChoice::Cancel),
            )
        };
        assert!(matches!(run("missing"), OpOutcome::Failed(_)));
        assert_eq!(fs::read(root.join("a")).unwrap(), b"first");
        assert!(matches!(run("b"), OpOutcome::Done { copied: 2, .. }));
        assert_eq!(fs::read(root.join("a")).unwrap(), b"second");
        assert_eq!(fs::read(root.join("b")).unwrap(), b"first");
        assert_eq!(fs::read_dir(root).unwrap().count(), 2);
    }

    #[test]
    fn failed_move_includes_prior_cleanup_warning() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let parent = dir.path().join("readonly");
        let dst = dir.path().join("dst");
        fs::create_dir(&parent).unwrap();
        fs::create_dir(&dst).unwrap();
        let first = parent.join("first");
        fs::write(&first, b"keep").unwrap();
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o555)).unwrap();
        CROSS_VOLUME.set(true);
        let result = TaskRunner::new().run(
            &OpTask::Move {
                sources: vec![first.clone(), dir.path().join("missing")],
                destination: dst.clone(),
            },
            &Recorder::new(ConflictChoice::Replace),
        );
        CROSS_VOLUME.set(false);
        fs::set_permissions(&parent, fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(fs::read(dst.join("first")).unwrap(), b"keep");
        assert_eq!(fs::read(first).unwrap(), b"keep");
        let OpOutcome::Failed(message) = result else {
            panic!("{result:?}")
        };
        assert!(
            message.contains("没能删除") && message.contains("失败"),
            "{message}"
        );
    }

    #[test]
    fn move_cross_volume_delete_source_failure_keeps_target() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tmp();
        let ro_parent = dir.path().join("ro_parent");
        let photos = ro_parent.join("photos");
        fs::create_dir_all(&photos).unwrap();
        let mut expected = Vec::new();
        for i in 0..5 {
            let c = format!("img{i}");
            fs::write(photos.join(format!("p{i}.txt")), &c).unwrap();
            expected.push(c);
        }
        let dst = dir.path().join("dst");
        fs::create_dir(&dst).unwrap();
        fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o555)).unwrap();

        CROSS_VOLUME.set(true);
        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Move {
                sources: vec![photos.clone()],
                destination: dst.clone(),
            },
            &rec,
        );
        CROSS_VOLUME.set(false);
        fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o755)).unwrap();

        assert_all_present(&[&photos, &dst.join("photos")], &expected);
        assert!(
            matches!(outcome, OpOutcome::PartiallyDone { .. }),
            "删源失败应返回 PartiallyDone，实际 {outcome:?}"
        );
    }

    /// 替换被锁定的目标（chflags uchg）必须失败，且源、旧目标都要保持原样。
    #[cfg(target_os = "macos")]
    #[test]
    fn move_replace_locked_target_keeps_source() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;
        let dir = tmp();
        let srcdir = dir.path().join("a");
        let dstdir = dir.path().join("b");
        fs::create_dir_all(&srcdir).unwrap();
        fs::create_dir_all(&dstdir).unwrap();
        let src = srcdir.join("report.txt");
        let target = dstdir.join("report.txt");
        fs::write(&src, b"new-data").unwrap();
        fs::write(&target, b"old-data").unwrap();
        let c = CString::new(target.as_os_str().as_bytes()).unwrap();
        assert_eq!(
            unsafe { libc::chflags(c.as_ptr(), libc::UF_IMMUTABLE) },
            0,
            "chflags 失败"
        );

        let rec = Recorder::new(ConflictChoice::Replace);
        let outcome = TaskRunner::new().run(
            &OpTask::Move {
                sources: vec![src.clone()],
                destination: dstdir.clone(),
            },
            &rec,
        );
        let c = CString::new(target.as_os_str().as_bytes()).unwrap();
        unsafe { libc::chflags(c.as_ptr(), 0) };

        assert!(
            matches!(outcome, OpOutcome::Failed(_)),
            "应失败，实际 {outcome:?}"
        );
        assert_eq!(
            fs::read_to_string(&src).unwrap(),
            "new-data",
            "源文件不能丢"
        );
        assert_eq!(fs::read_to_string(&target).unwrap(), "old-data");
    }

    /// 防回归：Move 的每个失败分支结束后，用户的每个文件至少还存在一份。
    #[test]
    fn move_failure_branches_never_lose_user_files() {
        // (1) 冲突取消：目标已存在，用户选取消。
        {
            let dir = tmp();
            let src = dir.path().join("a");
            let dst = dir.path().join("b");
            fs::create_dir_all(&src).unwrap();
            fs::create_dir_all(&dst).unwrap();
            fs::write(src.join("f.txt"), b"conflict-source").unwrap();
            fs::write(dst.join("f.txt"), b"conflict-target").unwrap();
            let rec = Recorder::new(ConflictChoice::Cancel);
            // 移动 src/f.txt 进 dst：dst 里已有同名 f.txt → 冲突 → 选取消。
            let outcome = TaskRunner::new().run(
                &OpTask::Move {
                    sources: vec![src.join("f.txt")],
                    destination: dst.clone(),
                },
                &rec,
            );
            assert_eq!(outcome, OpOutcome::Cancelled);
            assert_all_present(
                &[&src, &dst],
                &["conflict-source".to_string(), "conflict-target".to_string()],
            );
        }

        // (2) 跨卷复制中途取消：源还在，不能留下半截。
        {
            let dir = tmp();
            let src = dir.path().join("tree");
            fs::create_dir(&src).unwrap();
            let mut expected = Vec::new();
            for i in 0..40 {
                let c = format!("cancel-content-{i}");
                fs::write(src.join(format!("f{i:02}.bin")), c.as_bytes()).unwrap();
                expected.push(c);
            }
            let dst = dir.path().join("dst");
            fs::create_dir(&dst).unwrap();

            struct CancelOnFirst {
                handle: Mutex<Option<TaskHandle>>,
                calls: Mutex<u32>,
            }
            impl OpObserver for CancelOnFirst {
                fn on_started(&self, _t: String, _b: u64) {}
                fn on_progress(&self, _p: OpProgress) {
                    let mut c = self.calls.lock().unwrap();
                    *c += 1;
                    if *c >= 1 {
                        if let Some(h) = self.handle.lock().unwrap().as_ref() {
                            h.cancel();
                        }
                    }
                }
                fn on_conflict(&self, _s: String, _d: String) -> ConflictChoice {
                    ConflictChoice::Replace
                }
                fn on_finished(&self, _o: OpOutcome) {}
            }

            CROSS_VOLUME.set(true);
            let runner = TaskRunner::new();
            let obs = CancelOnFirst {
                handle: Mutex::new(Some(runner.handle())),
                calls: Mutex::new(0),
            };
            let outcome = runner.run(
                &OpTask::Move {
                    sources: vec![src.clone()],
                    destination: dst.clone(),
                },
                &obs,
            );
            CROSS_VOLUME.set(false);
            assert_eq!(outcome, OpOutcome::Cancelled);
            assert_all_present(&[&src, &dst], &expected);
        }

        // (3) 落名失败：同卷 rename 已经搬走源，失败后必须放回原处。
        {
            let dir = tmp();
            let src = dir.path().join("landing.txt");
            fs::write(&src, b"landing-content").unwrap();
            let dst = dir.path().join("dst");
            fs::create_dir(&dst).unwrap();

            FAIL_LANDING.set(true);
            let rec = Recorder::new(ConflictChoice::Replace);
            let outcome = TaskRunner::new().run(
                &OpTask::Move {
                    sources: vec![src.clone()],
                    destination: dst.clone(),
                },
                &rec,
            );
            FAIL_LANDING.set(false);
            assert!(
                matches!(outcome, OpOutcome::Failed(_)),
                "落名失败应返回 Failed，实际 {outcome:?}"
            );
            assert_all_present(&[dir.path()], &["landing-content".to_string()]);
        }

        // (4) 删源失败：目标保留（见上面的跨卷测试，这里再覆盖一次防回归语义）。
        {
            use std::os::unix::fs::PermissionsExt;
            let dir = tmp();
            let ro_parent = dir.path().join("ro");
            let src = ro_parent.join("folder");
            fs::create_dir_all(&src).unwrap();
            fs::write(src.join("keep.txt"), b"deletion-content").unwrap();
            let dst = dir.path().join("dst");
            fs::create_dir(&dst).unwrap();
            fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o555)).unwrap();

            CROSS_VOLUME.set(true);
            let rec = Recorder::new(ConflictChoice::Replace);
            let _ = TaskRunner::new().run(
                &OpTask::Move {
                    sources: vec![src.clone()],
                    destination: dst.clone(),
                },
                &rec,
            );
            CROSS_VOLUME.set(false);
            fs::set_permissions(&ro_parent, fs::Permissions::from_mode(0o755)).unwrap();
            assert_all_present(
                &[&src, &dst.join("folder")],
                &["deletion-content".to_string()],
            );
        }
    }
}
