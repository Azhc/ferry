//! 文件夹大小统计：rayon 并行递归求和，可取消。
//!
//! 只做元数据遍历（`symlink_metadata`），不读文件内容；
//! 对 iCloud 的 dataless 文件也只算逻辑大小，不会触发下载。

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};

use rayon::prelude::*;

/// 文件所在卷（`st_dev`）。非 Unix 平台返回 0（不比较）。
#[cfg(unix)]
fn device_id(meta: &fs::Metadata) -> u64 {
    use std::os::unix::fs::MetadataExt;
    meta.dev()
}

#[cfg(not(unix))]
fn device_id(_meta: &fs::Metadata) -> u64 {
    0
}

/// 递归统计 `path` 的总字节数。
///
/// - 符号链接不跟随，按 0 计；
/// - 读不了的子目录跳过（按 0 计）；
/// - 不进入其他卷（挂载点里的内容不计入，也不递归进去）；
/// - `cancel` 被置位时尽快返回 `None`。
pub fn dir_size(path: &Path, cancel: &AtomicBool) -> Option<u64> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let meta = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(_) => return Some(0),
    };
    let root_dev = device_id(&meta);
    dir_size_on_device(path, Some(&meta), root_dev, cancel)
}

fn dir_size_on_device(
    path: &Path,
    meta: Option<&fs::Metadata>,
    root_dev: u64,
    cancel: &AtomicBool,
) -> Option<u64> {
    if cancel.load(Ordering::Relaxed) {
        return None;
    }
    let owned;
    let meta = match meta {
        Some(m) => m,
        None => {
            owned = match fs::symlink_metadata(path) {
                Ok(meta) => meta,
                Err(_) => return Some(0),
            };
            &owned
        }
    };
    if meta.file_type().is_symlink() {
        return Some(0);
    }
    // 不进入其他卷（挂载点）。
    if device_id(meta) != root_dev {
        return Some(0);
    }
    if !meta.is_dir() {
        // 文件只取逻辑大小（dataless 文件也一样，不读内容）。
        return Some(meta.len());
    }
    let entries: Vec<PathBuf> = match fs::read_dir(path) {
        Ok(iter) => iter.flatten().map(|e| e.path()).collect(),
        Err(_) => return Some(0),
    };
    // 少量条目串行，避免 rayon 任务拆分开销；多了再并行。
    if entries.len() < 8 {
        let mut total = 0u64;
        for entry in &entries {
            total = total.saturating_add(dir_size_on_device(entry, None, root_dev, cancel)?);
        }
        return Some(total);
    }
    entries
        .par_iter()
        .map(|entry| dir_size_on_device(entry, None, root_dev, cancel))
        .reduce(
            || Some(0u64),
            |a, b| match (a, b) {
                (Some(x), Some(y)) => Some(x.saturating_add(y)),
                _ => None,
            },
        )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn write_file(path: &Path, bytes: usize) {
        let mut file = fs::File::create(path).unwrap();
        file.write_all(&vec![b'x'; bytes]).unwrap();
    }

    #[test]
    fn sums_nested_files() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir.path().join("a.txt"), 100);
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        write_file(&sub.join("b.txt"), 250);
        let cancel = AtomicBool::new(false);
        assert_eq!(dir_size(dir.path(), &cancel), Some(350));
    }

    #[test]
    fn empty_directory_is_zero() {
        let dir = tempfile::tempdir().unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(dir_size(dir.path(), &cancel), Some(0));
    }

    #[test]
    fn symlinks_are_not_followed() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir.path().join("real.txt"), 100);
        std::os::unix::fs::symlink(dir.path().join("real.txt"), dir.path().join("link.txt"))
            .unwrap();
        let cancel = AtomicBool::new(false);
        assert_eq!(dir_size(dir.path(), &cancel), Some(100));
    }

    #[test]
    fn cancelled_returns_none() {
        let dir = tempfile::tempdir().unwrap();
        write_file(&dir.path().join("a.txt"), 10);
        let cancel = AtomicBool::new(true);
        assert_eq!(dir_size(dir.path(), &cancel), None);
    }

    #[test]
    fn missing_path_is_zero() {
        let cancel = AtomicBool::new(false);
        assert_eq!(dir_size(Path::new("/nonexistent-ferry-size"), &cancel), Some(0));
    }
}
