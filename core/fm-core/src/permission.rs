//! 完全磁盘访问权限（Full Disk Access）检测。
//!
//! macOS 没有公开 API 查询是否已授予完全磁盘访问权限，业界通行做法是
//! 试读只有获得该权限才能访问的目录（TCC 保护目录）。这里逐个尝试
//! `~/Library/Safari`、`~/Library/Mail`、`~/Library/Messages`、`~/Library/Cookies`，
//! 任一能列出来就认为已授权。
//!
//! 检测涉及磁盘 IO，调用方必须放在后台线程，不能在界面线程做。

use std::fs;
use std::path::PathBuf;

/// 只有获得完全磁盘访问权限才能读取的目录（相对用户主目录）。
const PROTECTED_DIRS: &[&str] = &[
    "Library/Safari",
    "Library/Mail",
    "Library/Messages",
    "Library/Cookies",
];

/// 某个目录能否列出内容。目录不存在返回 false。
pub fn can_list_dir(dir: &std::path::Path) -> bool {
    fs::read_dir(dir).is_ok()
}

fn home_dir() -> PathBuf {
    std::env::var_os("HOME")
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("/"))
}

/// 当前进程是否已获得完全磁盘访问权限。
pub fn has_full_disk_access() -> bool {
    let home = home_dir();
    PROTECTED_DIRS.iter().any(|rel| {
        let path = home.join(rel);
        if !path.exists() {
            return false;
        }
        can_list_dir(&path)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn readable_directory_is_listable() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::write(dir.path().join("a.txt"), b"x").unwrap();
        assert!(can_list_dir(dir.path()));
    }

    #[test]
    fn missing_directory_is_not_listable() {
        let dir = tempfile::tempdir().unwrap();
        assert!(!can_list_dir(&dir.path().join("nope")));
    }

    #[test]
    fn unreadable_directory_is_not_listable() {
        use std::os::unix::fs::PermissionsExt;
        let dir = tempfile::tempdir().unwrap();
        let locked = dir.path().join("locked");
        std::fs::create_dir(&locked).unwrap();
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o000)).unwrap();
        // root 不受权限位限制，但测试以普通用户运行。
        let result = can_list_dir(&locked);
        std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert!(!result);
    }

    #[test]
    fn has_full_disk_access_returns_bool() {
        // 只验证不 panic；真实环境里结果取决于系统授权。
        let _ = has_full_disk_access();
    }
}
