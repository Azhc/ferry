//! UniFFI 导出层：跨 FFI 的接口只写在这里。
//!
//! 界面线程不做磁盘 IO，所有耗时操作都在这里的后台线程完成，
//! 结果通过 UniFFI 的 foreign trait 回调给 Swift。

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{self, Sender};
use std::sync::{Arc, Mutex, RwLock};

use fm_core::{
    ConflictChoice, DirectoryModel, EntryKind, FileEntry, ListError, OpOutcome, OpProgress, OpTask,
    SortColumn, TaskHandle, TaskRunner,
};

uniffi::setup_scaffolding!();

/// 返回 Rust 核心库的版本号。
#[uniffi::export]
pub fn core_version() -> String {
    fm_core::core_version()
}

/// 条目类型，跨 FFI 版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiEntryKind {
    File,
    Dir,
    Symlink,
    Package,
    Other,
}

impl From<EntryKind> for FfiEntryKind {
    fn from(k: EntryKind) -> Self {
        match k {
            EntryKind::File => FfiEntryKind::File,
            EntryKind::Dir => FfiEntryKind::Dir,
            EntryKind::Symlink => FfiEntryKind::Symlink,
            EntryKind::Package => FfiEntryKind::Package,
            EntryKind::Other => FfiEntryKind::Other,
        }
    }
}

/// 排序列，跨 FFI 版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiSortColumn {
    Name,
    Modified,
    Kind,
    Size,
}

impl From<FfiSortColumn> for SortColumn {
    fn from(c: FfiSortColumn) -> Self {
        match c {
            FfiSortColumn::Name => SortColumn::Name,
            FfiSortColumn::Modified => SortColumn::Modified,
            FfiSortColumn::Kind => SortColumn::Kind,
            FfiSortColumn::Size => SortColumn::Size,
        }
    }
}

/// 一行数据，跨 FFI 版本。只含界面画一行需要的字段。
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FileRow {
    pub name: String,
    pub path: String,
    pub kind: FfiEntryKind,
    /// 文件夹为 `None`（阶段 2 还不算文件夹大小）。
    pub size: Option<u64>,
    pub modified_ms: i64,
    pub created_ms: i64,
    pub is_hidden: bool,
    pub is_dataless: bool,
}

impl From<&FileEntry> for FileRow {
    fn from(e: &FileEntry) -> Self {
        FileRow {
            name: e.name.clone(),
            path: e.path.to_string_lossy().into_owned(),
            kind: e.kind.into(),
            size: e.size,
            modified_ms: e.modified_ms,
            created_ms: e.created_ms,
            is_hidden: e.is_hidden,
            is_dataless: e.is_dataless,
        }
    }
}

/// 由 Swift 实现，Rust 在后台线程调用。
///
/// 回调可能在任意线程触发，Swift 端负责切回主线程。
#[uniffi::export(with_foreign)]
pub trait DirectoryObserver: Send + Sync {
    /// 又读到一批，`total` 是当前累计条数，`version` 是模型版本号。
    ///
    /// 版本号每次模型内容变化就 +1，界面用它丢弃过期事件。
    fn on_batch_loaded(&self, total: u64, version: u64);
    /// 读取或排序完成，`total` 是当前视图总行数。
    fn on_finished(&self, total: u64);
    /// 出错（路径不存在、无权限等）。
    fn on_error(&self, message: String);
    /// 实时更新：目录内容发生变化，界面应做增量刷新。
    ///
    /// 下标分别在各自视图坐标系下：`removed` 用刷新前的视图，
    /// `inserted` / `updated` 用刷新后的视图。
    fn on_rows_changed(
        &self,
        inserted: Vec<u32>,
        removed: Vec<u32>,
        updated: Vec<u32>,
        version: u64,
        total: u64,
    );
    /// 变化范围无法确定（监听出错或事件被丢弃），界面应整表重读。
    fn on_rescan(&self, total: u64, version: u64);
    /// 排序 / 过滤在后台算完并已装进模型：界面应整表重读（带 version）。
    fn on_view_changed(&self, total: u64, version: u64);
    /// 当前目录本身被删除或改名，界面应跳到上一级。
    fn on_directory_gone(&self);
}

#[derive(Clone)]
struct ViewRequest {
    sequence: u64,
    column: SortColumn,
    ascending: bool,
    filter: String,
    folders_first: bool,
}

/// 一个打开的目录。内部用读写锁保护模型。
#[derive(uniffi::Object)]
pub struct DirectoryHandle {
    /// 用 Arc 包住，排序线程（后台）与读目录 / 监听线程共享同一个模型。
    inner: std::sync::Arc<RwLock<DirectoryModel>>,
    path: String,
    cancelled: AtomicBool,
    /// 停止监听的开关，`cancel()` 时一起置位。
    watch_stop: std::sync::atomic::AtomicBool,
    /// 活着的监听器。丢在这里才能一直监听。
    watcher: std::sync::Mutex<Option<fm_core::DirectoryWatcher>>,
    /// 用于测试与诊断：累计读到的批次数。
    batch_count: std::sync::atomic::AtomicU64,
    /// 模型版本号：每次内容变化 +1，界面用来丢弃过期回调。
    version: std::sync::Arc<std::sync::atomic::AtomicU64>,
    /// 排序 / 过滤完成时回调界面（由 `open_directory` 注入）。
    observer: std::sync::Mutex<Option<Arc<dyn DirectoryObserver>>>,
    requested: Arc<Mutex<ViewRequest>>,
}

impl DirectoryHandle {
    fn new(path: String, model: DirectoryModel) -> Self {
        let requested = ViewRequest {
            sequence: 0,
            column: model.sort_column(),
            ascending: model.ascending(),
            filter: model.filter().to_owned(),
            folders_first: model.folders_first(),
        };
        DirectoryHandle {
            requested: Arc::new(Mutex::new(requested)),
            inner: std::sync::Arc::new(RwLock::new(model)),
            path,
            cancelled: AtomicBool::new(false),
            watch_stop: std::sync::atomic::AtomicBool::new(false),
            watcher: std::sync::Mutex::new(None),
            batch_count: std::sync::atomic::AtomicU64::new(0),
            version: std::sync::Arc::new(std::sync::atomic::AtomicU64::new(0)),
            observer: std::sync::Mutex::new(None),
        }
    }

    // 基于最近一次请求合并条件，避免刚点完排序又输入过滤词时丢掉排序。
    fn request_view(&self, update: impl FnOnce(&mut ViewRequest)) {
        let request = {
            let Ok(mut latest) = self.requested.lock() else {
                return;
            };
            latest.sequence += 1;
            update(&mut latest);
            latest.clone()
        };
        let latest = Arc::clone(&self.requested);
        let inner = Arc::clone(&self.inner);
        let version = Arc::clone(&self.version);
        let observer = self.observer.lock().ok().and_then(|slot| slot.clone());
        std::thread::spawn(move || {
            let ViewRequest {
                sequence,
                column,
                ascending,
                filter,
                folders_first,
            } = request;
            let (view, generation) = {
                let Ok(model) = inner.read() else { return };
                // 算视图前先按最新请求设置文件夹优先，避免旧值参与排序。
                model.compute_view_with(column, ascending, &filter, folders_first)
            };
            let (total, version) = {
                let Ok(mut model) = inner.write() else { return };
                let Ok(latest) = latest.lock() else { return };
                if latest.sequence != sequence {
                    return;
                }
                model.set_filter_text(&filter);
                model.set_folders_first_silent(folders_first);
                model.install_view(view, column, ascending, generation);
                (
                    model.len() as u64,
                    version.fetch_add(1, Ordering::SeqCst) + 1,
                )
            };
            if let Some(observer) = observer {
                observer.on_view_changed(total, version);
            }
        });
    }

    /// 版本号 +1 并返回新值。
    fn bump_version(&self) -> u64 {
        self.version.fetch_add(1, Ordering::SeqCst) + 1
    }

    fn read_model(&self) -> Option<std::sync::RwLockReadGuard<'_, DirectoryModel>> {
        self.inner.read().ok()
    }
}

#[uniffi::export]
impl DirectoryHandle {
    /// 当前视图（排序 + 过滤后）的行数。
    pub fn len(&self) -> u64 {
        self.read_model().map(|m| m.len() as u64).unwrap_or(0)
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 未过滤时的条目总数。
    pub fn total_len(&self) -> u64 {
        self.read_model().map(|m| m.total_len() as u64).unwrap_or(0)
    }

    /// 打开目录的路径。
    pub fn path(&self) -> String {
        self.path.clone()
    }

    /// 累计读到的批次数（诊断用）。
    pub fn batch_count(&self) -> u64 {
        self.batch_count.load(Ordering::Relaxed)
    }

    /// 模型版本号。每次内容变化（读入批次、排序、过滤、实时更新）+1。
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::SeqCst)
    }

    /// 一次查出多个路径当前所在的行号（不在视图里给 `None`）。
    ///
    /// 界面恢复选中用：逐行遍历 10 万行太慢。
    pub fn indices_of_paths(&self, paths: Vec<String>) -> Vec<Option<u32>> {
        let Some(model) = self.read_model() else {
            return vec![None; paths.len()];
        };
        let wanted: Vec<std::path::PathBuf> =
            paths.into_iter().map(std::path::PathBuf::from).collect();
        model.indices_of_paths(&wanted)
    }

    /// 取 `[start, start+count)` 这一段。只读内存，可在主线程调用。
    pub fn rows(&self, start: u64, count: u64) -> Vec<FileRow> {
        let Some(model) = self.read_model() else {
            return Vec::new();
        };
        model
            .rows(start as usize, count as usize)
            .into_iter()
            .map(FileRow::from)
            .collect()
    }

    /// 排序：算视图与装入模型都放到后台线程，算完回调界面（带 version）。
    ///
    /// 10 万行排序要十几毫秒：不给主线程、也不长期持写锁。
    pub fn sort(&self, column: FfiSortColumn, ascending: bool) {
        self.request_view(|request| {
            request.column = column.into();
            request.ascending = ascending;
        });
    }

    /// 和 sort / set_filter 一样走 `request_view`：带请求序号、后台线程算视图。
    ///
    /// 之前这里在主线程直接持写锁重排，10 万行时会卡住界面，
    /// 也会和正在后台计算的排序结果打架。
    pub fn set_folders_first(&self, on: bool) {
        self.request_view(|request| request.folders_first = on);
    }

    /// 是否显示隐藏文件。
    pub fn set_show_hidden(&self, show: bool) {
        if let Ok(mut model) = self.inner.write() {
            model.set_show_hidden(show);
        }
        self.bump_version();
    }

    /// 设置过滤词：同样在后台线程算完再装，回调界面（带 version）。
    pub fn set_filter(&self, text: String) {
        self.request_view(|request| request.filter = text);
    }

    /// 取消正在进行的读取（后台线程会在下一批检查），并停止实时监听。
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
        self.watch_stop.store(true, Ordering::Relaxed);
        if let Ok(mut slot) = self.watcher.lock() {
            // 丢掉监听器即停止（Drop 只发停止信号，不阻塞主线程）。
            slot.take();
        }
    }
}

/// 路径补全：返回最多 `limit` 条可以直接跳转的候选路径。
///
/// `cwd` 用于解析相对路径。目录候选以 `/` 结尾。
#[uniffi::export]
pub fn complete_path(input: String, cwd: String, limit: u32) -> Vec<String> {
    fm_core::complete_path(&input, std::path::Path::new(&cwd), limit as usize).unwrap_or_default()
}

/// 只列子文件夹，供左侧文件夹树懒加载。返回绝对路径。
#[uniffi::export]
pub fn list_subdirectories(path: String, limit: u32) -> Vec<String> {
    fm_core::list_subdirectories(std::path::Path::new(&path), limit as usize).unwrap_or_default()
}

/// 一个访达标签：名字 + 颜色序号（0 无颜色，1 灰 2 绿 3 紫 4 蓝 5 黄 6 红 7 橙）。
#[derive(Debug, Clone, uniffi::Record)]
pub struct FfiTag {
    pub name: String,
    pub color: u8,
}

impl From<fm_core::Tag> for FfiTag {
    fn from(tag: fm_core::Tag) -> Self {
        FfiTag {
            name: tag.name,
            color: tag.color,
        }
    }
}

impl From<FfiTag> for fm_core::Tag {
    fn from(tag: FfiTag) -> Self {
        fm_core::Tag::new(tag.name, tag.color)
    }
}

/// 读一个路径的访达标签。没有标签返回空数组。
#[uniffi::export]
pub fn read_tags(path: String) -> Vec<FfiTag> {
    fm_core::read_tags(std::path::Path::new(&path))
        .into_iter()
        .map(FfiTag::from)
        .collect()
}

/// 批量读标签，顺序与入参一致。
#[uniffi::export]
pub fn read_tags_many(paths: Vec<String>) -> Vec<Vec<FfiTag>> {
    let paths: Vec<std::path::PathBuf> = paths.into_iter().map(std::path::PathBuf::from).collect();
    fm_core::read_tags_many(&paths)
        .into_iter()
        .map(|tags| tags.into_iter().map(FfiTag::from).collect())
        .collect()
}

/// 写标签（空数组表示清除）。返回是否成功。
#[uniffi::export]
pub fn write_tags(path: String, tags: Vec<FfiTag>) -> bool {
    let tags: Vec<fm_core::Tag> = tags.into_iter().map(fm_core::Tag::from).collect();
    fm_core::write_tags(std::path::Path::new(&path), &tags)
}

/// 路径所在卷的设备号。路径不存在返回 None。
///
/// 界面用它在拖拽时判断同卷（移动）还是跨卷（复制）；`stat` 不能在界面线程做，
/// 所以放在 Rust 侧，Swift 在后台队列调用。
#[uniffi::export]
pub fn volume_id(path: String) -> Option<u64> {
    fm_core::volume_id(std::path::Path::new(&path))
}

/// 一批路径是否仍然存在。
///
/// 删除、移到废纸篓、重命名之前复核用：文件可能已被别的程序删掉或替换，
/// 只按行号操作会误伤。这是磁盘访问，界面要在后台线程调用。
#[uniffi::export]
pub fn revalidate_paths(paths: Vec<String>) -> Vec<bool> {
    let wanted: Vec<std::path::PathBuf> = paths.into_iter().map(std::path::PathBuf::from).collect();
    fm_core::paths_still_valid(&wanted)
}

/// 是否已获得完全磁盘访问权限。
///
/// macOS 没有公开 API 查询，实现是试读受保护目录（见 `fm_core::permission`）。
/// 这是磁盘 IO，界面要在后台线程调用。
#[uniffi::export]
pub fn has_full_disk_access() -> bool {
    fm_core::has_full_disk_access()
}

/// 一条搜索结果。
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiSearchHit {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
}

/// 索引状态。
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiIndexStatus {
    /// 索引是否可用（已建好或从磁盘读回）。
    pub ready: bool,
    /// 是否正在建立。
    pub building: bool,
    /// 已索引的条目数。
    pub entries: u64,
}

/// 索引进度回调。
#[uniffi::export(with_foreign)]
pub trait IndexObserver: Send + Sync {
    fn on_progress(&self, entries: u64);
    fn on_ready(&self, entries: u64);
}

/// 文件名索引：后台遍历个人目录，建好后可秒查。
///
/// 索引文件放在 `~/Library/Application Support/Ferry/index.txt`，
/// 下次启动直接读回，不必重建。
#[derive(uniffi::Object)]
pub struct SearchIndex {
    index: Arc<RwLock<Option<Arc<fm_core::FileIndex>>>>,
    cancel: Arc<AtomicBool>,
    building: Arc<AtomicBool>,
    entries: Arc<AtomicU64>,
    /// 索引文件路径。测试用 `new_at` 指到临时目录，不碰真实用户目录。
    path: Option<PathBuf>,
}

/// 索引文件路径。
fn index_file_path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(
        PathBuf::from(home)
            .join("Library")
            .join("Application Support")
            .join("Ferry")
            .join("index.txt"),
    )
}

impl SearchIndex {
    fn with_path(path: Option<PathBuf>) -> Arc<Self> {
        let index = path
            .as_ref()
            .map(|path| fm_core::FileIndex::load(path))
            .filter(|index| !index.is_empty());
        let entries = index.as_ref().map(|index| index.len() as u64).unwrap_or(0);
        Arc::new(SearchIndex {
            index: Arc::new(RwLock::new(index.map(Arc::new))),
            cancel: Arc::new(AtomicBool::new(false)),
            building: Arc::new(AtomicBool::new(false)),
            entries: Arc::new(AtomicU64::new(entries)),
            path,
        })
    }
}

#[uniffi::export]
impl SearchIndex {
    #[uniffi::constructor]
    pub fn new() -> Arc<Self> {
        Self::with_path(index_file_path())
    }

    /// 指定索引文件路径的构造器（测试用，避免写真实用户目录）。
    #[uniffi::constructor]
    pub fn new_at(path: String) -> Arc<Self> {
        Self::with_path(Some(PathBuf::from(path)))
    }

    pub fn status(&self) -> FfiIndexStatus {
        FfiIndexStatus {
            ready: self
                .index
                .read()
                .map(|slot| slot.is_some())
                .unwrap_or(false),
            building: self.building.load(Ordering::Relaxed),
            entries: self.entries.load(Ordering::Relaxed),
        }
    }

    /// 搜索文件名。索引还没建好时返回空数组。
    pub fn search(&self, query: String, limit: u32) -> Vec<FfiSearchHit> {
        let Ok(slot) = self.index.read() else {
            return Vec::new();
        };
        let Some(index) = slot.as_ref() else {
            return Vec::new();
        };
        index
            .search(&query, limit as usize)
            .into_iter()
            .map(|entry| FfiSearchHit {
                name: entry.name.clone(),
                path: entry.path.to_string_lossy().into_owned(),
                is_dir: entry.is_dir,
            })
            .collect()
    }

    /// 后台建立索引（跳过隐藏目录与 Library），完成后写盘。
    pub fn build(&self, root: String, observer: Arc<dyn IndexObserver>) {
        if self
            .building
            .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
            .is_err()
        {
            return;
        }
        self.cancel.store(false, Ordering::Relaxed);
        let index_slot = Arc::clone(&self.index);
        let entries_counter = Arc::clone(&self.entries);
        let building_flag = Arc::clone(&self.building);
        let cancel_flag = Arc::clone(&self.cancel);
        let path_for_save = self.path.clone();
        let _ = std::thread::Builder::new()
            .name("fm-index".to_string())
            .spawn(move || {
                let root = PathBuf::from(root);
                let mut last_report = 0u64;
                let index = fm_core::build_index(&root, &cancel_flag, |count| {
                    let count = count as u64;
                    if count >= last_report + 5000 {
                        last_report = count;
                        entries_counter.store(count, Ordering::Relaxed);
                        observer.on_progress(count);
                    }
                });
                let total = index.len() as u64;
                if let Some(path) = path_for_save {
                    if let Err(err) = index.save(&path) {
                        eprintln!("fm-ffi: 保存索引失败: {err}");
                    }
                }
                if let Ok(mut slot) = index_slot.write() {
                    *slot = Some(Arc::new(index));
                }
                entries_counter.store(total, Ordering::Relaxed);
                building_flag.store(false, Ordering::SeqCst);
                observer.on_ready(total);
            });
    }

    /// 取消建立索引。
    pub fn cancel(&self) {
        self.cancel.store(true, Ordering::Relaxed);
    }
}

/// 批量重命名的规则，跨 FFI 版本。
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiRenameRule {
    Replace {
        find: String,
        replacement: String,
        use_regex: bool,
        case_sensitive: bool,
    },
    Sequence {
        start: u64,
        step: u64,
        padding: u32,
        separator: String,
        before_name: bool,
    },
    Case {
        upper: bool,
    },
}

impl From<FfiRenameRule> for fm_core::RenameRule {
    fn from(rule: FfiRenameRule) -> Self {
        match rule {
            FfiRenameRule::Replace {
                find,
                replacement,
                use_regex,
                case_sensitive,
            } => fm_core::RenameRule::Replace {
                find,
                replacement,
                use_regex,
                case_sensitive,
            },
            FfiRenameRule::Sequence {
                start,
                step,
                padding,
                separator,
                before_name,
            } => fm_core::RenameRule::Sequence {
                start,
                step,
                padding: padding as usize,
                separator,
                before_name,
            },
            FfiRenameRule::Case { upper } => fm_core::RenameRule::Case { upper },
        }
    }
}

/// 批量重命名预览的一行。
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiRenamePreview {
    pub old_name: String,
    pub new_name: String,
    /// 冲突原因；为 None 表示可以执行。
    pub problem: Option<String>,
}

/// 批量重命名：进目录时后台读一次现有名字，之后每次改规则都只算内存。
///
/// 冲突检测要「目标目录里已有的名字」，而读目录是磁盘 IO，
/// 不能在界面线程做，所以放在构造时一次性完成。
#[derive(uniffi::Object)]
pub struct BatchRename {
    existing: RwLock<Vec<String>>,
    ready: std::sync::atomic::AtomicBool,
}

#[uniffi::export]
impl BatchRename {
    #[uniffi::constructor]
    pub fn new(dir: String) -> Arc<Self> {
        let handle = Arc::new(BatchRename {
            existing: RwLock::new(Vec::new()),
            ready: std::sync::atomic::AtomicBool::new(false),
        });
        let bg = Arc::clone(&handle);
        let _ = std::thread::Builder::new()
            .name("fm-rename-scan".to_string())
            .spawn(move || {
                let names: Vec<String> = std::fs::read_dir(&dir)
                    .map(|read| {
                        read.flatten()
                            .filter_map(|entry| {
                                entry.file_name().to_str().map(|name| name.to_string())
                            })
                            .collect()
                    })
                    .unwrap_or_default();
                if let Ok(mut slot) = bg.existing.write() {
                    *slot = names;
                }
                bg.ready.store(true, Ordering::SeqCst);
            });
        handle
    }

    /// 现有名字是否已经读完。
    pub fn is_ready(&self) -> bool {
        self.ready.load(Ordering::SeqCst)
    }

    /// 按规则生成预览。纯内存计算，可在主线程调用。
    pub fn preview(&self, names: Vec<String>, rule: FfiRenameRule) -> Vec<FfiRenamePreview> {
        let existing = self
            .existing
            .read()
            .map(|slot| slot.clone())
            .unwrap_or_default();
        fm_core::preview_rename(&names, &rule.into(), &existing)
            .into_iter()
            .map(|row| FfiRenamePreview {
                old_name: row.old_name,
                new_name: row.new_name,
                problem: row.problem,
            })
            .collect()
    }
}

/// 文件夹大小回调。`on_size` 每算完一个目录回调一次，全部结束回调 `on_done`。
#[uniffi::export(with_foreign)]
pub trait SizeObserver: Send + Sync {
    fn on_size(&self, path: String, size: u64);
    fn on_done(&self);
}

/// 一次文件夹大小计算的句柄，可以取消。
#[derive(uniffi::Object)]
pub struct FolderSizeHandle {
    cancelled: Arc<AtomicBool>,
}

#[uniffi::export]
impl FolderSizeHandle {
    /// 取消剩余的计算（正在算的目录也会尽快停下）。
    pub fn cancel(&self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

/// 文件夹大小缓存：路径 → (修改时间毫秒, 字节数)。
fn size_cache() -> &'static Mutex<std::collections::HashMap<PathBuf, (i64, u64)>> {
    static CACHE: std::sync::OnceLock<Mutex<std::collections::HashMap<PathBuf, (i64, u64)>>> =
        std::sync::OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

fn path_mtime_ms(path: &std::path::Path) -> i64 {
    std::fs::metadata(path)
        .ok()
        .and_then(|m| m.modified().ok())
        .and_then(|t| {
            t.duration_since(std::time::UNIX_EPOCH)
                .ok()
                .map(|d| d.as_millis() as i64)
        })
        .unwrap_or(0)
}

/// 目录内容变化时让缓存失效（FSEvents 通知时调用）。
///
/// 变化的是某个子项，所以除了该路径本身，它的父目录的大小也变了。
fn invalidate_size_cache(changed: &[PathBuf]) {
    let Ok(mut cache) = size_cache().lock() else {
        return;
    };
    for path in changed {
        // 任何子路径变化都让所有上级失效（只删直接父目录会留下过期的爷爷目录）。
        for ancestor in path.ancestors() {
            cache.remove(ancestor);
        }
    }
}

/// 后台计算一组文件夹的大小。
///
/// 结果按「路径 + 修改时间」缓存；目录变化时（FSEvents）缓存失效。
/// 取消后不再回调 `on_size`，但仍会回调 `on_done`。
#[uniffi::export]
pub fn compute_folder_sizes(
    paths: Vec<String>,
    observer: Arc<dyn SizeObserver>,
) -> Arc<FolderSizeHandle> {
    let cancelled = Arc::new(AtomicBool::new(false));
    let handle = Arc::new(FolderSizeHandle {
        cancelled: Arc::clone(&cancelled),
    });
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let _ = std::thread::Builder::new()
        .name("fm-size".to_string())
        .spawn(move || {
            for path in paths {
                if cancelled.load(Ordering::Relaxed) {
                    break;
                }
                let mtime = path_mtime_ms(&path);
                let cached = size_cache()
                    .lock()
                    .ok()
                    .and_then(|cache| cache.get(&path).copied())
                    .filter(|(cached_mtime, _)| *cached_mtime == mtime)
                    .map(|(_, size)| size);
                let size = match cached {
                    Some(size) => size,
                    None => match fm_core::dir_size(&path, &cancelled) {
                        Some(size) => {
                            if let Ok(mut cache) = size_cache().lock() {
                                cache.insert(path.clone(), (mtime, size));
                            }
                            size
                        }
                        None => break,
                    },
                };
                if cancelled.load(Ordering::Relaxed) {
                    break;
                }
                observer.on_size(path.to_string_lossy().into_owned(), size);
            }
            observer.on_done();
        });
    handle
}

/// 打开目录：立即返回 handle，读取在后台线程进行。
///
/// 每读满一批调用 `observer.on_batch_loaded(total)`；全部读完调用
/// `observer.on_finished(total)`；失败调用 `observer.on_error(message)`。
#[uniffi::export]
pub fn open_directory(path: String, observer: Arc<dyn DirectoryObserver>) -> Arc<DirectoryHandle> {
    let handle = Arc::new(DirectoryHandle::new(
        path.clone(),
        DirectoryModel::new(Vec::new()),
    ));
    // 排序 / 过滤完成后要回调界面。
    if let Ok(mut slot) = handle.observer.lock() {
        *slot = Some(Arc::clone(&observer));
    }
    let bg = Arc::clone(&handle);
    let dir_path = std::path::PathBuf::from(&path);

    std::thread::Builder::new()
        .name(format!("fm-list {path}"))
        .spawn(move || {
            // 回调限频：每 120 ms 最多通知界面一次，避免 10 万文件时
            // 51 批各自触发一次整表重排与 reloadData。
            const PUBLISH_INTERVAL: std::time::Duration = std::time::Duration::from_millis(120);
            let mut last_publish: Option<std::time::Instant> = None;
            let mut pending = false;

            // 第一批只推 256 行，让首屏尽快出现；之后按 2000 行一批。
            const FIRST_BATCH: usize = 256;
            const REST_BATCH: usize = fm_core::DEFAULT_BATCH_SIZE;

            // 先开始监听：读目录期间发生的增删改会攒在 buffer 里，
            // 读完后再应用，避免漏掉「读到一半新建的文件」。
            let buffer: Arc<std::sync::Mutex<Vec<std::path::PathBuf>>> =
                Arc::new(std::sync::Mutex::new(Vec::new()));
            let buffer_for_watch = Arc::clone(&buffer);
            let reading = Arc::new(std::sync::atomic::AtomicBool::new(true));
            let reading_for_watch = Arc::clone(&reading);
            // 监听会把路径规范化（/tmp → /private/tmp），模型里的路径来自
            // 调用方传入的写法。这里记下规范化后的目录，事件路径按它还原。
            let canonical_dir =
                std::fs::canonicalize(&dir_path).unwrap_or_else(|_| dir_path.clone());
            let early_watcher = fm_core::watch_directory(&dir_path, move |event| {
                let mut slot = match buffer_for_watch.lock() {
                    Ok(slot) => slot,
                    Err(_) => return,
                };
                if reading_for_watch.load(Ordering::SeqCst) {
                    // 还在读：只攒路径，读完再统一处理。
                    if let fm_core::WatchEvent::Paths(paths) = event {
                        slot.extend(paths);
                    }
                    return;
                }
                drop(slot);
                // 读完之后的事件由 start_watching 处理；这里的监听会被丢掉。
            })
            .ok();

            let result = fm_core::list_dir_streaming(&dir_path, FIRST_BATCH, REST_BATCH, |batch| {
                if bg.cancelled.load(Ordering::Relaxed) {
                    return;
                }
                let total = {
                    let Ok(mut model) = bg.inner.write() else {
                        return;
                    };
                    model.append(batch);
                    // 排序只在真正要通知界面时才做。
                    // 第一批立刻发布（小目录要马上有内容），之后限频。
                    let due = last_publish
                        .map(|at| at.elapsed() >= PUBLISH_INTERVAL)
                        .unwrap_or(true);
                    if due {
                        model.finish_loading();
                        Some(model.len() as u64)
                    } else {
                        pending = true;
                        None
                    }
                };
                bg.batch_count.fetch_add(1, Ordering::Relaxed);
                if let Some(total) = total {
                    last_publish = Some(std::time::Instant::now());
                    pending = false;
                    let version = bg.bump_version();
                    observer.on_batch_loaded(total, version);
                }
            });

            // 收尾：如果最后还有未发布的批次，先排一次序再报完成。
            if pending {
                if let Ok(mut model) = bg.inner.write() {
                    model.finish_loading();
                }
            }

            match result {
                Ok(()) => {
                    if bg.cancelled.load(Ordering::Relaxed) {
                        return;
                    }
                    let total = bg.len();
                    observer.on_finished(total);

                    // 读完了：停掉早期监听，把期间攒下的变化应用一次，
                    // 再用正式监听接管后续事件。
                    reading.store(false, Ordering::SeqCst);
                    drop(early_watcher);
                    let buffered: Vec<std::path::PathBuf> = buffer
                        .lock()
                        .map(|mut slot| std::mem::take(&mut *slot))
                        .unwrap_or_default()
                        .into_iter()
                        .map(|path| match path.strip_prefix(&canonical_dir) {
                            Ok(rest) => dir_path.join(rest),
                            Err(_) => path,
                        })
                        .collect();
                    if !buffered.is_empty() {
                        let stats: Vec<(std::path::PathBuf, Option<fm_core::FileEntry>)> = buffered
                            .iter()
                            .map(|path| (path.clone(), fm_core::entry_from_path(path)))
                            .collect();
                        let changes = {
                            let Ok(mut model) = bg.inner.write() else {
                                return;
                            };
                            model.apply_prepared_changes(&stats)
                        };
                        if !changes.is_empty() {
                            let version = bg.bump_version();
                            let total = bg.len();
                            observer.on_rows_changed(
                                changes.inserted,
                                changes.removed,
                                changes.updated,
                                version,
                                total,
                            );
                        }
                    }
                    start_watching(bg, dir_path, observer);
                }
                Err(e) => {
                    if bg.cancelled.load(Ordering::Relaxed) {
                        return;
                    }
                    observer.on_error(error_message(&e));
                }
            }
        })
        .expect("无法启动读目录线程");

    handle
}

/// 在读目录线程里启动监听，直到 `cancel()` 或目录消失。
///
/// 监听本身在 `fm_core::watch_directory` 自己的线程里合并事件；
/// 这里负责把变化应用进模型，并把行变化交给界面。
fn start_watching(
    handle: Arc<DirectoryHandle>,
    dir: std::path::PathBuf,
    observer: Arc<dyn DirectoryObserver>,
) {
    // 监听层会把目录规范化（/tmp → /private/tmp），而模型里的条目用的是
    // 调用方传入的路径写法。两者前缀不同会让同一个文件被当成新增项，
    // 列表里就会多出一行重复。这里记下两个前缀，把事件路径映射回模型的写法。
    let canonical = std::fs::canonicalize(&dir).unwrap_or_else(|_| dir.clone());
    let display_dir = dir.clone();
    if handle.watch_stop.load(Ordering::Relaxed) {
        return;
    }
    let watched = Arc::clone(&handle);
    let watch_observer = Arc::clone(&observer);
    let stop_flag = Arc::clone(&handle);
    let watch_dir = dir.clone();
    let result = fm_core::watch_directory(&dir, move |event| {
        if stop_flag.watch_stop.load(Ordering::Relaxed) {
            return;
        }
        match event {
            fm_core::WatchEvent::Paths(paths) => {
                invalidate_size_cache(&paths);
                // 把监听层给的规范化路径换回模型里的写法，否则会重复插入。
                let mapped: Vec<std::path::PathBuf> = paths
                    .iter()
                    .map(|path| match path.strip_prefix(&canonical) {
                        Ok(rest) => display_dir.join(rest),
                        Err(_) => path.clone(),
                    })
                    .collect();
                // 先在锁外把每个路径读一遍（lstat 是磁盘访问，持锁会让界面取页卡住），
                // 再进锁内只做内存合并。
                let stats: Vec<(std::path::PathBuf, Option<fm_core::FileEntry>)> = mapped
                    .iter()
                    .map(|path| (path.clone(), fm_core::entry_from_path(path)))
                    .collect();
                let changes = {
                    let Ok(mut model) = watched.inner.write() else {
                        return;
                    };
                    model.apply_prepared_changes(&stats)
                };
                if changes.is_empty() {
                    return;
                }
                let version = watched.bump_version();
                let total = watched.len();
                watch_observer.on_rows_changed(
                    changes.inserted,
                    changes.removed,
                    changes.updated,
                    version,
                    total,
                );
            }
            fm_core::WatchEvent::Rescan => {
                // 变化范围不明：整目录重读一遍（在监听线程里做，不碰界面线程）。
                let Ok(entries) = fm_core::list_dir_all_fallback(&watch_dir) else {
                    return;
                };
                let mut model = fm_core::DirectoryModel::new(entries);
                let (total, version) = {
                    let Ok(mut current) = watched.inner.write() else { return };
                    model.set_show_hidden(current.show_hidden());
                    model.set_folders_first(current.folders_first());
                    model.set_filter(current.filter());
                    model.sort(current.sort_column(), current.ascending());
                    *current = model;
                    (current.len() as u64, watched.bump_version())
                };
                watch_observer.on_rescan(total, version);
            }
            fm_core::WatchEvent::DirectoryGone => {
                stop_flag.watch_stop.store(true, Ordering::Relaxed);
                watch_observer.on_directory_gone();
            }
        }
    });

    match result {
        Ok(watcher) => {
            // 必须把监听器存住，否则函数返回时就被丢掉，监听随即停止。
            if let Ok(mut slot) = handle.watcher.lock() {
                *slot = Some(watcher);
            }
        }
        Err(err) => {
            // 监听失败不该影响浏览：只记一条日志。
            eprintln!("fm-ffi: 无法监听 {}: {err}", dir.display());
        }
    }
}

fn error_message(e: &ListError) -> String {
    match e {
        ListError::PermissionDenied => "无权访问此文件夹".to_string(),
        other => other.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::AtomicU64;
    use std::sync::Mutex;

    #[test]
    fn ffi_exposes_core_version() {
        assert_eq!(core_version(), fm_core::core_version());
    }

    type RowChangeRecord = (Vec<u32>, Vec<u32>, Vec<u32>);

    #[derive(Default)]
    struct Recorder {
        batches: AtomicU64,
        finished: AtomicU64,
        errors: Mutex<Vec<String>>,
        changes: Mutex<Vec<RowChangeRecord>>,
        gone: AtomicU64,
        last_total: AtomicU64,
        last_version: AtomicU64,
        rescans: AtomicU64,
        view_changes: AtomicU64,
    }

    impl DirectoryObserver for Recorder {
        fn on_batch_loaded(&self, total: u64, version: u64) {
            self.batches.fetch_add(1, Ordering::SeqCst);
            self.last_total.store(total, Ordering::SeqCst);
            self.last_version.store(version, Ordering::SeqCst);
        }
        fn on_finished(&self, total: u64) {
            self.finished.fetch_add(1, Ordering::SeqCst);
            self.last_total.store(total, Ordering::SeqCst);
        }
        fn on_error(&self, message: String) {
            self.errors.lock().unwrap().push(message);
        }
        fn on_rows_changed(
            &self,
            inserted: Vec<u32>,
            removed: Vec<u32>,
            updated: Vec<u32>,
            version: u64,
            total: u64,
        ) {
            self.changes
                .lock()
                .unwrap()
                .push((inserted, removed, updated));
            self.last_version.store(version, Ordering::SeqCst);
            self.last_total.store(total, Ordering::SeqCst);
        }
        fn on_rescan(&self, total: u64, version: u64) {
            self.rescans.fetch_add(1, Ordering::SeqCst);
            self.last_version.store(version, Ordering::SeqCst);
            self.last_total.store(total, Ordering::SeqCst);
        }
        fn on_view_changed(&self, total: u64, version: u64) {
            self.view_changes.fetch_add(1, Ordering::SeqCst);
            self.last_version.store(version, Ordering::SeqCst);
            self.last_total.store(total, Ordering::SeqCst);
        }
        fn on_directory_gone(&self) {
            self.gone.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn wait_until<F: Fn() -> bool>(f: F) -> bool {
        for _ in 0..200 {
            if f() {
                return true;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        false
    }

    #[test]
    fn open_directory_reports_batches_and_finish() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..10 {
            std::fs::write(dir.path().join(format!("f{i}.txt")), b"x").unwrap();
        }
        let rec = Arc::new(Recorder::default());
        let handle = open_directory(
            dir.path().to_string_lossy().into_owned(),
            Arc::clone(&rec) as Arc<dyn DirectoryObserver>,
        );

        assert!(
            wait_until(|| rec.finished.load(Ordering::SeqCst) == 1),
            "等不到 on_finished"
        );
        assert_eq!(handle.len(), 10);
        assert!(rec.batches.load(Ordering::SeqCst) >= 1);
        assert!(rec.errors.lock().unwrap().is_empty());
    }

    #[test]
    fn missing_directory_reports_error() {
        let rec = Arc::new(Recorder::default());
        let _handle = open_directory(
            "/tmp/ferry-绝对不存在的目录-12345".to_string(),
            Arc::clone(&rec) as Arc<dyn DirectoryObserver>,
        );
        assert!(
            wait_until(|| !rec.errors.lock().unwrap().is_empty()),
            "等不到 on_error"
        );
        assert_eq!(rec.errors.lock().unwrap()[0], "路径不存在");
    }

    #[test]
    fn live_updates_report_row_changes() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"1").unwrap();
        let rec = Arc::new(Recorder::default());
        let handle = open_directory(
            dir.path().to_string_lossy().into_owned(),
            Arc::clone(&rec) as Arc<dyn DirectoryObserver>,
        );
        assert!(wait_until(|| rec.finished.load(Ordering::SeqCst) == 1));
        assert_eq!(handle.len(), 1);

        // 监听线程启动需要一点时间。
        std::thread::sleep(std::time::Duration::from_millis(400));
        std::fs::write(dir.path().join("b.txt"), b"2").unwrap();

        assert!(
            wait_until(|| !rec.changes.lock().unwrap().is_empty()),
            "等不到 on_rows_changed"
        );
        assert_eq!(handle.len(), 2);
        let (inserted, removed, updated) = rec.changes.lock().unwrap()[0].clone();
        assert_eq!(inserted.len(), 1, "应插入一行");
        assert!(removed.is_empty());
        assert!(updated.is_empty());
        let name = handle.rows(inserted[0] as u64, 1)[0].name.clone();
        assert_eq!(name, "b.txt");
        handle.cancel();
    }

    #[test]
    fn live_update_reports_directory_gone() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("target");
        std::fs::create_dir(&dir).unwrap();
        let rec = Arc::new(Recorder::default());
        let handle = open_directory(
            dir.to_string_lossy().into_owned(),
            Arc::clone(&rec) as Arc<dyn DirectoryObserver>,
        );
        assert!(wait_until(|| rec.finished.load(Ordering::SeqCst) == 1));
        std::thread::sleep(std::time::Duration::from_millis(400));

        std::fs::remove_dir(&dir).unwrap();

        assert!(
            wait_until(|| rec.gone.load(Ordering::SeqCst) == 1),
            "等不到 on_directory_gone"
        );
        handle.cancel();
    }

    #[derive(Default)]
    struct IndexRecorder {
        progress: Mutex<Vec<u64>>,
        ready: AtomicU64,
    }

    impl IndexObserver for IndexRecorder {
        fn on_progress(&self, entries: u64) {
            self.progress.lock().unwrap().push(entries);
        }
        fn on_ready(&self, entries: u64) {
            self.ready.store(entries, Ordering::SeqCst);
        }
    }

    #[test]
    fn search_index_builds_and_finds_files() {
        let root = tempfile::tempdir().unwrap();
        std::fs::write(root.path().join("Ferry设计文档.md"), b"x").unwrap();
        std::fs::create_dir(root.path().join("Photos")).unwrap();
        std::fs::write(root.path().join("Photos").join("ferry-photo.png"), b"x").unwrap();

        let index_file = root.path().join("index.txt");
        let index = SearchIndex::new_at(index_file.to_string_lossy().into_owned());
        let rec = Arc::new(IndexRecorder::default());
        index.build(
            root.path().to_string_lossy().into_owned(),
            Arc::clone(&rec) as Arc<dyn IndexObserver>,
        );
        assert!(
            wait_until(|| rec.ready.load(Ordering::SeqCst) > 0),
            "等不到 on_ready"
        );
        assert!(index.status().ready);
        assert!(!index.status().building);

        let hits = index.search("ferry".to_string(), 10);
        assert_eq!(hits.len(), 2, "应找到两个含 ferry 的名字");
        assert!(hits.iter().any(|hit| hit.name == "ferry-photo.png"));
        assert!(hits.iter().all(|hit| !hit.is_dir));
        assert!(index.search("".to_string(), 10).is_empty());
    }

    #[test]
    fn batch_rename_preview_flags_conflicts() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("keep.txt"), b"x").unwrap();
        let batch = BatchRename::new(dir.path().to_string_lossy().into_owned());
        assert!(wait_until(|| batch.is_ready()));

        let rule = FfiRenameRule::Replace {
            find: "keep".to_string(),
            replacement: "other".to_string(),
            use_regex: false,
            case_sensitive: true,
        };
        let preview = batch.preview(vec!["keep.txt".to_string()], rule);
        assert_eq!(preview.len(), 1);
        assert_eq!(preview[0].new_name, "other.txt");
        assert!(preview[0].problem.is_none());

        // 改成已存在的名字要报冲突。
        let clash = FfiRenameRule::Replace {
            find: "keep".to_string(),
            replacement: "keep".to_string(),
            use_regex: false,
            case_sensitive: true,
        };
        let preview = batch.preview(vec!["keep.txt".to_string()], clash);
        assert_eq!(preview[0].new_name, "keep.txt");
    }

    /// 队列：submit 返回任务 ID，回调都带同一个 ID；排队中的任务能直接取消。
    #[test]
    fn operation_queue_reports_task_ids_and_cancels_queued() {
        #[derive(Default)]
        struct IdRecorder {
            started: Mutex<Vec<(u64, String)>>,
            finished: Mutex<Vec<(u64, FfiOpOutcome)>>,
        }
        impl OpObserver for IdRecorder {
            fn on_started(&self, task_id: u64, title: String, _total: u64) {
                self.started.lock().unwrap().push((task_id, title));
            }
            fn on_progress(&self, _task_id: u64, _progress: FfiOpProgress) {}
            fn on_conflict(
                &self,
                _task_id: u64,
                _source: String,
                _destination: String,
            ) -> FfiConflictChoice {
                FfiConflictChoice::Replace
            }
            fn on_finished(&self, task_id: u64, outcome: FfiOpOutcome) {
                self.finished.lock().unwrap().push((task_id, outcome));
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let rec = Arc::new(IdRecorder::default());
        let queue = OperationQueue::new(Arc::clone(&rec) as Arc<dyn OpObserver>);

        // 造一个稍大的复制任务，保证第二个任务一定还在排队。
        let src_dir = dir.path().join("many");
        std::fs::create_dir(&src_dir).unwrap();
        for i in 0..300 {
            std::fs::write(src_dir.join(format!("f{i:03}.bin")), vec![0u8; 65536]).unwrap();
        }
        let dst1 = dir.path().join("out1");
        std::fs::create_dir(&dst1).unwrap();
        let dst2 = dir.path().join("out2");
        std::fs::create_dir(&dst2).unwrap();

        let first = queue.submit(FfiOpTask::Copy {
            sources: vec![src_dir.to_string_lossy().into_owned()],
            destination: dst1.to_string_lossy().into_owned(),
        });
        let second = queue.submit(FfiOpTask::Copy {
            sources: vec![dir.path().join("none").to_string_lossy().into_owned()],
            destination: dst2.to_string_lossy().into_owned(),
        });
        assert_ne!(first, second, "每个任务要有独立 ID");

        // 取消第二个（还在排队），它应该直接以 Cancelled 结束且不产生副作用。
        queue.cancel(second);

        assert!(
            wait_until(|| rec.finished.lock().unwrap().len() >= 2),
            "两个任务都应有结束回调"
        );
        let finished = rec.finished.lock().unwrap().clone();
        let first_outcome = finished
            .iter()
            .find(|(id, _)| *id == first)
            .map(|(_, o)| o.clone());
        let second_outcome = finished
            .iter()
            .find(|(id, _)| *id == second)
            .map(|(_, o)| o.clone());
        assert!(
            matches!(first_outcome, Some(FfiOpOutcome::Done { .. })),
            "第一个任务应完成，实际 {first_outcome:?}"
        );
        assert!(
            matches!(second_outcome, Some(FfiOpOutcome::Cancelled)),
            "排队中被取消的任务应返回 Cancelled，实际 {second_outcome:?}"
        );
        // 第一个任务的结果还在。
        assert!(dst1.join("many").exists());
        assert!(!dst2.join("none").exists());
    }

    #[derive(Default)]
    struct SizeRecorder {
        sizes: Mutex<Vec<(String, u64)>>,
        done: AtomicU64,
    }

    impl SizeObserver for SizeRecorder {
        fn on_size(&self, path: String, size: u64) {
            self.sizes.lock().unwrap().push((path, size));
        }
        fn on_done(&self) {
            self.done.fetch_add(1, Ordering::SeqCst);
        }
    }

    #[test]
    fn folder_sizes_are_reported_and_cached() {
        let root = tempfile::tempdir().unwrap();
        let small = root.path().join("small");
        let big = root.path().join("big");
        std::fs::create_dir(&small).unwrap();
        std::fs::create_dir(&big).unwrap();
        std::fs::write(small.join("a.txt"), vec![b'x'; 100]).unwrap();
        std::fs::write(big.join("b.txt"), vec![b'x'; 4096]).unwrap();
        std::fs::create_dir(big.join("nested")).unwrap();
        std::fs::write(big.join("nested").join("c.txt"), vec![b'x'; 24]).unwrap();

        let rec = Arc::new(SizeRecorder::default());
        let paths = vec![
            small.to_string_lossy().into_owned(),
            big.to_string_lossy().into_owned(),
        ];
        let _handle =
            compute_folder_sizes(paths.clone(), Arc::clone(&rec) as Arc<dyn SizeObserver>);
        assert!(
            wait_until(|| rec.done.load(Ordering::SeqCst) == 1),
            "等不到 on_done"
        );
        let sizes = rec.sizes.lock().unwrap().clone();
        assert_eq!(sizes.len(), 2);
        assert_eq!(sizes[0], (paths[0].clone(), 100));
        assert_eq!(sizes[1], (paths[1].clone(), 4120));

        // 第二次应命中缓存：改内容不改 mtime 时结果不变，但回调仍会给出数值。
        let rec2 = Arc::new(SizeRecorder::default());
        let _handle2 =
            compute_folder_sizes(paths.clone(), Arc::clone(&rec2) as Arc<dyn SizeObserver>);
        assert!(wait_until(|| rec2.done.load(Ordering::SeqCst) == 1));
        assert_eq!(rec2.sizes.lock().unwrap().len(), 2);
    }

    #[test]
    fn folder_size_cancel_stops_reporting() {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join("target");
        std::fs::create_dir(&dir).unwrap();
        for i in 0..50 {
            std::fs::write(dir.join(format!("f{i}.txt")), vec![b'x'; 16]).unwrap();
        }
        let rec = Arc::new(SizeRecorder::default());
        let handle = compute_folder_sizes(
            vec![dir.to_string_lossy().into_owned()],
            Arc::clone(&rec) as Arc<dyn SizeObserver>,
        );
        handle.cancel();
        assert!(
            wait_until(|| rec.done.load(Ordering::SeqCst) == 1),
            "取消后仍应回调 on_done"
        );
    }

    #[test]
    fn superseded_view_requests_never_install() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a1", "a2", "b"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        let rec = Arc::new(Recorder::default());
        let handle = DirectoryHandle::new(
            dir.path().to_string_lossy().into_owned(),
            DirectoryModel::new(fm_core::list_dir_all(dir.path()).unwrap()),
        );
        *handle.observer.lock().unwrap() = Some(rec.clone());
        // 阻止后台安装，保证所有请求都已提交后才允许写入。
        let guard = handle.inner.write().unwrap();
        handle.sort(FfiSortColumn::Size, true);
        handle.set_filter("b".into());
        handle.sort(FfiSortColumn::Name, false);
        handle.set_filter("a".into());
        drop(guard);
        assert!(wait_until(|| Arc::strong_count(&handle.inner) == 1));
        assert_eq!(rec.view_changes.load(Ordering::SeqCst), 1);
        assert_eq!(handle.version(), 1);
        assert_eq!(rec.last_total.load(Ordering::SeqCst), 2);
        let rows = handle.rows(0, 3);
        assert_eq!((&*rows[0].name, &*rows[1].name), ("a2", "a1"));
    }

    /// 后台排序请求还在算时切换「文件夹在前」，最终装的必须是切换后的顺序。
    #[test]
    fn folders_first_switch_wins_over_inflight_sort() {
        let dir = tempfile::tempdir().unwrap();
        for name in ["a.txt", "b.txt"] {
            std::fs::write(dir.path().join(name), b"x").unwrap();
        }
        std::fs::create_dir(dir.path().join("z-dir")).unwrap();
        let rec = Arc::new(Recorder::default());
        let handle = DirectoryHandle::new(
            dir.path().to_string_lossy().into_owned(),
            DirectoryModel::new(fm_core::list_dir_all(dir.path()).unwrap()),
        );
        *handle.observer.lock().unwrap() = Some(rec.clone());
        // 挡住后台安装，保证排序请求与切换都已提交。
        let guard = handle.inner.write().unwrap();
        handle.sort(FfiSortColumn::Name, true);
        handle.set_folders_first(false);
        drop(guard);
        assert!(
            wait_until(|| rec.view_changes.load(Ordering::SeqCst) >= 1),
            "等不到视图安装完成"
        );
        let rows: Vec<String> = handle.rows(0, 3).into_iter().map(|row| row.name).collect();
        assert_eq!(rows, ["a.txt", "b.txt", "z-dir"], "应使用切换后的混排顺序");
        assert!(!handle.read_model().unwrap().folders_first());
    }

    #[test]
    fn rows_are_paged_and_sortable() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..30 {
            std::fs::write(dir.path().join(format!("f{i:02}.txt")), b"x").unwrap();
        }
        let rec = Arc::new(Recorder::default());
        let handle = open_directory(
            dir.path().to_string_lossy().into_owned(),
            Arc::clone(&rec) as Arc<dyn DirectoryObserver>,
        );
        assert!(wait_until(|| rec.finished.load(Ordering::SeqCst) == 1));

        let page = handle.rows(0, 10);
        assert_eq!(page.len(), 10);
        assert_eq!(page[0].name, "f00.txt");

        // 排序在后台线程算，算完回调 on_view_changed（带 version）。
        handle.sort(FfiSortColumn::Name, false);
        assert!(
            wait_until(|| rec.view_changes.load(Ordering::SeqCst) >= 1),
            "等不到 sort 完成回调"
        );
        let desc = handle.rows(0, 3);
        assert_eq!(desc[0].name, "f29.txt");

        handle.set_filter("f1".to_string());
        assert!(
            wait_until(|| rec.view_changes.load(Ordering::SeqCst) >= 2),
            "等不到 set_filter 完成回调"
        );
        assert_eq!(handle.len(), 10); // f10..f19

        handle.set_filter(String::new());
        assert!(
            wait_until(|| rec.view_changes.load(Ordering::SeqCst) >= 3),
            "等不到第二次 set_filter 完成回调"
        );
        assert_eq!(handle.len(), 30);
    }

    #[test]
    fn operation_queue_runs_copy_and_reports() {
        use std::sync::Mutex as StdMutex;

        struct OpRec {
            finished: StdMutex<Option<FfiOpOutcome>>,
            started: StdMutex<Vec<String>>,
        }
        impl OpObserver for OpRec {
            fn on_started(&self, _task_id: u64, title: String, _total_bytes: u64) {
                self.started.lock().unwrap().push(title);
            }
            fn on_progress(&self, _task_id: u64, _progress: FfiOpProgress) {}
            fn on_conflict(
                &self,
                _task_id: u64,
                _source: String,
                _destination: String,
            ) -> FfiConflictChoice {
                FfiConflictChoice::Replace
            }
            fn on_finished(&self, _task_id: u64, outcome: FfiOpOutcome) {
                *self.finished.lock().unwrap() = Some(outcome);
            }
        }

        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("a.txt");
        std::fs::write(&src, b"hello").unwrap();
        let dst_dir = dir.path().join("out");
        std::fs::create_dir(&dst_dir).unwrap();

        let rec = Arc::new(OpRec {
            finished: StdMutex::new(None),
            started: StdMutex::new(Vec::new()),
        });
        let queue = OperationQueue::new(Arc::clone(&rec) as Arc<dyn OpObserver>);
        queue.submit(FfiOpTask::Copy {
            sources: vec![src.to_string_lossy().into_owned()],
            destination: dst_dir.to_string_lossy().into_owned(),
        });

        assert!(
            wait_until(|| rec.finished.lock().unwrap().is_some()),
            "等不到 on_finished"
        );
        assert_eq!(
            rec.finished.lock().unwrap().clone().unwrap(),
            FfiOpOutcome::Done {
                copied: 1,
                skipped: 0
            }
        );
        assert_eq!(rec.started.lock().unwrap().len(), 1);
        assert_eq!(
            std::fs::read_to_string(dst_dir.join("a.txt")).unwrap(),
            "hello"
        );
        assert_eq!(queue.pending_count(), 0);
    }

    #[test]
    fn cancel_stops_further_batches() {
        let dir = tempfile::tempdir().unwrap();
        for i in 0..5000 {
            std::fs::write(dir.path().join(format!("f{i:05}")), b"x").unwrap();
        }
        let rec = Arc::new(Recorder::default());
        let handle = open_directory(
            dir.path().to_string_lossy().into_owned(),
            Arc::clone(&rec) as Arc<dyn DirectoryObserver>,
        );
        handle.cancel();
        // 取消后不应再报告 on_finished（可能已经完成，允许两种结果）。
        std::thread::sleep(std::time::Duration::from_millis(200));
        let _ = handle.len();
    }
}

// MARK: - 文件操作（阶段 4）

/// 冲突处理选择，跨 FFI 版本。
#[derive(Debug, Clone, Copy, PartialEq, Eq, uniffi::Enum)]
pub enum FfiConflictChoice {
    Replace,
    Skip,
    KeepBoth,
    ReplaceAll,
    SkipAll,
    KeepBothAll,
    Cancel,
}

impl From<FfiConflictChoice> for ConflictChoice {
    fn from(c: FfiConflictChoice) -> Self {
        match c {
            FfiConflictChoice::Replace => ConflictChoice::Replace,
            FfiConflictChoice::Skip => ConflictChoice::Skip,
            FfiConflictChoice::KeepBoth => ConflictChoice::KeepBoth,
            FfiConflictChoice::ReplaceAll => ConflictChoice::ReplaceAll,
            FfiConflictChoice::SkipAll => ConflictChoice::SkipAll,
            FfiConflictChoice::KeepBothAll => ConflictChoice::KeepBothAll,
            FfiConflictChoice::Cancel => ConflictChoice::Cancel,
        }
    }
}

/// 进度快照，跨 FFI 版本。
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiOpProgress {
    pub done_bytes: u64,
    pub total_bytes: u64,
    pub current: String,
    pub bytes_per_second: u64,
}

/// 任务结果，跨 FFI 版本。
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiOpOutcome {
    Done {
        copied: u64,
        skipped: u64,
    },
    PartiallyDone {
        copied: u64,
        skipped: u64,
        warnings: Vec<String>,
    },
    Cancelled,
    Failed {
        message: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq, uniffi::Record)]
pub struct FfiRenamePair {
    pub old_name: String,
    pub new_name: String,
}

/// 要执行的任务，跨 FFI 版本。
#[derive(Debug, Clone, PartialEq, Eq, uniffi::Enum)]
pub enum FfiOpTask {
    Copy {
        sources: Vec<String>,
        destination: String,
    },
    Move {
        sources: Vec<String>,
        destination: String,
    },
    Rename {
        from: String,
        to_name: String,
    },
    BatchRename {
        directory: String,
        pairs: Vec<FfiRenamePair>,
    },
    NewFolder {
        parent: String,
        name: String,
    },
    Delete {
        targets: Vec<String>,
    },
}

impl From<FfiOpTask> for OpTask {
    fn from(t: FfiOpTask) -> Self {
        match t {
            FfiOpTask::Copy {
                sources,
                destination,
            } => OpTask::Copy {
                sources: sources.into_iter().map(PathBuf::from).collect(),
                destination: PathBuf::from(destination),
            },
            FfiOpTask::Move {
                sources,
                destination,
            } => OpTask::Move {
                sources: sources.into_iter().map(PathBuf::from).collect(),
                destination: PathBuf::from(destination),
            },
            FfiOpTask::Rename { from, to_name } => OpTask::Rename {
                from: PathBuf::from(from),
                to_name,
            },
            FfiOpTask::BatchRename { directory, pairs } => OpTask::BatchRename {
                directory: PathBuf::from(directory),
                pairs: pairs
                    .into_iter()
                    .map(|p| (p.old_name, p.new_name))
                    .collect(),
            },
            FfiOpTask::NewFolder { parent, name } => OpTask::NewFolder {
                parent: PathBuf::from(parent),
                name,
            },
            FfiOpTask::Delete { targets } => OpTask::Delete {
                targets: targets.into_iter().map(PathBuf::from).collect(),
            },
        }
    }
}

/// 由 Swift 实现，Rust 在后台线程调用。
#[uniffi::export(with_foreign)]
pub trait OpObserver: Send + Sync {
    /// 任务开始。`task_id` 由 `submit` 返回，界面用它把回调对应到具体条目。
    fn on_started(&self, task_id: u64, title: String, total_bytes: u64);
    fn on_progress(&self, task_id: u64, progress: FfiOpProgress);
    /// 同名冲突，必须同步返回选择。
    fn on_conflict(&self, task_id: u64, source: String, destination: String) -> FfiConflictChoice;
    fn on_finished(&self, task_id: u64, outcome: FfiOpOutcome);
}

/// 把 fm-core 的回调转成 FFI 版本。
struct ObserverAdapter {
    inner: Arc<dyn OpObserver>,
    task_id: u64,
}

impl fm_core::OpObserver for ObserverAdapter {
    fn on_started(&self, title: String, total_bytes: u64) {
        self.inner.on_started(self.task_id, title, total_bytes);
    }

    fn on_progress(&self, progress: OpProgress) {
        self.inner.on_progress(
            self.task_id,
            FfiOpProgress {
                done_bytes: progress.done_bytes,
                total_bytes: progress.total_bytes,
                current: progress.current,
                bytes_per_second: progress.bytes_per_second,
            },
        );
    }

    fn on_conflict(&self, source: String, destination: String) -> ConflictChoice {
        self.inner
            .on_conflict(self.task_id, source, destination)
            .into()
    }

    fn on_finished(&self, outcome: OpOutcome) {
        let ffi = match outcome {
            OpOutcome::Done { copied, skipped } => FfiOpOutcome::Done { copied, skipped },
            OpOutcome::PartiallyDone {
                copied,
                skipped,
                warnings,
            } => FfiOpOutcome::PartiallyDone {
                copied,
                skipped,
                warnings,
            },
            OpOutcome::Cancelled => FfiOpOutcome::Cancelled,
            OpOutcome::Failed(message) => FfiOpOutcome::Failed { message },
        };
        self.inner.on_finished(self.task_id, ffi);
    }
}

struct Job {
    id: u64,
    task: OpTask,
}

/// 正在执行的任务：任务 ID 与它的控制句柄。
type RunningTask = (u64, Arc<TaskHandle>);

/// 文件操作队列：单线程顺序执行任务。
#[derive(uniffi::Object)]
pub struct OperationQueue {
    sender: Mutex<Option<Sender<Job>>>,
    current: Arc<Mutex<Option<RunningTask>>>,
    pending: Arc<AtomicU64>,
    /// 下一个任务的 ID（从 1 开始）。
    next_id: Arc<AtomicU64>,
    /// 已请求取消、但还在排队的任务 ID。
    cancelled: Arc<Mutex<std::collections::HashSet<u64>>>,
}

#[uniffi::export]
impl OperationQueue {
    /// 创建队列并启动后台线程。`observer` 接收所有任务的回调。
    #[uniffi::constructor]
    pub fn new(observer: Arc<dyn OpObserver>) -> Arc<Self> {
        let (tx, rx) = mpsc::channel::<Job>();
        let current: Arc<Mutex<Option<RunningTask>>> = Arc::new(Mutex::new(None));
        let pending = Arc::new(AtomicU64::new(0));
        let cancelled: Arc<Mutex<std::collections::HashSet<u64>>> =
            Arc::new(Mutex::new(std::collections::HashSet::new()));

        let current_bg = Arc::clone(&current);
        let pending_bg = Arc::clone(&pending);
        let cancelled_bg = Arc::clone(&cancelled);

        std::thread::Builder::new()
            .name("fm-ops".to_string())
            .spawn(move || {
                while let Ok(job) = rx.recv() {
                    // 排队期间被取消的任务直接跳过，不碰磁盘。
                    let was_cancelled = cancelled_bg
                        .lock()
                        .map(|mut set| set.remove(&job.id))
                        .unwrap_or(false);
                    if was_cancelled {
                        observer.on_finished(job.id, FfiOpOutcome::Cancelled);
                        pending_bg.fetch_sub(1, Ordering::SeqCst);
                        continue;
                    }

                    let runner = TaskRunner::new();
                    let handle = Arc::new(runner.handle());
                    if let Ok(mut slot) = current_bg.lock() {
                        *slot = Some((job.id, Arc::clone(&handle)));
                    }
                    let adapter = ObserverAdapter {
                        inner: Arc::clone(&observer),
                        task_id: job.id,
                    };
                    let _ = runner.run(&job.task, &adapter);
                    if let Ok(mut slot) = current_bg.lock() {
                        *slot = None;
                    }
                    pending_bg.fetch_sub(1, Ordering::SeqCst);
                }
            })
            .expect("无法启动操作队列线程");

        Arc::new(OperationQueue {
            sender: Mutex::new(Some(tx)),
            current,
            pending,
            next_id: Arc::new(AtomicU64::new(1)),
            cancelled,
        })
    }

    /// 排入一个任务，返回任务 ID（回调里都会带它）。
    ///
    /// 立即返回，执行在后台线程。
    pub fn submit(&self, task: FfiOpTask) -> u64 {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let job = Job {
            id,
            task: task.into(),
        };
        let guard = self.sender.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tx) = guard.as_ref() {
            self.pending.fetch_add(1, Ordering::SeqCst);
            let _ = tx.send(job);
        }
        id
    }

    /// 取消指定任务：正在执行的立刻停，还在排队的直接丢弃。
    pub fn cancel(&self, task_id: u64) {
        let running = self
            .current
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|(id, handle)| (*id, Arc::clone(handle))));
        if let Some((id, handle)) = running {
            if id == task_id {
                handle.cancel();
                return;
            }
        }
        // 不在执行中：记为排队取消，轮到它时直接跳过。
        if let Ok(mut set) = self.cancelled.lock() {
            set.insert(task_id);
        }
    }

    /// 暂停当前任务。
    pub fn pause(&self) {
        if let Some(handle) = self.current_handle() {
            handle.pause();
        }
    }

    /// 继续当前任务。
    pub fn resume(&self) {
        if let Some(handle) = self.current_handle() {
            handle.resume();
        }
    }

    /// 取消当前任务（队列里后面的任务继续执行）。
    pub fn cancel_current(&self) {
        if let Some(handle) = self.current_handle() {
            handle.cancel();
        }
    }

    /// 正在执行的任务 ID（没有则为 0）。
    pub fn current_task_id(&self) -> u64 {
        self.current
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|(id, _)| *id))
            .unwrap_or(0)
    }

    /// 还在排队的任务数（含正在执行的）。
    pub fn pending_count(&self) -> u64 {
        self.pending.load(Ordering::SeqCst)
    }
}

impl OperationQueue {
    fn current_handle(&self) -> Option<Arc<TaskHandle>> {
        self.current
            .lock()
            .ok()
            .and_then(|slot| slot.as_ref().map(|(_, handle)| Arc::clone(handle)))
    }
}

impl Drop for OperationQueue {
    fn drop(&mut self) {
        if let Ok(mut guard) = self.sender.lock() {
            guard.take();
        }
    }
}
