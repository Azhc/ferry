//! `DirectoryModel`：持有全量条目，负责排序、过滤、分页。

use std::cmp::Ordering;

use rayon::prelude::*;

/// 小于这个行数时用串行排序：rayon 线程池首次使用时初始化要几百毫秒，
/// 小目录不值得付这个代价（界面里第一批到达时间会因此变慢）。
const PARALLEL_THRESHOLD: usize = 4096;

use crate::entry::FileEntry;
use crate::sortkey::SortKey;

/// 排序列。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SortColumn {
    #[default]
    Name,
    Modified,
    Kind,
    Size,
}

/// 实时更新后算出的行变化，下标分别是新旧视图坐标系下的行号。
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct RowChanges {
    /// 新增行（新视图下标，升序）。
    pub inserted: Vec<u32>,
    /// 被删除行（旧视图下标，升序）。
    pub removed: Vec<u32>,
    /// 内容变化但仍在视图中的行（新视图下标，升序）。
    pub updated: Vec<u32>,
}

impl RowChanges {
    /// 是否没有任何变化。
    pub fn is_empty(&self) -> bool {
        self.inserted.is_empty() && self.removed.is_empty() && self.updated.is_empty()
    }
}

/// 一个目录的完整数据模型。
///
/// 排序与过滤在 Rust 侧完成；界面按页调用 [`DirectoryModel::rows`] 取数据。
#[derive(Debug, Default)]
pub struct DirectoryModel {
    /// 全量条目，顺序为「读入顺序」。
    entries: Vec<FileEntry>,
    /// 名称排序键，与 `entries` 同下标，读入时一次算好。
    keys: Vec<SortKey>,
    /// 当前视图（排序 + 过滤后）在 `entries` 中的下标。
    view: Vec<usize>,
    sort_column: SortColumn,
    ascending: bool,
    filter: String,
    /// 过滤词的小写形式，避免每行重复转换。
    filter_lower: String,
    /// 是否显示隐藏文件（点开头的名字、带 hidden 标志的）。默认不显示，与 Finder 一致。
    show_hidden: bool,
    /// 条目列表的代号：每增删条目 +1。
    ///
    /// 排序 / 过滤在锁外算好视图再拿写锁装回；如果这期间实时更新增删过条目，
    /// 旧视图的下标可能越界，`install_view` 靠这个代号发现不一致并重算。
    entries_generation: u64,
}

impl DirectoryModel {
    pub fn new(entries: Vec<FileEntry>) -> Self {
        let keys = entries.iter().map(|e| SortKey::new(&e.name)).collect();
        let view = (0..entries.len()).collect();
        let mut model = DirectoryModel {
            entries,
            keys,
            view,
            sort_column: SortColumn::Name,
            ascending: true,
            filter: String::new(),
            filter_lower: String::new(),
            show_hidden: false,
            entries_generation: 0,
        };
        model.rebuild_view();
        model
    }

    /// 追加一批条目（流式读取时用），不重建视图，调用方在结束时调用 `finish_loading`。
    pub fn append(&mut self, batch: Vec<FileEntry>) {
        if batch.is_empty() {
            return;
        }
        self.entries.reserve(batch.len());
        self.keys.reserve(batch.len());
        for e in batch {
            self.keys.push(SortKey::new(&e.name));
            self.entries.push(e);
        }
        self.entries_generation += 1;
    }

    /// 读完后调用：重建排序过滤视图。
    pub fn finish_loading(&mut self) {
        self.rebuild_view();
    }

    /// 全量条目（读入顺序）。
    pub fn entries(&self) -> &[FileEntry] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.view.len()
    }

    pub fn is_empty(&self) -> bool {
        self.view.is_empty()
    }

    /// 未过滤时的条目总数。
    pub fn total_len(&self) -> usize {
        self.entries.len()
    }

    pub fn sort_column(&self) -> SortColumn {
        self.sort_column
    }

    pub fn ascending(&self) -> bool {
        self.ascending
    }

    pub fn filter(&self) -> &str {
        &self.filter
    }

    /// 设置排序方式并重建视图。
    pub fn sort(&mut self, column: SortColumn, ascending: bool) {
        self.sort_column = column;
        self.ascending = ascending;
        self.rebuild_view();
    }

    /// 当前是否显示隐藏文件。
    pub fn show_hidden(&self) -> bool {
        self.show_hidden
    }

    /// 切换是否显示隐藏文件并重建视图。
    pub fn set_show_hidden(&mut self, show: bool) {
        if self.show_hidden == show {
            return;
        }
        self.show_hidden = show;
        self.rebuild_view();
    }

    /// 只记下过滤词，不重建视图（调用方已经算好视图再调 [`Self::install_view`]）。
    pub fn set_filter_text(&mut self, text: &str) {
        self.filter = text.to_string();
        self.filter_lower = text.to_lowercase();
    }

    /// 设置过滤词（大小写不敏感的子串匹配）。空串表示不过滤。
    pub fn set_filter(&mut self, text: &str) {
        if self.filter == text {
            return;
        }
        self.filter = text.to_string();
        self.filter_lower = text.to_lowercase();
        self.rebuild_view();
    }

    /// 取一页数据，返回 `entries` 的引用切片。
    ///
    /// 越界时自动截断，不 panic。
    pub fn rows(&self, start: usize, count: usize) -> Vec<&FileEntry> {
        if start >= self.view.len() || count == 0 {
            return Vec::new();
        }
        let end = start.saturating_add(count).min(self.view.len());
        self.view[start..end]
            .iter()
            .map(|&i| &self.entries[i])
            .collect()
    }

    /// 按视图下标取单条，越界返回 `None`。
    pub fn row(&self, index: usize) -> Option<&FileEntry> {
        self.view.get(index).map(|&i| &self.entries[i])
    }

    /// 视图下标对应的 `entries` 下标，供增量更新阶段使用。
    pub fn source_index(&self, view_index: usize) -> Option<usize> {
        self.view.get(view_index).copied()
    }

    /// 某个条目当前在视图中的位置（不在视图中返回 `None`）。
    pub fn view_index_of(&self, entry_index: usize) -> Option<usize> {
        self.view.iter().position(|&i| i == entry_index)
    }

    /// 一次查出多个路径当前所在的行号（不在视图中的位置给 `None`）。
    ///
    /// 界面恢复选中时用：逐行 `row()` 遍历整个目录在 10 万行时很慢，
    /// 这里一次建索引再查，复杂度 O(n + m)。
    pub fn indices_of_paths(&self, paths: &[std::path::PathBuf]) -> Vec<Option<u32>> {
        let mut index: std::collections::HashMap<&std::path::Path, u32> =
            std::collections::HashMap::with_capacity(self.view.len());
        for (view_index, &entry_index) in self.view.iter().enumerate() {
            index.insert(self.entries[entry_index].path.as_path(), view_index as u32);
        }
        paths
            .iter()
            .map(|path| index.get(path.as_path()).copied())
            .collect()
    }

    /// 视图里所有路径（按视图顺序），用于和界面行号对照。
    pub fn view_paths(&self) -> Vec<std::path::PathBuf> {
        self.view
            .iter()
            .map(|&i| self.entries[i].path.clone())
            .collect()
    }

    /// 实时更新：按变化路径增量刷新。
    ///
    /// 只重读传入的路径（新增、删除、修改都在其中），然后重建排序视图，
    /// 再对比新旧视图算出「插入/删除/更新」的视图下标，供界面做局部刷新。
    ///
    /// 返回的下标都是**各自视图坐标系**下的：`removed` 用旧视图，
    /// `inserted`/`updated` 用新视图。
    pub fn apply_path_changes(&mut self, changed: &[std::path::PathBuf]) -> RowChanges {
        // 先在锁外把每个路径的当前状态读出来（lstat 是磁盘访问，持锁做会
        // 让界面取页时卡住），再进锁内只做内存合并。
        let stats: Vec<(std::path::PathBuf, Option<FileEntry>)> = changed
            .iter()
            .map(|path| (path.clone(), crate::listing::entry_from_path(path)))
            .collect();
        self.apply_prepared_changes(&stats)
    }

    /// 与 [`Self::apply_path_changes`] 相同，但条目信息已由调用方在锁外读好。
    ///
    /// 这样持锁期间只做内存操作，界面线程取页不会被 lstat 挡住。
    pub fn apply_prepared_changes(
        &mut self,
        stats: &[(std::path::PathBuf, Option<FileEntry>)],
    ) -> RowChanges {
        let old_paths: Vec<std::path::PathBuf> =
            self.view.iter().map(|&i| self.entries[i].path.clone()).collect();

        let mut dirty: std::collections::HashMap<std::path::PathBuf, Option<FileEntry>> =
            stats.iter().cloned().collect();
        let mut updated_paths: std::collections::HashSet<std::path::PathBuf> =
            std::collections::HashSet::new();

        // 1. 先就地更新仍存在且信息有变化的条目。
        for index in 0..self.entries.len() {
            let path = self.entries[index].path.clone();
            let Some(fresh) = dirty.remove(&path) else {
                continue;
            };
            match fresh {
                Some(fresh) => {
                    if fresh != self.entries[index] {
                        self.keys[index] = SortKey::new(&fresh.name);
                        self.entries[index] = fresh;
                        updated_paths.insert(path);
                    }
                }
                None => {
                    // 条目没了：标记，下面统一删。
                    self.entries[index].path = std::path::PathBuf::new();
                    updated_paths.remove(&path);
                }
            }
        }

        // 2. 删掉标记过的条目（path 被清空），同步删 keys。
        let mut drop: Vec<usize> = Vec::new();
        for (index, entry) in self.entries.iter().enumerate() {
            if entry.path.as_os_str().is_empty() {
                drop.push(index);
            }
        }
        if !drop.is_empty() {
            let mut kept_entries = Vec::with_capacity(self.entries.len() - drop.len());
            let mut kept_keys = Vec::with_capacity(self.entries.len() - drop.len());
            let mut drop_iter = drop.iter().peekable();
            for (index, entry) in std::mem::take(&mut self.entries).into_iter().enumerate() {
                if drop_iter.peek() == Some(&&index) {
                    drop_iter.next();
                    continue;
                }
                kept_entries.push(entry);
            }
            for (index, key) in std::mem::take(&mut self.keys).into_iter().enumerate() {
                if drop.binary_search(&index).is_ok() {
                    continue;
                }
                kept_keys.push(key);
            }
            self.entries = kept_entries;
            self.keys = kept_keys;
        }

        // 3. 剩下的脏路径都是新增项。
        let mut added_paths: std::collections::HashSet<std::path::PathBuf> =
            std::collections::HashSet::new();
        for (path, entry) in dirty {
            if let Some(entry) = entry {
                self.keys.push(SortKey::new(&entry.name));
                added_paths.insert(path.clone());
                self.entries.push(entry);
            }
        }

        // 4. 条目有增删时条目代号 +1（旧视图下标作废），再重建视图。
        if !drop.is_empty() || !added_paths.is_empty() {
            self.entries_generation += 1;
        }
        self.rebuild_view();
        let old_set: std::collections::HashSet<&std::path::PathBuf> = old_paths.iter().collect();

        let mut removed = Vec::new();
        let mut seen_new: std::collections::HashSet<std::path::PathBuf> =
            std::collections::HashSet::new();
        for &entry_index in self.view.iter() {
            seen_new.insert(self.entries[entry_index].path.clone());
        }
        for (view_index, path) in old_paths.iter().enumerate() {
            if !seen_new.contains(path) {
                removed.push(view_index as u32);
            }
        }

        let mut inserted = Vec::new();
        let mut updated = Vec::new();
        for (view_index, &entry_index) in self.view.iter().enumerate() {
            let path = &self.entries[entry_index].path;
            if added_paths.contains(path) || !old_set.contains(path) {
                inserted.push(view_index as u32);
            } else if updated_paths.contains(path) {
                updated.push(view_index as u32);
            }
        }

        RowChanges {
            inserted,
            removed,
            updated,
        }
    }

    /// 条目列表的代号（增删条目时 +1），供 `compute_view` / `install_view` 配对校验。
    pub fn entries_generation(&self) -> u64 {
        self.entries_generation
    }

    /// 按给定参数算出一个新视图（只读，不修改 self）。
    ///
    /// 返回 `(view, entries_generation)`：拿写锁安装时把代号原样传回
    /// [`Self::install_view`]，它会在条目变过时重算，避免下标越界。
    pub fn compute_view(
        &self,
        column: SortColumn,
        ascending: bool,
        filter: &str,
    ) -> (Vec<usize>, u64) {
        let filter_lower = filter.to_lowercase();
        let show_hidden = self.show_hidden;
        let parallel = self.entries.len() >= PARALLEL_THRESHOLD;
        // 隐藏文件过滤与名字过滤合成一个判断，避免两次遍历。
        let keep = |entry: &FileEntry| {
            (show_hidden || !entry.is_hidden)
                && (filter_lower.is_empty() || entry.name_lower.contains(&filter_lower))
        };
        let mut view: Vec<usize> = if filter_lower.is_empty() && show_hidden {
            (0..self.entries.len()).collect()
        } else if parallel {
            (0..self.entries.len())
                .into_par_iter()
                .filter(|&i| keep(&self.entries[i]))
                .collect()
        } else {
            (0..self.entries.len())
                .filter(|&i| keep(&self.entries[i]))
                .collect()
        };

        let keys = &self.keys;
        let entries = &self.entries;

        // 预计算比较用的辅助键，避免比较时反复取值。
        match column {
            SortColumn::Name => {
                let cmp = |&a: &usize, &b: &usize| {
                    let folder_a = entries[a].kind.is_folder_for_sort();
                    let folder_b = entries[b].kind.is_folder_for_sort();
                    folder_b
                        .cmp(&folder_a) // 文件夹在前
                        .then_with(|| keys[a].cmp(&keys[b]))
                        .then_with(|| entries[a].name.cmp(&entries[b].name))
                };
                if parallel {
                    view.par_sort_unstable_by(cmp);
                } else {
                    view.sort_unstable_by(cmp);
                }
            }
            SortColumn::Modified => {
                let cmp = |&a: &usize, &b: &usize| {
                    entries[a]
                        .modified_ms
                        .cmp(&entries[b].modified_ms)
                        .then_with(|| keys[a].cmp(&keys[b]))
                };
                if parallel {
                    view.par_sort_unstable_by(cmp);
                } else {
                    view.sort_unstable_by(cmp);
                }
            }
            SortColumn::Kind => {
                let cmp = |&a: &usize, &b: &usize| {
                    entries[a]
                        .kind
                        .cmp(&entries[b].kind)
                        .then_with(|| keys[a].cmp(&keys[b]))
                };
                if parallel {
                    view.par_sort_unstable_by(cmp);
                } else {
                    view.sort_unstable_by(cmp);
                }
            }
            SortColumn::Size => {
                let cmp = |&a: &usize, &b: &usize| {
                    // 文件夹（size 为 None）按 0 处理，和 Finder 一致地聚在一起。
                    let sa = entries[a].size.unwrap_or(0);
                    let sb = entries[b].size.unwrap_or(0);
                    sa.cmp(&sb).then_with(|| keys[a].cmp(&keys[b]))
                };
                if parallel {
                    view.par_sort_unstable_by(cmp);
                } else {
                    view.sort_unstable_by(cmp);
                }
            }
        }

        if !ascending {
            view.reverse();
        }
        (view, self.entries_generation)
    }

    /// 用算好的视图替换当前视图（短暂写锁）。
    ///
    /// `generation` 是 [`Self::compute_view`] 返回时的条目代号。
    /// 算视图期间如果条目被实时更新增删过，旧视图的下标可能越界：
    /// 这时在写锁里按当前条目重算，保证 `rows()` 永远不 panic。
    pub fn install_view(
        &mut self,
        view: Vec<usize>,
        column: SortColumn,
        ascending: bool,
        generation: u64,
    ) {
        self.sort_column = column;
        self.ascending = ascending;
        if generation == self.entries_generation {
            self.view = view;
        } else {
            self.rebuild_view();
        }
    }

    fn rebuild_view(&mut self) {
        let (view, _) = self.compute_view(self.sort_column, self.ascending, &self.filter.clone());
        self.view = view;
    }
}

/// 用于测试与基准：按名称自然排序的纯函数版本。
pub fn natural_cmp(a: &str, b: &str) -> Ordering {
    SortKey::new(a).cmp(&SortKey::new(b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::EntryKind;
    use std::path::PathBuf;

    fn entry(name: &str, kind: EntryKind, size: Option<u64>, modified_ms: i64) -> FileEntry {
        FileEntry {
            name_lower: name.to_lowercase(),
            name: name.to_string(),
            path: PathBuf::from("/tmp").join(name),
            kind,
            size,
            modified_ms,
            created_ms: 0,
            is_hidden: name.starts_with('.'),
            is_dataless: false,
        }
    }

    fn names(model: &DirectoryModel) -> Vec<String> {
        model
            .rows(0, model.len())
            .iter()
            .map(|e| e.name.clone())
            .collect()
    }

    #[test]
    fn empty_model() {
        let m = DirectoryModel::new(Vec::new());
        assert_eq!(m.len(), 0);
        assert!(m.is_empty());
        assert!(m.rows(0, 10).is_empty());
    }

    #[test]
    fn natural_name_sort() {
        let m = DirectoryModel::new(vec![
            entry("文件10", EntryKind::File, Some(1), 0),
            entry("文件2", EntryKind::File, Some(1), 0),
            entry("文件1", EntryKind::File, Some(1), 0),
        ]);
        assert_eq!(names(&m), vec!["文件1", "文件2", "文件10"]);
    }

    #[test]
    fn folders_before_files() {
        let m = DirectoryModel::new(vec![
            entry("a.txt", EntryKind::File, Some(1), 0),
            entry("zdir", EntryKind::Dir, None, 0),
        ]);
        assert_eq!(names(&m), vec!["zdir", "a.txt"]);
    }

    #[test]
    fn package_sorts_like_file() {
        let m = DirectoryModel::new(vec![
            entry("Safari.app", EntryKind::Package, None, 0),
            entry("adir", EntryKind::Dir, None, 0),
        ]);
        assert_eq!(names(&m), vec!["adir", "Safari.app"]);
    }

    #[test]
    fn descending_reverses() {
        let mut m = DirectoryModel::new(vec![
            entry("a", EntryKind::File, Some(1), 0),
            entry("b", EntryKind::File, Some(1), 0),
        ]);
        m.sort(SortColumn::Name, false);
        assert_eq!(names(&m), vec!["b", "a"]);
    }

    #[test]
    fn sort_by_size() {
        let mut m = DirectoryModel::new(vec![
            entry("big", EntryKind::File, Some(100), 0),
            entry("small", EntryKind::File, Some(1), 0),
            entry("dir", EntryKind::Dir, None, 0),
        ]);
        m.sort(SortColumn::Size, true);
        assert_eq!(names(&m), vec!["dir", "small", "big"]);
    }

    #[test]
    fn sort_by_modified() {
        let mut m = DirectoryModel::new(vec![
            entry("new", EntryKind::File, Some(1), 200),
            entry("old", EntryKind::File, Some(1), 100),
        ]);
        m.sort(SortColumn::Modified, true);
        assert_eq!(names(&m), vec!["old", "new"]);
    }

    #[test]
    fn filter_is_case_insensitive_substring() {
        let mut m = DirectoryModel::new(vec![
            entry("Report.PDF", EntryKind::File, Some(1), 0),
            entry("photo.jpg", EntryKind::File, Some(1), 0),
        ]);
        m.set_filter("report");
        assert_eq!(names(&m), vec!["Report.PDF"]);
        assert_eq!(m.total_len(), 2);
        m.set_filter("");
        assert_eq!(m.len(), 2);
    }

    #[test]
    fn rows_clamps_and_pages() {
        let m = DirectoryModel::new(
            (0..10)
                .map(|i| entry(&format!("f{i}"), EntryKind::File, Some(1), 0))
                .collect(),
        );
        assert_eq!(m.rows(0, 3).len(), 3);
        assert_eq!(m.rows(8, 5).len(), 2);
        assert!(m.rows(20, 5).is_empty());
        assert!(m.rows(0, 0).is_empty());
    }

    #[test]
    fn append_then_finish_loading_sorts() {
        let mut m = DirectoryModel::new(Vec::new());
        m.append(vec![entry("b", EntryKind::File, Some(1), 0)]);
        m.append(vec![entry("a", EntryKind::File, Some(1), 0)]);
        m.finish_loading();
        assert_eq!(names(&m), vec!["a", "b"]);
    }
}
