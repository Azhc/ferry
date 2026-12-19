//! 文件名索引：后台遍历个人目录，只记「名字 → 路径」，供快速搜索用。
//!
//! 索引不依赖 Spotlight，只覆盖自己的遍历范围：跳过隐藏目录（`.git`、
//! `.Trash` 等）与 `Library`，因为那些目录既慢又不是用户要找的东西。

use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

/// 索引里的一条记录。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IndexEntry {
    /// 原始文件名。
    pub name: String,
    /// 小写文件名，搜索时用。
    pub name_lower: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

/// 文件名索引。
#[derive(Debug, Default)]
pub struct FileIndex {
    entries: Vec<IndexEntry>,
}

impl FileIndex {
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// 按文件名子串搜索，不区分大小写。
    ///
    /// 排序：前缀匹配优先，其次名字更短的（更可能是用户想要的那个），
    /// 最后按路径字典序保证结果稳定。
    pub fn search(&self, query: &str, limit: usize) -> Vec<&IndexEntry> {
        let needle = query.trim().to_lowercase();
        if needle.is_empty() || limit == 0 {
            return Vec::new();
        }
        let mut hits: Vec<&IndexEntry> = self
            .entries
            .par_iter()
            .filter(|entry| entry.name_lower.contains(&needle))
            .collect();
        hits.par_sort_unstable_by(|a, b| {
            let a_prefix = a.name_lower.starts_with(&needle);
            let b_prefix = b.name_lower.starts_with(&needle);
            b_prefix
                .cmp(&a_prefix)
                .then_with(|| a.name.len().cmp(&b.name.len()))
                .then_with(|| a.path.cmp(&b.path))
        });
        hits.truncate(limit);
        hits
    }

    /// 存成文本：每行 `d<TAB>路径` 或 `f<TAB>路径`。
    ///
    /// 名字从路径末段还原，不重复存。
    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        let file = fs::File::create(path)?;
        let mut writer = BufWriter::new(file);
        for entry in &self.entries {
            let flag = if entry.is_dir { "d" } else { "f" };
            writeln!(writer, "{flag}\t{}", entry.path.display())?;
        }
        writer.flush()
    }

    /// 读回索引。文件不存在或格式不对时返回空索引。
    pub fn load(path: &Path) -> FileIndex {
        let Ok(file) = fs::File::open(path) else {
            return FileIndex::default();
        };
        let mut entries = Vec::new();
        for line in BufReader::new(file).lines().map_while(Result::ok) {
            let Some((flag, rest)) = line.split_once('\t') else {
                continue;
            };
            let path = PathBuf::from(rest);
            let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
                continue;
            };
            entries.push(IndexEntry {
                name: name.to_string(),
                name_lower: name.to_lowercase(),
                path,
                is_dir: flag == "d",
            });
        }
        FileIndex { entries }
    }
}

/// 遍历时跳过的目录名。
fn should_skip(name: &str) -> bool {
    name.starts_with('.') || name == "Library" || name == "node_modules"
}

/// 遍历 `root` 建立索引。
///
/// `on_progress` 每 5000 条回调一次（参数是当前累计条数），
/// `cancel` 置位时尽快停下并返回已收集的部分。
pub fn build_index(
    root: &Path,
    cancel: &AtomicBool,
    mut on_progress: impl FnMut(usize),
) -> FileIndex {
    let mut entries: Vec<IndexEntry> = Vec::new();
    let mut queue: VecDeque<PathBuf> = VecDeque::new();
    queue.push_back(root.to_path_buf());
    let mut since_report = 0usize;

    while let Some(dir) = queue.pop_front() {
        if cancel.load(Ordering::Relaxed) {
            break;
        }
        let Ok(read) = fs::read_dir(&dir) else {
            continue;
        };
        let children: Vec<fs::DirEntry> = read.flatten().collect();
        // 一个目录里的条目少，串行就够；量大时再并行取元数据。
        let batch: Vec<IndexEntry> = if children.len() < 64 {
            children
                .into_iter()
                .filter_map(entry_of)
                .collect()
        } else {
            children
                .into_par_iter()
                .filter_map(entry_of)
                .collect()
        };
        for entry in batch {
            if entry.is_dir {
                queue.push_back(entry.path.clone());
            }
            entries.push(entry);
        }
        since_report += 1;
        if since_report >= 50 {
            since_report = 0;
            on_progress(entries.len());
        }
    }
    on_progress(entries.len());
    FileIndex { entries }
}

fn entry_of(child: fs::DirEntry) -> Option<IndexEntry> {
    let name = child.file_name().to_str()?.to_string();
    if should_skip(&name) {
        return None;
    }
    let is_dir = child.file_type().ok()?.is_dir();
    Some(IndexEntry {
        name_lower: name.to_lowercase(),
        name,
        path: child.path(),
        is_dir,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn touch(path: &Path) {
        fs::write(path, b"x").unwrap();
    }

    #[test]
    fn indexes_files_and_directories() {
        let root = tempfile::tempdir().unwrap();
        touch(&root.path().join("Report.pdf"));
        fs::create_dir(root.path().join("Photos")).unwrap();
        touch(&root.path().join("Photos").join("cat.jpg"));
        let cancel = AtomicBool::new(false);
        let index = build_index(root.path(), &cancel, |_| {});
        assert_eq!(index.len(), 3);
    }

    #[test]
    fn skips_hidden_and_library() {
        let root = tempfile::tempdir().unwrap();
        fs::create_dir(root.path().join(".git")).unwrap();
        touch(&root.path().join(".git").join("config"));
        fs::create_dir(root.path().join("Library")).unwrap();
        touch(&root.path().join("Library").join("secret.txt"));
        touch(&root.path().join("visible.txt"));
        let cancel = AtomicBool::new(false);
        let index = build_index(root.path(), &cancel, |_| {});
        assert_eq!(index.len(), 1);
        assert_eq!(index.entries[0].name, "visible.txt");
    }

    #[test]
    fn search_is_case_insensitive_and_prefix_first() {
        let root = tempfile::tempdir().unwrap();
        touch(&root.path().join("report.txt"));
        touch(&root.path().join("my-report.txt"));
        touch(&root.path().join("REPORT-final.txt"));
        let cancel = AtomicBool::new(false);
        let index = build_index(root.path(), &cancel, |_| {});
        let hits = index.search("report", 10);
        assert_eq!(hits.len(), 3);
        // 前缀匹配的两个排前面，且短名在前。
        assert_eq!(hits[0].name, "report.txt");
        assert_eq!(hits[2].name, "my-report.txt");
    }

    #[test]
    fn search_respects_limit_and_empty_query() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..20 {
            touch(&root.path().join(format!("file{i}.txt")));
        }
        let cancel = AtomicBool::new(false);
        let index = build_index(root.path(), &cancel, |_| {});
        assert_eq!(index.search("file", 5).len(), 5);
        assert!(index.search("   ", 5).is_empty());
        assert!(index.search("", 5).is_empty());
        assert!(index.search("nothing-matches", 5).is_empty());
    }

    #[test]
    fn save_and_load_roundtrip() {
        let root = tempfile::tempdir().unwrap();
        touch(&root.path().join("a.txt"));
        fs::create_dir(root.path().join("sub")).unwrap();
        let cancel = AtomicBool::new(false);
        let index = build_index(root.path(), &cancel, |_| {});
        let file = root.path().join("index.txt");
        index.save(&file).unwrap();
        let loaded = FileIndex::load(&file);
        assert_eq!(loaded.len(), index.len());
        let hits = loaded.search("a.txt", 5);
        assert_eq!(hits.len(), 1);
        assert_eq!(hits[0].name, "a.txt");
    }

    #[test]
    fn cancelled_build_stops_early() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..200 {
            touch(&root.path().join(format!("f{i}.txt")));
        }
        let cancel = AtomicBool::new(true);
        let index = build_index(root.path(), &cancel, |_| {});
        assert!(index.len() < 200);
    }

    #[test]
    fn progress_is_reported() {
        let root = tempfile::tempdir().unwrap();
        for i in 0..10 {
            fs::create_dir(root.path().join(format!("d{i}"))).unwrap();
        }
        let cancel = AtomicBool::new(false);
        let mut reports = 0;
        build_index(root.path(), &cancel, |_| reports += 1);
        // 至少收尾时报告一次。
        assert!(reports >= 1);
    }
}
