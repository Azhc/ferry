//! 两种目录枚举实现（getattrlistbulk 与 read_dir）的一致性测试。
//!
//! 所有文件都造在 tempfile 临时目录里，不碰真实用户目录。

use std::fs;
use std::os::unix::fs::symlink;
use std::path::Path;

use fm_core::{list_dir, list_dir_all, list_dir_all_fallback, EntryKind, FileEntry, ListError};

/// 按名字排序，便于逐条比较。
fn sorted(mut v: Vec<FileEntry>) -> Vec<FileEntry> {
    v.sort_by(|a, b| a.name.cmp(&b.name));
    v
}

/// 只比较两个实现都必须一致的字段。
///
/// 不比较 `created_ms`：某些文件系统（含 APFS 的部分情况）对 birthtime 的
/// 返回粒度不同，两个实现取到的值可能差几毫秒。
fn assert_parity(dir: &Path) {
    let bulk = sorted(list_dir_all(dir).expect("bulk 枚举失败"));
    let fallback = sorted(list_dir_all_fallback(dir).expect("fallback 枚举失败"));

    let names_bulk: Vec<&str> = bulk.iter().map(|e| e.name.as_str()).collect();
    let names_fallback: Vec<&str> = fallback.iter().map(|e| e.name.as_str()).collect();
    assert_eq!(names_bulk, names_fallback, "两种实现的条目集合不一致");

    for (b, f) in bulk.iter().zip(fallback.iter()) {
        assert_eq!(b.name, f.name);
        assert_eq!(b.kind, f.kind, "{} 的类型不一致", b.name);
        assert_eq!(b.size, f.size, "{} 的大小不一致", b.name);
        assert_eq!(b.is_hidden, f.is_hidden, "{} 的隐藏标志不一致", b.name);
        assert_eq!(
            b.is_dataless, f.is_dataless,
            "{} 的 dataless 不一致",
            b.name
        );
        assert_eq!(b.path, f.path, "{} 的路径不一致", b.name);
    }
}

#[test]
fn parity_on_empty_dir() {
    let dir = tempfile::tempdir().unwrap();
    assert_parity(dir.path());
}

#[test]
fn parity_on_mixed_dir() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("a.txt"), b"hello world").unwrap();
    fs::write(p.join("empty.txt"), b"").unwrap();
    fs::write(p.join(".hidden"), b"secret").unwrap();
    fs::create_dir(p.join("folder")).unwrap();
    fs::create_dir(p.join("folder/nested")).unwrap();
    fs::write(p.join("folder/nested/deep.txt"), b"deep").unwrap();
    fs::create_dir(p.join("Bundle.app")).unwrap();
    fs::write(p.join("Bundle.app/Contents"), b"").unwrap();
    symlink(p.join("a.txt"), p.join("link_to_a")).unwrap();
    symlink(p.join("nowhere"), p.join("broken_link")).unwrap();
    assert_parity(p);
}

#[test]
fn parity_with_unicode_names() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    fs::write(p.join("中文文件.txt"), b"x").unwrap();
    fs::write(p.join("🎉 派对.txt"), b"x").unwrap();
    fs::write(p.join("Ünïcode.txt"), b"x").unwrap();
    fs::create_dir(p.join("文件夹")).unwrap();
    assert_parity(p);
}

#[test]
fn parity_with_nfd_names() {
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path();
    // "é" 的 NFD 形式：e + U+0301
    let nfd = "cafe\u{0301}.txt";
    fs::write(p.join(nfd), b"x").unwrap();
    fs::write(p.join("café-nfc.txt"), b"x").unwrap();
    assert_parity(p);
}

#[test]
fn parity_with_many_entries_crosses_batches() {
    let dir = tempfile::tempdir().unwrap();
    for i in 0..4500 {
        fs::write(dir.path().join(format!("f{i:05}.dat")), b"x").unwrap();
    }
    assert_parity(dir.path());
}

#[test]
fn sizes_match_for_regular_files() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("five"), b"12345").unwrap();
    let entries = list_dir_all(dir.path()).unwrap();
    let five = entries.iter().find(|e| e.name == "five").unwrap();
    assert_eq!(five.size, Some(5));
}

#[test]
fn folder_size_is_none() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("d")).unwrap();
    let entries = list_dir_all(dir.path()).unwrap();
    assert_eq!(entries[0].size, None);
}

#[test]
fn symlink_is_not_followed() {
    let dir = tempfile::tempdir().unwrap();
    let target = dir.path().join("real.txt");
    fs::write(&target, b"12345").unwrap();
    symlink(&target, dir.path().join("ln")).unwrap();

    let entries = list_dir_all(dir.path()).unwrap();
    let ln = entries.iter().find(|e| e.name == "ln").unwrap();
    assert_eq!(ln.kind, EntryKind::Symlink);
    // 符号链接的 size 不应是目标文件大小；具体值由文件系统决定，只要不是 5 即可。
    assert_ne!(ln.size, Some(5));
}

#[test]
fn package_detected_by_suffix() {
    let dir = tempfile::tempdir().unwrap();
    fs::create_dir(dir.path().join("Safari.app")).unwrap();
    let entries = list_dir_all(dir.path()).unwrap();
    assert_eq!(entries[0].kind, EntryKind::Package);
}

#[test]
fn hidden_files_flagged() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join(".gitignore"), b"").unwrap();
    fs::write(dir.path().join("visible.txt"), b"").unwrap();
    let entries = list_dir_all(dir.path()).unwrap();
    let gitignore = entries.iter().find(|e| e.name == ".gitignore").unwrap();
    assert!(gitignore.is_hidden);
    let visible = entries.iter().find(|e| e.name == "visible.txt").unwrap();
    assert!(!visible.is_hidden);
}

#[test]
fn empty_dir_reports_no_batches() {
    let dir = tempfile::tempdir().unwrap();
    let mut calls = 0;
    list_dir(dir.path(), |_| calls += 1).unwrap();
    assert_eq!(calls, 0);
}

#[test]
fn missing_path_is_not_found() {
    let dir = tempfile::tempdir().unwrap();
    let missing = dir.path().join("nope");
    assert_eq!(list_dir(&missing, |_| {}).unwrap_err(), ListError::NotFound);
    assert_eq!(
        list_dir_all_fallback(&missing).unwrap_err(),
        ListError::NotFound
    );
}

#[test]
fn permission_denied_does_not_panic() {
    use std::os::unix::fs::PermissionsExt;

    let dir = tempfile::tempdir().unwrap();
    let locked = dir.path().join("locked");
    fs::create_dir(&locked).unwrap();
    fs::write(locked.join("secret.txt"), b"x").unwrap();
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o000)).unwrap();

    let bulk_result = list_dir(&locked, |_| {});
    let fallback_result = list_dir_all_fallback(&locked);

    // 恢复权限，保证 TempDir 能被清理。
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();

    // root 用户（CI 容器）会读到内容，这里只要求「不 panic」且结果自洽。
    match bulk_result {
        Err(ListError::PermissionDenied) => {
            assert_eq!(fallback_result.unwrap_err(), ListError::PermissionDenied);
        }
        Err(other) => panic!("意外的错误：{other:?}"),
        Ok(()) => {
            assert!(fallback_result.is_ok(), "一个实现成功、另一个失败");
        }
    }
}

#[test]
fn file_instead_of_dir_is_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("f.txt");
    fs::write(&file, b"x").unwrap();
    assert_eq!(
        list_dir(&file, |_| {}).unwrap_err(),
        ListError::NotADirectory
    );
    assert_eq!(
        list_dir_all_fallback(&file).unwrap_err(),
        ListError::NotADirectory
    );
}
