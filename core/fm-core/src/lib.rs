//! Ferry 核心库：纯 Rust，不依赖任何界面框架。

pub mod complete;
pub mod entry;
pub mod index;
pub mod listing;
pub mod model;
pub mod ops;
pub mod permission;
pub mod rename;
pub mod size;
pub mod watch;
pub mod sortkey;
pub mod tags;

pub use complete::{complete_path, expand_tilde, list_subdirectories};
pub use entry::{EntryKind, FileEntry, ListError};
pub use index::{build_index, FileIndex, IndexEntry};
pub use listing::{
    entry_from_path, list_dir, list_dir_all, list_dir_all_fallback, list_dir_fallback,
    list_dir_fallback_streaming, list_dir_streaming, list_dir_with_batch_size, paths_still_valid,
    DEFAULT_BATCH_SIZE,
};
pub use model::{DirectoryModel, RowChanges, SortColumn};
pub use permission::has_full_disk_access;
pub use rename::{preview_rename, RenamePreview, RenameRule};
pub use ops::{
    estimate_total_bytes, normalize_path, run_task, unique_path, ConflictChoice, OpObserver,
    volume_id, OpOutcome, OpProgress, OpTask, TaskHandle, TaskRunner,
};
pub use size::dir_size;
pub use sortkey::SortKey;
pub use tags::{read_tags, read_tags_many, write_tags, Tag};
pub use watch::{watch_directory, DirectoryWatcher, WatchEvent};

/// 核心库版本号，由 Cargo 包版本生成。
pub fn core_version() -> String {
    env!("CARGO_PKG_VERSION").to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn version_is_not_empty() {
        let v = core_version();
        assert!(!v.is_empty());
    }

    #[test]
    fn version_matches_cargo_pkg_version() {
        assert_eq!(core_version(), env!("CARGO_PKG_VERSION"));
    }

    #[test]
    fn version_is_semver_like() {
        let v = core_version();
        let parts: Vec<&str> = v.split('.').collect();
        assert_eq!(parts.len(), 3, "版本号应为 x.y.z，实际为 {v}");
        for p in parts {
            assert!(p.parse::<u32>().is_ok(), "版本号段 {p} 不是数字");
        }
    }
}
